//! `spec.requires` through the command: what a run must have, all of it
//! said at once before anything is resolved, how it is written, and that
//! nothing a requirement names is run or read out (issue 448 part 4).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use meridian_plugin_testkit::{plugin_binary, scratch};

fn meridian(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let ansible = plugin_binary("meridian-target-ansible");
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir);
    for (k, v) in env {
        command.env(k, v);
    }
    if args.first() == Some(&"compile") {
        command.arg("--plugin-dir").arg(ansible.parent().unwrap());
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

fn document(name: &str, requires: &str, labels: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: {name}
  labels: {{{labels}}}
spec:
  target: ansible
  targetHost: {{from: inline, host: {name}1}}
  requires:
{requires}  resources:
    - id: f
      type: file
      params: {{path: /etc/{name}, content: x}}
"
    )
}

fn site(name: &str, files: &[(&str, String)]) -> PathBuf {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("requires-{name}"));
    for (file, body) in files {
        fs::write(dir.join(file), body).unwrap();
    }
    dir
}

#[test]
fn a_run_that_has_everything_required_goes_ahead() {
    let dir = site(
        "met",
        &[(
            "web.yaml",
            document(
                "web",
                "    meridian: \">=0.1\"\n    environment: [REQUIRES_TEST_SET]\n    data: [env, network.cidr]\n    plugins: [target/ansible]\n    tools: [sh]\n",
                "",
            ),
        )],
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--out",
            "out",
            "--set",
            "env=prod",
            "--set",
            "network.cidr=10.0.0.0/8",
        ],
        &[("REQUIRES_TEST_SET", "1")],
    );
    assert!(out.status.success(), "{}", text(&out));
}

#[test]
fn everything_unmet_is_said_at_once_before_anything_runs() {
    let dir = site(
        "unmet",
        &[(
            "web.yaml",
            document(
                "web",
                "    meridian: \">=99\"\n    environment: [REQUIRES_TEST_UNSET]\n    data: [env, network.cidr]\n    plugins: [target/nosuch]\n    targets:\n      nosuch: \">=1\"\n    tools: [no-such-program-for-meridian]\n",
                "",
            ),
        )],
    );
    let out = meridian(
        &dir,
        &["compile", ".", "--out", "out", "--set", "network={}"],
        &[],
    );
    assert!(!out.status.success());
    let said = text(&out);
    let version = env!("CARGO_PKG_VERSION");
    for want in [
        "what the documents require is not here:".to_owned(),
        format!("ResourceSet \"web\": meridian >=99 is required, and this is {version}"),
        "ResourceSet \"web\": the environment variable REQUIRES_TEST_UNSET is not set".to_owned(),
        "ResourceSet \"web\": data.env has no value: give it with --data or --set, or in a layer"
            .to_owned(),
        "ResourceSet \"web\": data.network.cidr has no value".to_owned(),
        "ResourceSet \"web\": the target plugin nosuch is not installed".to_owned(),
        "ResourceSet \"web\": the program no-such-program-for-meridian is not on PATH".to_owned(),
    ] {
        assert!(said.contains(&want), "want {want:?} in:\n{said}");
    }
    // Nothing was compiled.
    assert!(!dir.join("out").exists());
}

#[test]
fn validate_finds_every_mistake_in_how_a_requirement_is_written() {
    let dir = site(
        "written",
        &[(
            "web.yaml",
            document(
                "web",
                "    meridian: \"about one\"
    environment: [\"1BAD\", \"A=B\"]
    data: [\"a..b\", \"$x\"]
    plugins: [secret/vault, target/Bad]
    targets:
      terraform: \"whenever\"
    tools: [/bin/sh, \"../x\", {name: git, version: \">=2\"}]
    endpoints: {types: [host]}
    facts: [os.family]
    colour: red
",
                "",
            ),
        )],
    );
    let said = text(&meridian(&dir, &["validate", "."], &[]));
    for want in [
        "spec.requires.meridian:",
        "spec.requires.environment: \"1BAD\" is not an environment variable's name",
        "spec.requires.environment: \"A=B\" is not an environment variable's name",
        "spec.requires.data: \"a..b\" is not a data key",
        "spec.requires.data: \"$x\" is not a data key",
        "spec.requires.plugins: \"secret/vault\" is not a plugin: write target/<name>, the only kind of plugin there is",
        "spec.requires.plugins: \"target/Bad\" is not a plugin",
        "spec.requires.targets.terraform:",
        "spec.requires.tools[0]: \"/bin/sh\" is not a program's name: it is looked for on PATH, so it has no path",
        "spec.requires.tools[1]: \"../x\" is not a program's name",
        "spec.requires.tools[2].version: a program's version is not checked: Meridian runs no program a document names",
        "spec.requires.endpoints: \"endpoints\" is not available yet",
        "spec.requires.facts: \"facts\" is not available yet",
        "spec.requires.colour: unknown field \"colour\"",
    ] {
        assert!(said.contains(want), "want {want:?} in:\n{said}");
    }
}

/// A tool is looked for, never run: a program that would leave a mark if
/// it ran is required, found and left alone.
#[cfg(unix)]
#[test]
fn a_required_program_is_looked_for_and_never_run() {
    use std::os::unix::fs::PermissionsExt;
    let dir = site(
        "never-run",
        &[(
            "web.yaml",
            document("web", "    tools: [meridian-marker-tool]\n", ""),
        )],
    );
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let mark = dir.join("ran");
    let tool = bin.join("meridian-marker-tool");
    fs::write(&tool, format!("#!/bin/sh\ntouch '{}'\n", mark.display())).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"], &[("PATH", &path)]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!mark.exists(), "the required program was run");
}

/// An environment variable is tested for being set, and its value is never
/// shown, even when the run stops for another requirement.
#[test]
fn a_required_variables_value_is_never_shown() {
    let dir = site(
        "env-hidden",
        &[(
            "web.yaml",
            document(
                "web",
                "    environment: [REQUIRES_TEST_TOKEN]\n    data: [missing]\n",
                "",
            ),
        )],
    );
    let out = meridian(
        &dir,
        &["compile", ".", "--out", "out"],
        &[("REQUIRES_TEST_TOKEN", "t0ken-value-never-shown")],
    );
    assert!(!out.status.success());
    assert!(
        text(&out).contains("data.missing has no value"),
        "{}",
        text(&out)
    );
    assert!(
        !text(&out).contains("t0ken-value-never-shown"),
        "{}",
        text(&out)
    );
    assert!(
        !text(&out).contains("REQUIRES_TEST_TOKEN"),
        "{}",
        text(&out)
    );
}

/// Requirements add up: a Definitions document's apply to every run of its
/// documents, and a document the selector leaves out requires nothing.
#[test]
fn shared_requirements_add_up_and_a_document_left_out_requires_nothing() {
    let shared = "apiVersion: meridian/v1
kind: Definitions
metadata:
  name: org
spec:
  requires:
    data: [region]
";
    let dir = site(
        "add-up",
        &[
            ("org.yaml", shared.to_owned()),
            (
                "web.yaml",
                document("web", "    data: [env]\n", "tier: web"),
            ),
            (
                "db.yaml",
                document("db", "    environment: [REQUIRES_TEST_DB]\n", "tier: db"),
            ),
        ],
    );
    let said = text(&meridian(&dir, &["compile", ".", "--out", "out"], &[]));
    assert!(
        said.contains("Definitions \"org\": data.region has no value"),
        "{said}"
    );
    assert!(
        said.contains("ResourceSet \"web\": data.env has no value"),
        "{said}"
    );
    assert!(
        said.contains("ResourceSet \"db\": the environment variable REQUIRES_TEST_DB is not set"),
        "{said}"
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--out",
            "out",
            "-l",
            "tier=web",
            "--set",
            "region=eu",
            "--set",
            "env=prod",
        ],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
}

#[test]
fn describe_shows_what_a_document_requires() {
    let dir = site(
        "describe",
        &[(
            "web.yaml",
            document(
                "web",
                "    meridian: \">=0.1\"\n    environment: [AWS_PROFILE]\n    data: [env]\n    plugins: [target/ansible]\n    targets:\n      ansible: \">=2.15\"\n    tools: [git]\n",
                "",
            ),
        )],
    );
    let said = text(&meridian(&dir, &["describe", "."], &[]));
    assert!(
        said.contains("  requires      meridian >=0.1; environment: AWS_PROFILE; data: env; tools: git; plugins: target/ansible; targets: ansible >=2.15"),
        "{said}"
    );
}
