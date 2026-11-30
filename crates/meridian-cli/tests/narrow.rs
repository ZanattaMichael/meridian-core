//! `meridian plan --resource/--endpoint` and `meridian apply`'s narrowing,
//! run as a process against the fake target: a run is narrowed to the named
//! resources and endpoints; a target whose runner cannot narrow refuses it
//! (rule `unsupported-narrow-resource`/`unsupported-narrow-endpoint`) rather
//! than running its tool against everything; and a narrowed apply is part of
//! the step, so it is not recorded as applied.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// One Infrastructure document with two resources, for the resource tests.
const INFRA: &str = r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: network
spec:
  target: fake
  resources:
    - id: vm
      type: file
      params:
        content: 10.0.0.5
    - id: disk
      type: file
      params:
        content: disk
"#;

/// A network that hands out two host addresses, and a ResourceSet on each, for
/// the endpoint tests.
const BOTH: &str = r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: network
spec:
  target: fake
  resources:
    - id: host_a
      type: file
      params:
        content: 10.0.0.1
    - id: host_b
      type: file
      params:
        content: 10.0.0.2
  outputs:
    - name: a
      value: "${host_a.content}"
    - name: b
      value: "${host_b.content}"
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web_a
spec:
  target: fake
  targetHost:
    from: infrastructure
    ref: network
    output: a
  resources:
    - id: motd_a
      type: file
      params:
        content: A
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web_b
spec:
  target: fake
  targetHost:
    from: infrastructure
    ref: network
    output: b
  resources:
    - id: motd_b
      type: file
      params:
        content: B
"#;

const ON: &[(&str, &str)] = &[("FAKE_NARROW", "on")];

fn scratch(test: &str, workflow: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("narrow")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), workflow).unwrap();
    dir
}

fn meridian_with(dir: &Path, env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env(
            "MERIDIAN_PLUGIN_DIR",
            meridian_target_fake::plugin_dir().display().to_string(),
        )
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_BACKEND")
        .stdin(Stdio::null())
        .args(args)
        .current_dir(dir);
    for (key, value) in env {
        command.env(key, value);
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

#[test]
fn a_narrowed_plan_is_refused_when_the_target_cannot_narrow() {
    let dir = scratch("refused", INFRA);
    let out = meridian_with(&dir, &[], &["plan", "site.yaml", "--resource", "vm"]);
    assert!(!out.status.success(), "{}", text(&out));
    let said = text(&out);
    assert!(said.contains("unsupported-narrow-resource"), "{said}");
    assert!(said.contains("run against every resource"), "{said}");
}

#[test]
fn a_narrowed_endpoint_run_is_refused_when_the_target_cannot_narrow() {
    let dir = scratch("refused-endpoint", INFRA);
    let out = meridian_with(&dir, &[], &["plan", "site.yaml", "--endpoint", "10.0.0.5"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("unsupported-narrow-endpoint"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_narrowed_plan_lists_only_the_named_resource() {
    let dir = scratch("plan-resource", INFRA);
    let out = meridian_with(&dir, ON, &["plan", "site.yaml", "--resource", "vm"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("+ create files/vm"), "{said}");
    assert!(!said.contains("files/disk"), "{said}");
}

#[test]
fn a_narrowed_apply_runs_only_that_host() {
    let dir = scratch("apply-endpoint", BOTH);
    let out = meridian_with(&dir, ON, &["apply", "site.yaml", "--endpoint", "10.0.0.1"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    // The ResourceSet on 10.0.0.1 runs; the one on 10.0.0.2 is out of the
    // run's endpoints, so it changes nothing.
    assert!(said.contains("+ create files/motd_a"), "{said}");
    assert!(!said.contains("files/motd_b"), "{said}");
}

#[test]
fn a_narrowed_apply_says_it_is_part_of_the_step_and_is_not_recorded() {
    let dir = scratch("apply-resource", INFRA);
    let applied = meridian_with(&dir, ON, &["apply", "site.yaml", "--resource", "vm"]);
    let said = text(&applied);
    assert!(applied.status.success(), "{said}");
    assert!(said.contains("not recorded as applied"), "{said}");

    // The step is not the whole document, so a full plan still has work: the
    // disk it never touched is still to create.
    let planned = meridian_with(&dir, ON, &["plan", "site.yaml"]);
    let said = text(&planned);
    assert!(planned.status.success(), "{said}");
    assert!(said.contains("+ create files/disk"), "{said}");
}

#[test]
fn exact_warns_that_dependencies_are_still_included() {
    let dir = scratch("exact", INFRA);
    let out = meridian_with(
        &dir,
        ON,
        &["plan", "site.yaml", "--resource", "vm", "--exact"],
    );
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(
        said.contains("--exact runs only the named resource"),
        "{said}"
    );
}
