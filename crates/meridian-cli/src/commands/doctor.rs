//! `meridian doctor`: whether everything the documents need is here, before
//! a plan finds out one step at a time (issue 218, part 1).
//!
//! Each check is read-only: the plugin is found and its signature checked as
//! any command does, the tool is looked for on `PATH` and asked its version,
//! a cloud sign-in is looked for where the cloud's own tools look for it
//! (the probe `meridian secret check` uses, which fetches no token), and the
//! state directory and its lock are read. Nothing is written.

use meridian_secret::{probe_ambient, Probe};
use serde_json::{json, Value as Json};

use crate::*;

/// How one check ended.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Health {
    Ok,
    Warn,
    Fail,
    Skip,
}

impl Health {
    fn as_str(self) -> &'static str {
        match self {
            Health::Ok => "ok",
            Health::Warn => "warn",
            Health::Fail => "fail",
            Health::Skip => "skip",
        }
    }
}

/// One line of the report.
pub(crate) struct Finding {
    pub(crate) check: String,
    pub(crate) health: Health,
    pub(crate) detail: String,
    pub(crate) fix: String,
}

fn finding(check: impl Into<String>, health: Health, detail: impl Into<String>) -> Finding {
    Finding {
        check: check.into(),
        health,
        detail: detail.into(),
        fix: String::new(),
    }
}

impl Finding {
    fn fix(mut self, fix: impl Into<String>) -> Finding {
        self.fix = fix.into();
        self
    }
}

pub(crate) fn doctor(files: &[PathBuf], state: &State) -> Result<(), Failure> {
    let mut findings = vec![finding(
        "meridian",
        Health::Ok,
        format!("meridian {}", env!("CARGO_PKG_VERSION")),
    )];

    let files: Vec<PathBuf> = if files.is_empty() && Path::new(STARTER_FILE).is_file() {
        vec![PathBuf::from(STARTER_FILE)]
    } else {
        files.to_vec()
    };
    let documents = if files.is_empty() {
        findings.push(
            finding(
                "documents",
                Health::Skip,
                "none named, and there is no site.yaml here",
            )
            .fix("name the documents, or run `meridian init` to write a starter project"),
        );
        Vec::new()
    } else {
        match load(&files, &state.state_dir, false) {
            Ok(bundle) => {
                findings.push(finding(
                    "documents",
                    Health::Ok,
                    count(bundle.documents.len(), "document"),
                ));
                bundle.documents
            }
            Err(_) => {
                findings.push(
                    finding("documents", Health::Fail, "they do not validate").fix(
                        "the errors above say what to change; `meridian validate` repeats them",
                    ),
                );
                Vec::new()
            }
        }
    };

    let mut targets: Vec<&str> = documents
        .iter()
        .map(meridian_ir::Document::target)
        .collect();
    targets.sort_unstable();
    targets.dedup();
    if !targets.is_empty() {
        match registry(&state.plugins) {
            Err(e) => findings.push(finding("plugins", Health::Fail, failure_text(&e)).fix(
                "`meridian plugins` shows what is found; --plugin-dir names another directory",
            )),
            Ok(registry) => {
                let settings = project_settings().unwrap_or_default();
                for name in &targets {
                    match registry.target(name) {
                        None => findings.push(
                            finding(format!("plugin {name}"), Health::Fail, "no plugin found").fix(
                                format!(
                                    "meridian-target-{name} must be beside meridian or in a \
                                     --plugin-dir; `meridian plugins` lists the ones found"
                                ),
                            ),
                        ),
                        Some(target) => {
                            let info = target.info();
                            findings.push(plugin_finding(name, info));
                            findings.push(tool_finding(name, info, settings.get(*name)));
                        }
                    }
                }
                let _ = registry.close();
            }
        }
    }

    let env = meridian_secret::ambient_environment();
    for doc in &documents {
        findings.extend(sign_in_findings(doc, &env));
    }
    findings.extend(state_findings(state));

    let failed = findings.iter().filter(|f| f.health == Health::Fail).count();
    let warned = findings.iter().filter(|f| f.health == Health::Warn).count();
    if json_output() {
        let checks: Vec<Json> = findings
            .iter()
            .map(|f| {
                json!({
                    "check": f.check,
                    "status": f.health.as_str(),
                    "detail": f.detail,
                    "fix": f.fix,
                })
            })
            .collect();
        emit(
            failed == 0,
            body([("checks", checks.into()), ("logs", LOGS_NOTICE.into())]),
        );
    } else {
        let width = findings.iter().map(|f| f.check.len()).max().unwrap_or(0);
        for f in &findings {
            outln!("{:4}  {:width$}  {}", f.health.as_str(), f.check, f.detail);
            if !f.fix.is_empty() {
                outln!("      {:width$}  fix: {}", "", f.fix);
            }
        }
        outln!("");
        outln!(
            "{} failed, {} warned, of {}",
            count(failed, "check"),
            warned,
            findings.len()
        );
        outln!("{LOGS_NOTICE}");
    }
    if failed > 0 {
        Err(Failure::Reported)
    } else {
        Ok(())
    }
}

fn failure_text(failure: &Failure) -> String {
    match failure {
        Failure::Message(m) | Failure::Usage(m) => m.clone(),
        _ => "the plugins could not be loaded".to_owned(),
    }
}

fn plugin_finding(name: &str, info: &meridian_plugin_host::Info) -> Finding {
    let check = format!("plugin {name}");
    let at = if info.path.is_empty() {
        "built in".to_owned()
    } else {
        info.path.clone()
    };
    match &info.signature {
        Signature::Invalid(why) => finding(
            check,
            Health::Warn,
            format!("{at}: its signature does not pass: {why}"),
        )
        .fix("reinstall Meridian from a release; see docs/reference/plugin-signatures.md"),
        Signature::Unsigned => finding(check, Health::Ok, format!("{at}, not signed")),
        Signature::Verified { key_id } => {
            finding(check, Health::Ok, format!("{at}, signed by {key_id}"))
        }
        Signature::NotChecked => finding(check, Health::Ok, at),
    }
}

/// The tool a target runs: its `program` setting, from the environment, the
/// project's `meridian.yaml` or the plugin's default, found and asked its
/// version.
fn tool_finding(
    name: &str,
    info: &meridian_plugin_host::Info,
    project: Option<&BTreeMap<String, String>>,
) -> Finding {
    let check = format!("tool {name}");
    let Some(setting) = info.settings.iter().find(|s| s.name == "program") else {
        return finding(
            check,
            Health::Skip,
            "the plugin names no program to look for",
        );
    };
    let from_env = std::env::var(&setting.variable)
        .ok()
        .filter(|v| !v.trim().is_empty());
    let (program, source) = match (from_env, project.and_then(|p| p.get("program"))) {
        (Some(v), _) => (v, format!(" (from {})", setting.variable)),
        (None, Some(v)) => (v.clone(), " (from meridian.yaml)".to_owned()),
        (None, None) => (setting.default.clone(), String::new()),
    };
    if program.is_empty() {
        return finding(check, Health::Skip, "no program is set");
    }
    match find_program(&program) {
        Some(path) => {
            let version = run_briefly(&path, &["--version"])
                .and_then(|out| {
                    out.lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .map(str::to_owned)
                })
                .map(|line| format!(": {line}"))
                .unwrap_or_default();
            finding(
                check,
                Health::Ok,
                format!("{}{source}{version}", path.display()),
            )
        }
        None => {
            let mut fix = format!(
                "install {program}, or set {} to where it is; docs/quickstart/install.md \
                 lists what each target needs",
                setting.variable
            );
            if name == "terraform" && on_path("tofu") {
                fix = "OpenTofu is here: set `spec.settings.terraform.program: tofu` in \
                       meridian.yaml, or MERIDIAN_TERRAFORM=tofu"
                    .to_owned();
            }
            finding(
                check,
                Health::Fail,
                format!("{program}{source} is not found"),
            )
            .fix(fix)
        }
    }
}

/// The clouds a document reaches: its cloud credentials, and the clouds its
/// providers or its target imply when it names no credential for them.
fn clouds_of(doc: &meridian_ir::Document) -> Vec<(String, Option<&meridian_ir::Credential>)> {
    let mut clouds: Vec<(String, Option<&meridian_ir::Credential>)> = doc
        .credentials()
        .iter()
        .filter(|c| matches!(c.r#type.as_str(), "aws" | "azure" | "gcp"))
        .map(|c| (c.r#type.clone(), Some(c)))
        .collect();
    let mut implied: Vec<&str> = match doc.target() {
        "cloudformation" => vec!["aws"],
        "bicep" | "arm" => vec!["azure"],
        _ => Vec::new(),
    };
    for resource in doc.resources().iter().filter(|r| r.r#type == "provider") {
        let source = resource
            .params
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        match source.rsplit('/').next().unwrap_or_default() {
            "aws" => implied.push("aws"),
            "azurerm" | "azuread" | "azapi" => implied.push("azure"),
            "google" | "google-beta" => implied.push("gcp"),
            _ => {}
        }
    }
    for cloud in implied {
        if !clouds.iter().any(|(c, _)| c == cloud) {
            clouds.push((cloud.to_owned(), None));
        }
    }
    clouds
}

fn sign_in_findings(
    doc: &meridian_ir::Document,
    env: &meridian_secret::AmbientEnv,
) -> Vec<Finding> {
    clouds_of(doc)
        .into_iter()
        .map(|(cloud, credential)| {
            let check = format!("sign-in {cloud} ({})", doc.name());
            if let Some(credential) = credential.filter(|c| !c.is_ambient()) {
                return finding(
                    check,
                    Health::Skip,
                    format!("the credential {} is declared in full", credential.name),
                )
                .fix("`meridian secret check` checks that its secrets resolve");
            }
            match probe_ambient(&cloud, env) {
                Probe::Present(what) => finding(check, Health::Ok, what),
                Probe::Absent(what) | Probe::Refused(what) => {
                    finding(check, Health::Fail, what).fix(sign_in_fix(&cloud))
                }
                Probe::Unknown(what) | Probe::Unavailable(what) => {
                    finding(check, Health::Warn, what).fix(sign_in_fix(&cloud))
                }
            }
        })
        .collect()
}

/// How to sign in to a cloud without Meridian holding anything: a cloud
/// shell, the cloud's own short-lived SSO login, or a pipeline's federated
/// token. Meridian never signs in itself.
pub(crate) fn sign_in_fix(cloud: &str) -> &'static str {
    match cloud {
        "aws" => {
            "AWS CloudShell is signed in already; on a laptop run `aws sso login` (and set \
             AWS_PROFILE); in a pipeline use OIDC (AWS_ROLE_ARN with \
             AWS_WEB_IDENTITY_TOKEN_FILE)"
        }
        "azure" => {
            "Azure Cloud Shell is signed in already; in a pipeline use federated sign-in \
             (AZURE_CLIENT_ID, AZURE_TENANT_ID and AZURE_FEDERATED_TOKEN_FILE)"
        }
        "gcp" => {
            "Google Cloud Shell is signed in already; on a laptop run `gcloud auth \
             application-default login`; in a pipeline use workload identity federation"
        }
        _ => "see docs/reference/dsl/credentials.md",
    }
}

fn state_findings(state: &State) -> Vec<Finding> {
    let dir = &state.state_dir;
    let shown = dir.display();
    if state.backend != "local" {
        return vec![finding(
            "state",
            Health::Skip,
            format!(
                "the {} backend keeps the record; it is not checked here",
                state.backend
            ),
        )];
    }
    if !dir.exists() {
        let parent = dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        return vec![match std::fs::metadata(parent) {
            Ok(meta) if !meta.permissions().readonly() => finding(
                "state",
                Health::Ok,
                format!("{shown} is made by the first plan or apply"),
            ),
            _ => finding(
                "state",
                Health::Fail,
                format!(
                    "{shown} cannot be made: {} is not writable",
                    parent.display()
                ),
            )
            .fix("run from a directory you can write to, or set --state-dir"),
        }];
    }
    let mut found = vec![match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() && !meta.permissions().readonly() => {
            finding("state", Health::Ok, format!("{shown} is writable"))
        }
        Ok(meta) if !meta.is_dir() => finding(
            "state",
            Health::Fail,
            format!("{shown} is a file, not a directory"),
        )
        .fix("move it, or set --state-dir"),
        _ => finding("state", Health::Fail, format!("{shown} is not writable"))
            .fix("fix its permissions, or set --state-dir"),
    }];
    let backend = LocalBackend::new(dir);
    found.push(match lock::holder(&backend) {
        Ok(None) => finding("lock", Health::Ok, "free"),
        Ok(Some(holder)) => finding(
            "lock",
            Health::Warn,
            format!(
                "held by {} on {} ({}), since {}",
                holder.user, holder.host, holder.command, holder.since
            ),
        )
        .fix(format!(
            "wait for that run; if it was killed, `meridian unlock {}`",
            holder.id
        )),
        Err(why) => finding("lock", Health::Warn, format!("could not be read: {why}")),
    });
    found
}
