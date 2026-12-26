//! End to end: whole journeys through the real `meridian` binary and the
//! real fake-target plugin process, the way an operator uses Meridian, from
//! a new document to its destruction. Each step is a separate process that
//! reads only what the earlier steps left on disk, so these catch what the
//! per-command tests cannot: one command's record, state or lock written in
//! a way a later command misreads.
//!
//! The commands are tested one by one, with their exact output, elsewhere
//! (`safety.rs`, `output.rs`, `diagnose.rs`, `logs.rs`, `reporting.rs`,
//! `destroy.rs`). Here the assertions are the contract between steps: exit
//! codes, what is on disk, and the JSON each step prints.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const SITE: &str = r#"apiVersion: meridian/v1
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
  outputs:
    - name: address
      value: "${vm.content}"
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: fake
  targetHost:
    from: infrastructure
    ref: network
    output: address
  resources:
    - id: motd
      type: file
      params:
        content: MOTD
    - id: banner
      type: file
      params:
        content: BANNER
      dependsOn:
        - resource: motd
"#;

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("end-to-end")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, motd: &str, banner: &str) {
    fs::write(
        dir.join("site.yaml"),
        SITE.replace("MOTD", motd).replace("BANNER", banner),
    )
    .unwrap();
}

fn meridian(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir)
        .env("MERIDIAN_PLUGIN_DIR", meridian_target_fake::plugin_dir())
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_BACKEND")
        .env_remove("MERIDIAN_OUTPUT")
        .env_remove("MERIDIAN_NO_LOGS")
        .output()
        .expect("meridian runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Runs a step and checks its exit code, showing everything when it is not
/// the one expected.
fn step(dir: &Path, args: &[&str], code: i32) -> Output {
    let out = meridian(dir, args);
    assert_eq!(
        out.status.code(),
        Some(code),
        "meridian {}\n--- stdout\n{}\n--- stderr\n{}",
        args.join(" "),
        text(&out.stdout),
        text(&out.stderr)
    );
    out
}

/// A step run with `--output json`: its one object.
fn json(dir: &Path, args: &[&str], code: i32) -> Value {
    let mut all = vec!["--output", "json"];
    all.extend_from_slice(args);
    let out = step(dir, &all, code);
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(&out.stdout)))
}

/// What the fake tool has applied for a resource of `web`, if anything.
fn on_disk(dir: &Path, id: &str) -> Option<String> {
    fs::read_to_string(
        dir.join(".meridian/resourceset/web/fake/current/files")
            .join(id),
    )
    .ok()
}

fn runs(dir: &Path) -> Vec<Value> {
    json(dir, &["runs"], 0)["runs"].as_array().unwrap().clone()
}

#[test]
fn a_workflow_goes_from_a_new_document_to_destroyed_with_every_step_reading_the_last() {
    let dir = scratch("lifecycle");
    write(&dir, "welcome", "v1");

    // Author: the layout is the standard one, the document is valid and
    // compiles to the tool's own files without touching anything.
    step(&dir, &["fmt", "site.yaml"], 0);
    let formatted = fs::read_to_string(dir.join("site.yaml")).unwrap();
    step(&dir, &["fmt", "--check", "site.yaml"], 0);
    assert_eq!(
        fs::read_to_string(dir.join("site.yaml")).unwrap(),
        formatted
    );
    step(&dir, &["validate", "site.yaml"], 0);
    step(&dir, &["lint", "site.yaml"], 0);
    step(&dir, &["compile", "site.yaml", "--out", "out"], 0);
    assert!(dir.join("out").is_dir());
    assert_eq!(on_disk(&dir, "motd"), None, "compiling applied nothing");

    // Plan: changes are waiting, which a pipeline reads from exit code 2.
    step(&dir, &["plan", "site.yaml", "--detailed-exitcode"], 2);

    // Apply, then everything agrees that nothing is left to do.
    step(&dir, &["apply", "site.yaml"], 0);
    assert_eq!(on_disk(&dir, "motd").as_deref(), Some("welcome"));
    assert_eq!(on_disk(&dir, "banner").as_deref(), Some("v1"));
    step(&dir, &["plan", "site.yaml", "--detailed-exitcode"], 0);
    step(&dir, &["drift", "site.yaml"], 0);

    // Someone edits the machine by hand: drift sees it and changes nothing,
    // the next apply puts it back.
    let tool_state = dir.join(".meridian/resourceset/web/fake/state.json");
    let state = fs::read_to_string(&tool_state).unwrap();
    fs::write(&tool_state, state.replace("welcome", "edited by hand")).unwrap();
    step(&dir, &["drift", "site.yaml"], 2);
    assert_eq!(on_disk(&dir, "motd").as_deref(), Some("welcome"));
    step(&dir, &["apply", "site.yaml"], 0);
    step(&dir, &["drift", "site.yaml"], 0);

    // A change to the document is applied, and rollback puts the previous
    // apply back.
    write(&dir, "welcome", "v2");
    step(&dir, &["apply", "site.yaml"], 0);
    assert_eq!(on_disk(&dir, "banner").as_deref(), Some("v2"));
    step(&dir, &["rollback", "site.yaml"], 0);
    assert_eq!(on_disk(&dir, "banner").as_deref(), Some("v1"));

    // The record: every command that ran left a run, the last succeeded,
    // and its report and bug report can be written from the record alone.
    let recorded = runs(&dir);
    let modes: Vec<&str> = recorded
        .iter()
        .map(|r| r["mode"].as_str().unwrap())
        .collect();
    assert!(
        modes.contains(&"apply") && modes.contains(&"drift") && modes.contains(&"plan"),
        "{modes:?}"
    );
    assert!(
        recorded.iter().all(|r| r["status"] == "succeeded"),
        "{recorded:#?}"
    );
    let status = json(&dir, &["status"], 0);
    assert!(status.to_string().contains("succeeded"), "{status}");
    step(
        &dir,
        &["report", "--format", "junit", "--out", "report.xml"],
        0,
    );
    let junit = fs::read_to_string(dir.join("report.xml")).unwrap();
    assert!(
        junit.contains("<testsuite") && !junit.contains("<failure"),
        "{junit}"
    );
    step(&dir, &["bug-report", "--out", "bug.tar.gz"], 0);
    assert!(fs::metadata(dir.join("bug.tar.gz")).unwrap().len() > 0);

    // Destroy, last stage first; afterwards a plan wants everything again.
    step(&dir, &["destroy", "site.yaml", "--yes"], 0);
    assert_eq!(on_disk(&dir, "motd"), None);
    assert_eq!(on_disk(&dir, "banner"), None);
    step(&dir, &["plan", "site.yaml", "--detailed-exitcode"], 2);
    // No run left the lock behind.
    let status = json(&dir, &["status"], 0);
    assert!(status["lock"].is_null(), "{status}");
}

#[test]
fn a_failed_apply_is_diagnosed_from_its_record_and_fixed_by_the_next_apply() {
    let dir = scratch("failure");
    write(&dir, "welcome", "FAIL");

    step(&dir, &["apply", "site.yaml"], 1);
    // The stage before the failing one was applied; the failing stage
    // applied nothing.
    let vm = dir.join(".meridian/infrastructure/network/fake/current/files/vm");
    assert_eq!(fs::read_to_string(vm).unwrap(), "10.0.0.5");
    assert_eq!(on_disk(&dir, "motd"), None);
    assert_eq!(on_disk(&dir, "banner"), None);

    let failed = runs(&dir);
    assert_eq!(failed.last().unwrap()["status"], "failed", "{failed:#?}");

    // diagnose and logs read the record of that run, and name the step and
    // the resource that broke.
    let diagnosis = json(&dir, &["diagnose"], 0);
    let said = diagnosis.to_string();
    assert!(
        said.contains("web") && said.contains("banner"),
        "{diagnosis:#}"
    );
    let logs = step(&dir, &["logs"], 0);
    assert!(text(&logs.stdout).contains("web"), "{}", text(&logs.stdout));
    step(
        &dir,
        &["report", "--format", "junit", "--out", "failed.xml"],
        0,
    );
    assert!(fs::read_to_string(dir.join("failed.xml"))
        .unwrap()
        .contains("<failure"));

    // Fixed in the document, applied again: the run succeeds and only the
    // stage that failed has anything left to change.
    write(&dir, "welcome", "fixed");
    step(&dir, &["apply", "site.yaml"], 0);
    assert_eq!(on_disk(&dir, "banner").as_deref(), Some("fixed"));
    step(&dir, &["plan", "site.yaml", "--detailed-exitcode"], 0);
    assert_eq!(runs(&dir).last().unwrap()["status"], "succeeded");
}

#[test]
fn a_saved_plan_is_applied_exactly_and_refused_once_the_document_moved_on() {
    let dir = scratch("saved-plan");
    write(&dir, "welcome", "v1");

    step(&dir, &["plan", "site.yaml", "--out", "site.plan"], 0);
    assert!(dir.join("site.plan").is_file());
    step(&dir, &["apply", "--plan", "site.plan"], 0);
    assert_eq!(on_disk(&dir, "banner").as_deref(), Some("v1"));
    step(&dir, &["plan", "site.yaml", "--detailed-exitcode"], 0);

    // A plan made before the document changed is not applied over the
    // change.
    write(&dir, "welcome", "v2");
    step(&dir, &["plan", "site.yaml", "--out", "v2.plan"], 0);
    write(&dir, "welcome", "v3");
    let refused = step(&dir, &["apply", "--plan", "v2.plan"], 1);
    assert!(
        text(&refused.stdout).contains("the document no longer compiles to what was planned"),
        "{}",
        text(&refused.stdout)
    );
    assert_eq!(
        on_disk(&dir, "banner").as_deref(),
        Some("v1"),
        "nothing was applied"
    );
}
