//! `meridian init`: a starter project to try Meridian with.
//!
//! It writes one Infrastructure document with one resource that costs
//! nothing, for the `terraform` target, a `meridian.yaml` and a
//! `.gitignore`. The cloud is reached as a credential `from: ambient`: the
//! sign-in the machine already has (a cloud shell, an SSO login, a
//! pipeline's federated token). Nothing is signed in to, fetched or run but
//! a read of the cloud CLI's current project or subscription when none is
//! given.

use crate::*;

/// What `meridian init` was asked for.
pub(crate) struct Starter {
    pub(crate) dir: PathBuf,
    pub(crate) cloud: StarterCloud,
    pub(crate) region: Option<String>,
    pub(crate) project: Option<String>,
    pub(crate) subscription: Option<String>,
    pub(crate) tool: Option<PathBuf>,
    pub(crate) force: bool,
}

/// The document's file name, which `meridian doctor` also looks for.
pub(crate) const STARTER_FILE: &str = "site.yaml";

pub(crate) fn init(starter: &Starter) -> Result<(), Failure> {
    let env = meridian_secret::ambient_environment();
    let suffix = suffix();
    let document = starter_document(starter, &env, &suffix)?;
    let tool = starter
        .tool
        .clone()
        .or_else(|| (!on_path("terraform") && on_path("tofu")).then(|| PathBuf::from("tofu")));
    let gitignore_path = starter.dir.join(".gitignore");
    let gitignore = match std::fs::read_to_string(&gitignore_path) {
        // A repository's own .gitignore is added to, never replaced.
        Ok(existing) => with_ignored(&existing),
        Err(_) => GITIGNORE.to_owned(),
    };
    let files = [
        (STARTER_FILE, document),
        (meridian_module::MANIFEST_FILE, manifest(tool.as_deref())),
        (".gitignore", gitignore),
    ];
    if !starter.force {
        if let Some((name, _)) = files
            .iter()
            .filter(|(name, _)| *name != ".gitignore")
            .find(|(name, _)| starter.dir.join(name).exists())
        {
            return Err(Failure::Message(format!(
                "{} already exists; pass --force to overwrite it, or name another directory",
                starter.dir.join(name).display()
            )));
        }
    }
    std::fs::create_dir_all(&starter.dir)
        .map_err(|e| Failure::Message(format!("making {}: {e}", starter.dir.display())))?;
    for (name, content) in &files {
        let path = starter.dir.join(name);
        std::fs::write(&path, content)
            .map_err(|e| Failure::Message(format!("writing {}: {e}", path.display())))?;
    }

    let dir = starter.dir.display().to_string();
    let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
    if json_output() {
        emit(
            true,
            body([
                ("dir", dir.into()),
                ("cloud", cloud_name(starter.cloud).into()),
                ("files", names.into()),
                ("logs", LOGS_NOTICE.into()),
            ]),
        );
        return Ok(());
    }
    outln!(
        "wrote {} in {dir}: {}",
        count(names.len(), "file"),
        names.join(", ")
    );
    outln!("{}", what_it_makes(starter.cloud));
    outln!("");
    outln!("next:");
    outln!("  cd {dir}");
    outln!("  meridian doctor        # checks the plugin, the tool and the sign-in");
    outln!("  meridian plan site.yaml");
    outln!("  meridian apply site.yaml");
    outln!("  meridian destroy site.yaml");
    outln!("");
    outln!("{LOGS_NOTICE}");
    Ok(())
}

/// What `init` and `doctor` say about logs.
pub(crate) const LOGS_NOTICE: &str = "Logs: each run's tool output is saved on this machine, \
     masked, under .meridian/runs/<run>/logs. Nothing is sent anywhere. To share a run, \
     `meridian bug-report --show` prints what the file would hold, and `meridian bug-report` \
     writes it for you to attach to an issue at \
     https://github.com/ZanattaMichael/meridian-core/issues";

const GITIGNORE: &str = "# Meridian's state, the tools' working files and each run's logs.\n\
                         .meridian/\n\
                         meridian-bug-report-*.tar.gz\n";

/// The patterns the starter needs ignored.
const IGNORED: [&str; 2] = [".meridian/", "meridian-bug-report-*.tar.gz"];

/// An existing `.gitignore` with each of [`IGNORED`] it lacks added at the end.
fn with_ignored(existing: &str) -> String {
    let missing: Vec<&str> = IGNORED
        .iter()
        .copied()
        .filter(|pattern| !existing.lines().any(|line| line.trim() == *pattern))
        .collect();
    if missing.is_empty() {
        return existing.to_owned();
    }
    let mut text = existing.to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("# Meridian's state, the tools' working files and each run's logs.\n");
    for pattern in missing {
        text.push_str(pattern);
        text.push('\n');
    }
    text
}

fn cloud_name(cloud: StarterCloud) -> &'static str {
    match cloud {
        StarterCloud::Aws => "aws",
        StarterCloud::Azure => "azure",
        StarterCloud::Gcp => "gcp",
        StarterCloud::Local => "local",
    }
}

fn what_it_makes(cloud: StarterCloud) -> &'static str {
    match cloud {
        StarterCloud::Aws => "It makes one empty S3 bucket, which costs nothing while it is empty.",
        StarterCloud::Azure => "It makes one empty resource group, which costs nothing.",
        StarterCloud::Gcp => {
            "It makes one empty Cloud Storage bucket, which costs nothing while it is empty."
        }
        StarterCloud::Local => "It makes one file on this machine, and needs no cloud account.",
    }
}

fn manifest(tool: Option<&Path>) -> String {
    let mut text = String::from(
        "# The project. `meridian doctor` reads it for the settings below.\n\
         apiVersion: meridian/v1\n\
         kind: Module\n\
         metadata:\n  name: meridian-quickstart\n",
    );
    match tool {
        None => text.push_str("spec: {}\n"),
        Some(tool) => {
            text.push_str(
                "spec:\n  settings:\n    terraform:\n      # The program the terraform target runs.\n      program: ",
            );
            text.push_str(&yaml_text(&tool.display().to_string()));
            text.push('\n');
        }
    }
    text
}

/// The starter document for the cloud asked for.
pub(crate) fn starter_document(
    starter: &Starter,
    env: &meridian_secret::AmbientEnv,
    suffix: &str,
) -> Result<String, Failure> {
    let from_env = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| env.get(*name).filter(|v| !v.trim().is_empty()).cloned())
    };
    let name = format!("meridian-quickstart-{suffix}");
    let head = |what: &str| {
        format!(
            "# The Meridian quick start: {what}\n\
             #\n\
             #   meridian doctor\n\
             #   meridian plan site.yaml\n\
             #   meridian apply site.yaml\n\
             #   meridian destroy site.yaml\n\
             apiVersion: meridian/v1\n\
             kind: Infrastructure\n\
             metadata:\n  name: quickstart\n\
             spec:\n  target: terraform\n"
        )
    };
    let signed_in = |kind: &str, extra: &str| {
        format!(
            "  # The sign-in this machine already has: a cloud shell, an SSO login or a\n\
             \x20 # pipeline's federated token. Meridian holds no value of it.\n\
             \x20 credentials:\n    - name: me\n      type: {kind}\n      from: ambient\n{extra}\
             \x20 endpoint:\n    type: cloud\n    credential: me\n"
        )
    };
    let text = match starter.cloud {
        StarterCloud::Aws => {
            let region = starter
                .region
                .clone()
                .or_else(|| from_env(&["AWS_REGION", "AWS_DEFAULT_REGION"]))
                .unwrap_or_else(|| "us-east-1".to_owned());
            let region = yaml_text(&region);
            format!(
                "{}{}  resources:\n\
                 \x20   - id: aws\n      type: provider\n      params:\n        source: hashicorp/aws\n        version: \"~> 5.0\"\n        region: {region}\n\n\
                 \x20   - id: bucket\n      type: aws_s3_bucket\n      params:\n        bucket: {name}\n        force_destroy: true\n        tags:\n          purpose: meridian-quickstart\n",
                head("one empty S3 bucket on AWS."),
                signed_in("aws", &format!("      region: {region}\n")),
            )
        }
        StarterCloud::Azure => {
            let subscription = starter
                .subscription
                .clone()
                .or_else(|| from_env(&["ARM_SUBSCRIPTION_ID", "AZURE_SUBSCRIPTION_ID"]))
                .or_else(|| {
                    read_cli(
                        "az",
                        &["account", "show", "--query", "id", "--output", "tsv"],
                    )
                })
                .ok_or_else(|| {
                    Failure::Message(
                        "no Azure subscription: pass --subscription, set ARM_SUBSCRIPTION_ID, or \
                         run this in Azure Cloud Shell"
                            .to_owned(),
                    )
                })?;
            let location = yaml_text(starter.region.as_deref().unwrap_or("eastus"));
            let subscription = yaml_text(&subscription);
            format!(
                "{}{}  resources:\n\
                 \x20   - id: azurerm\n      type: provider\n      params:\n        source: hashicorp/azurerm\n        version: \"~> 4.0\"\n        features: {{}}\n        subscription_id: {subscription}\n\n\
                 \x20   - id: group\n      type: azurerm_resource_group\n      params:\n        name: {name}\n        location: {location}\n        tags:\n          purpose: meridian-quickstart\n",
                head("one empty resource group on Azure."),
                signed_in("azure", &format!("      subscriptionId: {subscription}\n")),
            )
        }
        StarterCloud::Gcp => {
            let project = starter
                .project
                .clone()
                .or_else(|| from_env(&["GOOGLE_CLOUD_PROJECT", "CLOUDSDK_CORE_PROJECT"]))
                .or_else(|| read_cli("gcloud", &["config", "get-value", "project"]))
                .ok_or_else(|| {
                    Failure::Message(
                        "no Google Cloud project: pass --project, set GOOGLE_CLOUD_PROJECT, or \
                         run this in Google Cloud Shell"
                            .to_owned(),
                    )
                })?;
            let region = yaml_text(starter.region.as_deref().unwrap_or("us-central1"));
            let project = yaml_text(&project);
            format!(
                "{}{}  resources:\n\
                 \x20   - id: google\n      type: provider\n      params:\n        source: hashicorp/google\n        version: \"~> 6.0\"\n        project: {project}\n        region: {region}\n\n\
                 \x20   - id: bucket\n      type: google_storage_bucket\n      params:\n        name: {name}\n        location: {region}\n        force_destroy: true\n        uniform_bucket_level_access: true\n        labels:\n          purpose: meridian-quickstart\n",
                head("one empty Cloud Storage bucket on Google Cloud."),
                signed_in("gcp", &format!("      project: {project}\n")),
            )
        }
        StarterCloud::Local => {
            let dir = meridian_sdk::tool::absolute_path(&starter.dir);
            let file = yaml_text(&dir.join("hello.txt").display().to_string());
            format!(
                "{}  resources:\n\
                 \x20   - id: local\n      type: provider\n      params:\n        source: hashicorp/local\n        version: \"~> 2.5\"\n\n\
                 \x20   - id: hello\n      type: local_file\n      params:\n        filename: {file}\n        content: \"Hello from Meridian\\n\"\n        file_permission: \"0644\"\n",
                head("one file on this machine, no cloud account needed."),
            )
        }
    };
    Ok(text)
}

/// A YAML scalar for `text`: as it is when it is plain, quoted otherwise.
fn yaml_text(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
        && !text
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '-')
        && !matches!(
            text.to_ascii_lowercase().as_str(),
            "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "y" | "n"
        );
    if plain {
        text.to_owned()
    } else {
        serde_json::to_string(text).expect("a string renders as JSON")
    }
}

/// Eight hex digits that make the starter's bucket name unlikely to be
/// taken: bucket names are global on AWS and Google Cloud.
fn suffix() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    );
    hasher.write_u32(std::process::id());
    format!("{:08x}", hasher.finish() as u32)
}

/// Whether `program` is on `PATH`, or is a path to a file.
pub(crate) fn on_path(program: &str) -> bool {
    find_program(program).is_some()
}

/// Where `program` is: itself when it names a file, else the first match on
/// `PATH` (with Windows' extensions).
pub(crate) fn find_program(program: &str) -> Option<PathBuf> {
    let given = Path::new(program);
    if given.components().count() > 1 {
        return given.is_file().then(|| given.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_owned())
            .split(';')
            .map(str::to_owned)
            .chain([String::new()])
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path).find_map(|dir| {
        extensions.iter().find_map(|ext| {
            let candidate = dir.join(format!("{program}{ext}"));
            candidate.is_file().then_some(candidate)
        })
    })
}

/// The first line a cloud CLI prints for a read, when it is installed and
/// answers within a few seconds; `None` otherwise.
fn read_cli(program: &str, args: &[&str]) -> Option<String> {
    let path = find_program(program)?;
    let line = run_briefly(&path, args)?;
    let line = line.lines().next()?.trim().to_owned();
    (!line.is_empty() && line != "(unset)").then_some(line)
}

/// Runs a program for at most ten seconds and returns what it printed on
/// standard output, when it ended well.
pub(crate) fn run_briefly(program: &Path, args: &[&str]) -> Option<String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_text_quotes_what_yaml_would_read_otherwise() {
        assert_eq!(yaml_text("us-east-1"), "us-east-1");
        assert_eq!(yaml_text("yes"), "\"yes\"");
        assert_eq!(yaml_text("1234-abcd"), "\"1234-abcd\"");
        assert_eq!(yaml_text("a b"), "\"a b\"");
        assert_eq!(yaml_text(""), "\"\"");
    }

    #[test]
    fn an_existing_gitignore_gains_only_the_lines_it_lacks() {
        assert_eq!(
            with_ignored("target/\n.meridian/"),
            "target/\n.meridian/\n# Meridian's state, the tools' working files and each run's logs.\nmeridian-bug-report-*.tar.gz\n"
        );
        let full = "target/\n.meridian/\nmeridian-bug-report-*.tar.gz\n";
        assert_eq!(with_ignored(full), full);
    }

    #[test]
    fn suffix_is_eight_hex_digits() {
        let s = suffix();
        assert_eq!(s.len(), 8);
        assert!(s.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
