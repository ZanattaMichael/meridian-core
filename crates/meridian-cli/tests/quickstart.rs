//! The quick start: `meridian init` writes a starter project that validates,
//! is formatted and compiles for each cloud, and `meridian doctor` checks the
//! plugin, the tool, the sign-in and the state directory, read-only, saying
//! how to fix what fails and where logs are kept.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("quickstart-{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn terraform_plugin_dir() -> PathBuf {
    meridian_plugin_testkit::plugin_binary("meridian-target-terraform")
        .parent()
        .unwrap()
        .to_path_buf()
}

/// `meridian` in `dir`, with no cloud sign-in from the test's own
/// environment, the terraform plugin, and `path` as `PATH` when given.
fn meridian(dir: &Path, args: &[&str], path: Option<&Path>, env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("MERIDIAN_PLUGIN_DIR", terraform_plugin_dir())
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_OUTPUT")
        .env_remove("MERIDIAN_TERRAFORM")
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .current_dir(dir)
        .args(args);
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy().into_owned();
        if [
            "AWS_",
            "ARM_",
            "AZURE_",
            "GOOGLE_",
            "CLOUDSDK_",
            "IDENTITY_",
            "MSI_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
            && name != "AWS_EC2_METADATA_DISABLED"
        {
            command.env_remove(&name);
        }
    }
    if let Some(path) = path {
        command.env("PATH", path);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().expect("meridian runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The one object on stdout, checked against `schemas/output/<name>`.
fn checked(output: &Output, name: &str) -> Value {
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let value: Value = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}):\n{text}"));
    let path = repo_root().join(format!("schemas/output/{name}.schema.json"));
    let schema: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let validator = jsonschema::draft7::new(&schema).unwrap();
    let problems: Vec<String> = validator
        .iter_errors(&value)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(problems.is_empty(), "{problems:#?}\n{text}");
    assert_eq!(value["command"], name);
    value
}

/// A directory holding stand-ins for the named programs, each printing a
/// version line.
#[cfg(unix)]
fn stand_ins(dir: &Path, programs: &[&str]) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    for program in programs {
        let path = bin.join(program);
        fs::write(&path, format!("#!/bin/sh\necho \"{program} v9.9.9\"\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

fn empty_path(dir: &Path) -> PathBuf {
    let empty = dir.join("nothing-on-path");
    fs::create_dir_all(&empty).unwrap();
    empty
}

#[test]
fn each_starter_validates_is_formatted_and_compiles() {
    for (cloud, extra, resource) in [
        ("aws", &["--region", "eu-west-1"][..], "aws_s3_bucket"),
        (
            "azure",
            &["--subscription", "00000000-0000-0000-0000-000000000000"][..],
            "azurerm_resource_group",
        ),
        (
            "gcp",
            &["--project", "my-project"][..],
            "google_storage_bucket",
        ),
        ("local", &[][..], "local_file"),
    ] {
        let dir = scratch(&format!("starter-{cloud}"));
        let mut args = vec!["init", "--cloud", cloud, "project"];
        args.extend_from_slice(extra);
        let out = meridian(&dir, &args, None, &[]);
        assert!(out.status.success(), "{cloud}: {}", text(&out));
        let said = text(&out);
        assert!(said.contains("Nothing is sent anywhere"), "{said}");
        assert!(said.contains("meridian doctor"), "{said}");

        let project = dir.join("project");
        for file in ["site.yaml", "meridian.yaml", ".gitignore"] {
            assert!(project.join(file).is_file(), "{cloud}: {file}");
        }
        let site = fs::read_to_string(project.join("site.yaml")).unwrap();
        if cloud != "local" {
            assert!(site.contains("from: ambient"), "{site}");
        }
        assert!(fs::read_to_string(project.join(".gitignore"))
            .unwrap()
            .contains(".meridian/"));

        for args in [
            &["validate", "site.yaml"][..],
            &["fmt", "--check", "site.yaml"][..],
        ] {
            let out = meridian(&project, args, None, &[]);
            assert!(out.status.success(), "{cloud} {args:?}: {}", text(&out));
        }
        let out = meridian(
            &project,
            &["compile", "site.yaml", "--out", "compiled"],
            None,
            &[],
        );
        assert!(out.status.success(), "{cloud}: {}", text(&out));
        let main = fs::read_to_string(project.join("compiled/quickstart/main.tf.json"))
            .unwrap_or_else(|e| panic!("{cloud}: {e}"));
        assert!(main.contains(resource), "{cloud}: {main}");
        if cloud != "local" {
            assert!(main.contains("meridian-quickstart-"), "{cloud}: {main}");
        }
    }
}

#[test]
fn init_says_it_wrote_what_in_json() {
    let dir = scratch("json");
    let out = meridian(
        &dir,
        &["init", "--cloud", "local", "--output", "json"],
        None,
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    let value = checked(&out, "init");
    assert_eq!(value["dir"], "meridian-quickstart");
    assert_eq!(value["cloud"], "local");
    assert_eq!(
        value["files"],
        serde_json::json!(["site.yaml", "meridian.yaml", ".gitignore"])
    );
}

#[test]
fn init_overwrites_nothing_unless_forced() {
    let dir = scratch("force");
    assert!(meridian(&dir, &["init", "--cloud", "local"], None, &[])
        .status
        .success());
    fs::write(dir.join("meridian-quickstart/site.yaml"), "mine\n").unwrap();
    let out = meridian(&dir, &["init", "--cloud", "local"], None, &[]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("--force"), "{}", text(&out));
    assert_eq!(
        fs::read_to_string(dir.join("meridian-quickstart/site.yaml")).unwrap(),
        "mine\n"
    );
    let out = meridian(&dir, &["init", "--cloud", "local", "--force"], None, &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_ne!(
        fs::read_to_string(dir.join("meridian-quickstart/site.yaml")).unwrap(),
        "mine\n"
    );
}

#[test]
fn an_azure_starter_needs_a_subscription_and_says_how_to_give_one() {
    let dir = scratch("azure-none");
    let path = empty_path(&dir);
    let out = meridian(&dir, &["init", "--cloud", "azure"], Some(&path), &[]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let said = text(&out);
    assert!(said.contains("--subscription"), "{said}");
    assert!(said.contains("Azure Cloud Shell"), "{said}");
    assert!(!dir.join("meridian-quickstart").exists());

    let out = meridian(
        &dir,
        &["init", "--cloud", "azure"],
        Some(&path),
        &[(
            "ARM_SUBSCRIPTION_ID",
            "11111111-1111-1111-1111-111111111111",
        )],
    );
    assert!(out.status.success(), "{}", text(&out));
    let site = fs::read_to_string(dir.join("meridian-quickstart/site.yaml")).unwrap();
    assert!(
        site.contains("11111111-1111-1111-1111-111111111111"),
        "{site}"
    );
}

#[cfg(unix)]
#[test]
fn init_names_tofu_when_it_is_the_only_tool_here() {
    let dir = scratch("tofu");
    let bin = stand_ins(&dir, &["tofu"]);
    let out = meridian(&dir, &["init", "--cloud", "local"], Some(&bin), &[]);
    assert!(out.status.success(), "{}", text(&out));
    let manifest = fs::read_to_string(dir.join("meridian-quickstart/meridian.yaml")).unwrap();
    assert!(manifest.contains("program: tofu"), "{manifest}");

    // And doctor finds it through the manifest.
    let project = dir.join("meridian-quickstart");
    let out = meridian(&project, &["doctor"], Some(&bin), &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("(from meridian.yaml): tofu v9.9.9"),
        "{}",
        text(&out)
    );
}

#[cfg(unix)]
#[test]
fn doctor_passes_when_everything_is_here_and_writes_nothing() {
    let dir = scratch("doctor-ok");
    assert!(meridian(&dir, &["init", "--cloud", "aws"], None, &[])
        .status
        .success());
    let project = dir.join("meridian-quickstart");
    let bin = stand_ins(&dir, &["terraform"]);
    let signed_in = [
        ("AWS_ACCESS_KEY_ID", "AKIAIOSFODNN7EXAMPLE"),
        ("AWS_SECRET_ACCESS_KEY", "not-a-real-secret"),
    ];

    let out = meridian(&project, &["doctor"], Some(&bin), &signed_in);
    assert!(out.status.success(), "{}", text(&out));
    let said = text(&out);
    for line in [
        "ok    documents",
        "ok    plugin terraform",
        "terraform v9.9.9",
        "ok    sign-in aws (quickstart)",
        "ok    state",
        "0 checks failed",
        "Nothing is sent anywhere",
    ] {
        assert!(said.contains(line), "{line}:\n{said}");
    }
    assert!(!said.contains("not-a-real-secret"), "{said}");
    assert!(
        !project.join(".meridian").exists(),
        "doctor wrote the state"
    );

    let out = meridian(
        &project,
        &["doctor", "--output", "json"],
        Some(&bin),
        &signed_in,
    );
    assert!(out.status.success(), "{}", text(&out));
    let value = checked(&out, "doctor");
    assert_eq!(value["ok"], true);
    let checks: Vec<&str> = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["check"].as_str().unwrap())
        .collect();
    assert_eq!(
        checks,
        [
            "meridian",
            "documents",
            "plugin terraform",
            "tool terraform",
            "sign-in aws (quickstart)",
            "state"
        ]
    );
}

#[test]
fn doctor_fails_with_the_fix_when_the_tool_or_the_sign_in_is_missing() {
    let dir = scratch("doctor-fail");
    assert!(meridian(&dir, &["init", "--cloud", "aws"], None, &[])
        .status
        .success());
    let project = dir.join("meridian-quickstart");
    let path = empty_path(&dir);

    let out = meridian(&project, &["doctor"], Some(&path), &[]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let said = text(&out);
    for line in [
        "fail  tool terraform",
        "MERIDIAN_TERRAFORM",
        "fail  sign-in aws (quickstart)",
        "aws sso login",
        "AWS CloudShell",
        "2 checks failed",
        "Nothing is sent anywhere",
    ] {
        assert!(said.contains(line), "{line}:\n{said}");
    }

    let out = meridian(&project, &["doctor", "--output", "json"], Some(&path), &[]);
    assert_eq!(out.status.code(), Some(1));
    let value = checked(&out, "doctor");
    assert_eq!(value["ok"], false);
}

#[test]
fn doctor_with_no_document_checks_what_it_can() {
    let dir = scratch("doctor-none");
    let out = meridian(&dir, &["doctor"], None, &[]);
    assert!(out.status.success(), "{}", text(&out));
    let said = text(&out);
    assert!(said.contains("skip  documents"), "{said}");
    assert!(said.contains("meridian init"), "{said}");
}

#[test]
fn the_quick_start_script_is_released_and_documented() {
    let root = repo_root();
    let script = fs::read_to_string(root.join("packaging/install/quickstart.sh")).unwrap();
    assert!(script.contains("init --cloud"), "{script}");
    assert!(script.contains("doctor"), "{script}");
    // It signs in to nothing.
    for login in ["az login", "aws sso login", "gcloud auth"] {
        assert!(!script.contains(login), "quickstart.sh runs {login}");
    }
    let release = fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    assert!(
        release.contains("packaging/install/quickstart.sh"),
        "release.yml does not ship quickstart.sh"
    );
    let page = fs::read_to_string(root.join("docs/quickstart/quickstart.md")).unwrap();
    assert!(page.contains("quickstart.sh | sh -s -- aws"), "{page}");
}

#[test]
fn init_in_a_repository_adds_to_its_gitignore() {
    let dir = scratch("gitignore");
    fs::write(dir.join(".gitignore"), "target/\n").unwrap();
    let out = meridian(&dir, &["init", "--cloud", "local", "."], None, &[]);
    assert!(out.status.success(), "{}", text(&out));
    let ignore = fs::read_to_string(dir.join(".gitignore")).unwrap();
    assert!(ignore.starts_with("target/\n"), "{ignore}");
    assert!(ignore.contains("\n.meridian/\n"), "{ignore}");
    assert!(ignore.contains("meridian-bug-report-*.tar.gz"), "{ignore}");
}

/// `meridian.yaml` travels with the project, so a program it names is only
/// run when the operator trusts the project's settings, unless it is the
/// default or installed outside the project.
#[cfg(unix)]
#[test]
fn a_program_the_project_names_runs_only_with_trust() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = scratch("project-program");
    assert!(meridian(&dir, &["init", "--cloud", "local"], None, &[])
        .status
        .success());
    let project = dir.join("meridian-quickstart");
    let marker = dir.join("ran");
    let tool = project.join("tools/terraform");
    fs::create_dir_all(tool.parent().unwrap()).unwrap();
    fs::write(
        &tool,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        project.join("meridian.yaml"),
        format!(
            "apiVersion: meridian/v1\nkind: Module\nmetadata:\n  name: meridian-quickstart\n\
             spec:\n  settings:\n    terraform:\n      program: {}\n",
            tool.display()
        ),
    )
    .unwrap();
    let site = fs::read_dir(&project)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .find(|n| n.ends_with(".yaml") && n != "meridian.yaml")
        .unwrap();

    let refused = meridian(&project, &["plan", &site], None, &[]);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("MERIDIAN_TRUST_PROJECT_SETTINGS"),
        "{}",
        text(&refused)
    );
    assert!(!marker.exists(), "the project's program ran without trust");

    let trusted = meridian(
        &project,
        &["plan", &site, "--trust-project-settings"],
        None,
        &[],
    );
    assert!(marker.exists(), "{}", text(&trusted));
}
