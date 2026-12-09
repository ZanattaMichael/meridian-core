//! A notify across documents (issue 262): a change in one document's stage
//! triggers an action the next document's target runs after its stage
//! applies. The fake target runs `touch` on a `file` itself.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

/// The notified document is written first; the notify puts it after.
const SITE: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
  labels: {tier: web}
spec:
  target: fake
  targetHost:
    from: inline
    host: web1
  resources:
    - id: page
      type: file
      params:
        content: hello
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: secrets
  labels: {tier: secrets}
spec:
  target: fake
  targetHost:
    from: inline
    host: vault1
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

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("notify-across-{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), SITE).unwrap();
    dir
}

fn meridian(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("MERIDIAN_PLUGIN_DIR", meridian_target_fake::plugin_dir())
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_OUTPUT")
        .env_remove("FAKE_ACTS")
        .env("FAKE_CHANGES", "ids")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("meridian runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn both(output: &Output) -> String {
    format!(
        "{}{}",
        stdout(output),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn acts(dir: &Path) -> String {
    fs::read_to_string(dir.join(".meridian/resourceset/web/fake/acts.log")).unwrap_or_default()
}

fn edit(dir: &Path, from: &str, to: &str) {
    let path = dir.join("site.yaml");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replace(from, to)).unwrap();
}

fn state(dir: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(dir.join(".meridian/state.json")).unwrap()).unwrap()
}

#[test]
fn the_notifier_runs_first_and_the_plan_lists_the_action_on_the_other_stage() {
    let dir = scratch("plan");
    let plan = meridian(&dir, &["plan", "site.yaml", "--output", "json"]);
    assert_eq!(plan.status.code(), Some(0), "{}", both(&plan));
    let value: Value = serde_json::from_str(&stdout(&plan)).unwrap();
    assert_eq!(value["stages"][0]["name"], "secrets");
    assert_eq!(value["stages"][1]["name"], "web");
    assert_eq!(
        value["stages"][1]["actions"],
        serde_json::json!([{
            "notifier": "secrets/cert",
            "resource": "page",
            "action": "touch",
            "status": "would",
            "command": null,
        }])
    );
    let text = stdout(&meridian(&dir, &["plan", "site.yaml"]));
    assert!(
        text.contains("  would touch page (secrets/cert changes)\n"),
        "{text}"
    );
}

#[test]
fn an_apply_runs_the_action_after_the_notified_stage_and_only_on_a_change() {
    let dir = scratch("apply");
    let out = meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(out.status.code(), Some(0), "{}", both(&out));
    assert!(
        stdout(&out).contains("  ran touch page: fake-tool touch files/page\n"),
        "{}",
        both(&out)
    );
    assert_eq!(acts(&dir), "touch page\n");
    assert!(state(&dir)["resourceset/web"].get("pending").is_none());

    // Nothing changed: nothing runs.
    meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(acts(&dir), "touch page\n");

    // A change to the notified document alone triggers nothing.
    edit(&dir, "content: hello", "content: bye");
    meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(acts(&dir), "touch page\n");

    // A change to the notifier does.
    edit(&dir, "content: v1", "content: v2");
    meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(acts(&dir), "touch page\ntouch page\n");
}

#[test]
fn a_notified_document_left_out_of_the_run_keeps_the_action_pending() {
    let dir = scratch("selected");
    assert_eq!(
        meridian(&dir, &["apply", "site.yaml"]).status.code(),
        Some(0)
    );
    edit(&dir, "content: v1", "content: v2");
    let out = meridian(&dir, &["apply", "site.yaml", "-l", "tier=secrets"]);
    assert_eq!(out.status.code(), Some(0), "{}", both(&out));
    assert!(
        both(&out).contains("which is not in this run; it stays pending"),
        "{}",
        both(&out)
    );
    assert_eq!(
        state(&dir)["resourceset/web"]["pending"][0]["notifier"],
        "secrets/cert"
    );
    assert_eq!(acts(&dir), "touch page\n");

    // The next apply of web runs it, though nothing in web changed.
    let out = meridian(&dir, &["apply", "site.yaml", "-l", "tier=web"]);
    assert_eq!(out.status.code(), Some(0), "{}", both(&out));
    assert_eq!(acts(&dir), "touch page\ntouch page\n");
    assert!(state(&dir)["resourceset/web"].get("pending").is_none());
}

#[test]
fn an_action_the_notified_target_cannot_run_is_refused_at_compile() {
    let dir = scratch("refused");
    edit(&dir, "action: touch", "action: reboot");
    let out = meridian(&dir, &["compile", "site.yaml"]);
    assert_ne!(out.status.code(), Some(0));
    assert!(
        both(&out)
            .contains("secrets/cert notifies page (file) with \"reboot\" from another document"),
        "{}",
        both(&out)
    );
}

#[test]
fn an_unknown_document_is_refused_by_validate() {
    let dir = scratch("unknown");
    edit(&dir, "document: web", "document: nowhere");
    let out = meridian(&dir, &["validate", "site.yaml"]);
    assert_ne!(out.status.code(), Some(0));
    assert!(
        both(&out).contains(r#"no document named "nowhere" is loaded"#),
        "{}",
        both(&out)
    );
}
