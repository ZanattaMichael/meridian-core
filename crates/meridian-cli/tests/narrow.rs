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
    // HOSTED declares the endpoint, so the refusal is the capability's rather
    // than `unknown-narrow-name`.
    let dir = scratch("refused-endpoint", HOSTED);
    let out = meridian_with(&dir, &[], &["plan", "site.yaml", "--endpoint", "10.0.0.9"]);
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
// Appended tests for issue 216 part 1 review: the dependsOn closure, the
// names a document must have, and a narrowed apply recorded as partial.

/// A second Infrastructure document, with none of [`INFRA`]'s resources.
const OTHER: &str = r#"---
apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: other
spec:
  target: fake
  resources:
    - id: cache
      type: file
      params:
        content: cache
"#;

/// One Infrastructure document that produces an output from a resource, so a
/// narrowed apply has something it could wrongly claim for the step.
const OUTPUTS: &str = r#"apiVersion: meridian/v1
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
    - name: host
      value: "${vm.content}"
"#;

/// A ResourceSet on a host written into the document, reading a value from
/// the Infrastructure document beside it.
const IMPORTS: &str = r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: network
spec:
  target: fake
  resources:
    - id: host_a
      type: file
      params:
        content: 10.0.0.5
  outputs:
    - name: a
      value: "${host_a.content}"
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: fake
  targetHost:
    from: inline
    host: 10.0.0.5
  imports:
    - name: upstream
      from: output
      ref: network
      output: a
  resources:
    - id: motd
      type: file
      params:
        content: hello
"#;

/// One Infrastructure document where `b` depends on `a`.
const DEPENDS: &str = r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: network
spec:
  target: fake
  resources:
    - id: a
      type: file
      params:
        content: a
    - id: b
      type: file
      params:
        content: b
      dependsOn:
        - resource: a
"#;

/// One ResourceSet on a host written into the document, so the run can tell
/// a named endpoint from one no document has.
const HOSTED: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: fake
  targetHost:
    from: inline
    host: 10.0.0.9
  resources:
    - id: motd
      type: file
      params:
        content: hello
"#;

#[test]
fn a_named_resource_brings_the_ones_it_depends_on() {
    let dir = scratch("depends", DEPENDS);
    let out = meridian_with(&dir, ON, &["plan", "site.yaml", "--resource", "b"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("+ create files/a"), "{said}");
    assert!(said.contains("+ create files/b"), "{said}");
}

#[test]
fn exact_leaves_the_dependencies_out() {
    let dir = scratch("depends-exact", DEPENDS);
    let out = meridian_with(
        &dir,
        ON,
        &["plan", "site.yaml", "--resource", "b", "--exact"],
    );
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(!said.contains("files/a"), "{said}");
    assert!(said.contains("+ create files/b"), "{said}");
    assert!(
        said.contains("--exact runs only the named resource"),
        "{said}"
    );
}

#[test]
fn a_resource_no_document_has_is_refused_before_anything_runs() {
    let dir = scratch("unknown-resource", INFRA);
    let out = meridian_with(&dir, ON, &["plan", "site.yaml", "--resource", "web_srvice"]);
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("unknown-narrow-name"), "{said}");
    assert!(said.contains("web_srvice"), "{said}");
    assert!(
        said.contains("vm"),
        "the refusal says what there is: {said}"
    );
}

#[test]
fn an_endpoint_no_document_configures_is_refused_before_anything_runs() {
    let dir = scratch("unknown-endpoint", HOSTED);
    let out = meridian_with(&dir, ON, &["plan", "site.yaml", "--endpoint", "10.0.0.99"]);
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("unknown-narrow-name"), "{said}");
    assert!(said.contains("10.0.0.99"), "{said}");
    assert!(said.contains("10.0.0.9"), "{said}");
}

#[test]
fn an_endpoint_is_refused_when_the_run_declares_no_host_at_all() {
    // No document here has a `targetHost`, so no endpoint can be named. Left
    // to the stage, a target that can narrow would ignore the empty host and
    // run the whole stage, reporting success.
    let dir = scratch("no-host-endpoint", INFRA);
    let out = meridian_with(&dir, ON, &["plan", "site.yaml", "--endpoint", "10.0.0.99"]);
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("unknown-narrow-name"), "{said}");
    assert!(said.contains("10.0.0.99"), "{said}");
    assert!(said.contains("configure nothing"), "{said}");
}

#[test]
fn a_saved_plan_is_never_narrowed() {
    let dir = scratch("plan-conflict", INFRA);
    let out = meridian_with(
        &dir,
        ON,
        &[
            "apply",
            "site.yaml",
            "--plan",
            "saved.mplan",
            "--endpoint",
            "10.0.0.5",
        ],
    );
    let said = text(&out);
    assert_eq!(out.status.code(), Some(2), "{said}");
    assert!(said.contains("cannot be used with"), "{said}");
}

#[test]
fn a_plan_taken_before_a_narrowed_apply_is_refused() {
    // The narrowed apply is an apply: the step's world has moved on since the
    // plan was taken, so the plan may no longer say what would change.
    let dir = scratch("plan-partial", INFRA);
    let planned = meridian_with(&dir, ON, &["plan", "site.yaml", "--out", "saved.mplan"]);
    assert!(planned.status.success(), "{}", text(&planned));

    let narrowed = meridian_with(&dir, ON, &["apply", "site.yaml", "--resource", "vm"]);
    assert!(narrowed.status.success(), "{}", text(&narrowed));

    let applied = meridian_with(&dir, ON, &["apply", "site.yaml", "--plan", "saved.mplan"]);
    let said = text(&applied);
    assert_eq!(applied.status.code(), Some(1), "{said}");
    assert!(
        said.contains("was applied since the plan was taken"),
        "{said}"
    );
}

#[test]
fn a_narrowed_apply_is_recorded_as_part_of_the_step() {
    let dir = scratch("partial-record", INFRA);
    let full = meridian_with(&dir, ON, &["apply", "site.yaml"]);
    assert!(full.status.success(), "{}", text(&full));

    let narrowed = meridian_with(&dir, ON, &["apply", "site.yaml", "--resource", "vm"]);
    let said = text(&narrowed);
    assert!(narrowed.status.success(), "{said}");
    assert!(said.contains("part of the step"), "{said}");

    // The step was applied, and stays applied: a narrowed apply is part of
    // it, not a reason to look never-applied. The record says part of it ran.
    let state = fs::read_to_string(dir.join(".meridian/state.json")).expect("the run-state");
    assert!(state.contains(r#""status":"applied""#), "{state}");
    assert!(state.contains(r#""partial":true"#), "{state}");

    let status = meridian_with(&dir, ON, &["status"]);
    let said = text(&status);
    assert!(status.status.success(), "{said}");
    assert!(said.contains("): partial"), "{said}");
}

#[test]
fn a_narrowed_apply_reports_no_outputs_as_the_steps() {
    // The document produces an output from a resource. A narrowed apply of
    // it produces that output again, but it is what part of the step
    // produced, so the report does not claim it for the step.
    let dir = scratch("partial-outputs", OUTPUTS);
    let full = meridian_with(&dir, ON, &["apply", "site.yaml", "--output", "json"]);
    assert!(full.status.success(), "{}", text(&full));
    let full: serde_json::Value = serde_json::from_slice(&full.stdout).expect("one object");
    let network = &full["stages"][0];
    assert_eq!(network["status"], "applied", "{full}");
    assert!(
        !network["outputs"].as_array().expect("outputs").is_empty(),
        "{full}"
    );

    let narrowed = meridian_with(
        &dir,
        ON,
        &["apply", "site.yaml", "--resource", "vm", "--output", "json"],
    );
    assert!(narrowed.status.success(), "{}", text(&narrowed));
    let narrowed: serde_json::Value = serde_json::from_slice(&narrowed.stdout).expect("one object");
    let network = &narrowed["stages"][0];
    assert!(
        network["outputs"].as_array().expect("outputs").is_empty(),
        "{narrowed}"
    );
}

#[test]
fn a_drift_check_after_a_narrowed_apply_reports_what_it_skipped_as_pending() {
    // A narrowed apply runs part of the step. The document was edited before
    // it, so the rest of the step is waiting to be applied; a drift check
    // compares against the artifact the last full apply applied and must not
    // report that rest as drift.
    let dir = scratch("drift-partial", INFRA);
    let full = meridian_with(&dir, ON, &["apply", "site.yaml"]);
    assert!(full.status.success(), "{}", text(&full));

    let edited = INFRA.replace("content: disk", "content: disk, edited");
    fs::write(dir.join("site.yaml"), &edited).expect("the document");

    let narrowed = meridian_with(&dir, ON, &["apply", "site.yaml", "--resource", "vm"]);
    assert!(narrowed.status.success(), "{}", text(&narrowed));

    let drift = meridian_with(&dir, ON, &["drift", "site.yaml"]);
    let said = text(&drift);
    assert!(drift.status.success(), "{said}");
    assert!(!said.contains("DRIFTED"), "{said}");
    assert!(said.contains("pending"), "{said}");
}

#[test]
fn a_first_narrowed_apply_records_the_step_as_failed_and_partial() {
    // None of the step has been applied whole, so the run-state cannot say it
    // is applied: it says `failed` with `partial` set, and the run's own step
    // says `partial`. docs/reference/state.md states this.
    let dir = scratch("first-partial", INFRA);
    let out = meridian_with(&dir, ON, &["apply", "site.yaml", "--resource", "vm"]);
    assert!(out.status.success(), "{}", text(&out));

    let state = fs::read_to_string(dir.join(".meridian/state.json")).expect("the run-state");
    assert!(state.contains(r#""status":"failed""#), "{state}");
    assert!(state.contains(r#""partial":true"#), "{state}");

    let status = meridian_with(&dir, ON, &["status"]);
    let said = text(&status);
    assert!(status.status.success(), "{said}");
    assert!(said.contains("): partial"), "{said}");
}

#[test]
fn a_document_with_none_of_the_named_resources_is_left_out() {
    // `--resource vm` names `network`'s resource and none of `other`'s.
    // Handing the name to `other`'s tool would narrow it to nothing, and a
    // target that cannot narrow refuses the whole run instead, so the
    // document is left out of it and the run says so.
    let dir = scratch("left-out", &format!("{INFRA}{OTHER}"));
    let out = meridian_with(&dir, ON, &["plan", "site.yaml", "--resource", "vm"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("+ create files/vm"), "{said}");
    assert!(!said.contains("files/cache"), "{said}");
    assert!(said.contains("is left out"), "{said}");
    assert!(said.contains("\"other\""), "{said}");
}

#[test]
fn a_document_a_kept_stage_imports_from_is_kept() {
    // `motd` is `web`'s, and `web` reads a value from `network`, which has
    // none of the named resources. Left out, the import would have nothing to
    // read; it stays, and runs whole.
    let dir = scratch("imported", IMPORTS);
    let out = meridian_with(&dir, ON, &["apply", "site.yaml", "--resource", "motd"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("+ create files/host_a"), "{said}");
    assert!(said.contains("+ create files/motd"), "{said}");
    assert!(!said.contains("left out"), "{said}");
    assert!(!said.contains("deferred"), "{said}");
}

#[test]
fn a_document_that_hands_out_the_host_is_kept_and_runs_whole() {
    // `motd_a` is `web_a`'s. `web_b` has none of it and is left out;
    // `network` stays, because `web_a` takes its host from it, and runs
    // whole: no resource of its own was named, so it is not narrowed and its
    // apply is not part of a step.
    let dir = scratch("host-whole", BOTH);
    let out = meridian_with(
        &dir,
        ON,
        &[
            "apply",
            "site.yaml",
            "--resource",
            "motd_a",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("one object");
    let stages = report["stages"].as_array().expect("stages");
    let names: Vec<&str> = stages
        .iter()
        .map(|stage| stage["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(names, ["network", "web_a"], "{report}");
    assert_eq!(stages[0]["status"], "applied", "{report}");
    assert!(
        !stages[0]["warnings"]
            .to_string()
            .contains("not recorded as applied"),
        "network is not narrowed, so its apply is the whole step: {report}"
    );
    assert!(
        stages[1]["warnings"]
            .to_string()
            .contains("not recorded as applied"),
        "{report}"
    );
    let warnings = report["warnings"].to_string();
    assert!(warnings.contains("web_b"), "{report}");
    assert!(warnings.contains("left out"), "{report}");
}

/// An application whose resource waits on a resource of the network, named
/// across documents (decision 0068).
const ACROSS: &str = r#"---
apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: app
spec:
  target: fake
  resources:
    - id: unit
      type: file
      params:
        content: app
      dependsOn:
        - document: network
          resource: vm
"#;

#[test]
fn a_dependency_in_another_document_is_kept_narrowed_to_it() {
    // `unit` waits on `network`'s `vm`. Narrowed to `unit`, the network
    // document stays, narrowed to `vm`: an ancestor in another document runs
    // as one in the same document would, and `disk` is left alone.
    let dir = scratch("across", &format!("{INFRA}{ACROSS}"));
    let out = meridian_with(&dir, ON, &["plan", "site.yaml", "--resource", "unit"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("+ create files/unit"), "{said}");
    assert!(said.contains("+ create files/vm"), "{said}");
    assert!(!said.contains("files/disk"), "{said}");
    assert!(!said.contains("left out"), "{said}");
}

#[test]
fn exact_leaves_a_dependency_in_another_document_out() {
    let dir = scratch("across-exact", &format!("{INFRA}{ACROSS}"));
    let out = meridian_with(
        &dir,
        ON,
        &["plan", "site.yaml", "--resource", "unit", "--exact"],
    );
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("+ create files/unit"), "{said}");
    assert!(!said.contains("files/vm"), "{said}");
    assert!(said.contains("is left out"), "{said}");
}

/// A certificate that notifies a page in another document, which also holds a
/// resource nothing names.
const NOTIFY_ACROSS: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: fake
  targetHost: {from: inline, host: web1}
  resources:
    - id: page
      type: file
      params:
        content: hello
    - id: banner
      type: file
      params:
        content: banner
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: secrets
spec:
  target: fake
  targetHost: {from: inline, host: vault1}
  resources:
    - id: cert
      type: file
      params:
        content: v1
      notifies:
        - document: web
          resource: page
          action: touch
"#;

#[test]
fn a_notify_into_another_document_keeps_it_narrowed_to_the_notified_resource() {
    // Narrowed to `cert`, `web` would otherwise be left out and the notify
    // left pending. It stays, narrowed to `page`, so the notify runs.
    let dir = scratch("notify-across", NOTIFY_ACROSS);
    let out = meridian_with(
        &dir,
        &[("FAKE_NARROW", "on"), ("FAKE_CHANGES", "ids")],
        &["plan", "site.yaml", "--resource", "cert", "--exact"],
    );
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("+ create cert"), "{said}");
    assert!(said.contains("+ create page"), "{said}");
    assert!(!said.contains("banner"), "{said}");
    assert!(
        said.contains("would touch page (secrets/cert changes)"),
        "{said}"
    );
    assert!(!said.contains("left out"), "{said}");
}
