//! `meridian validate --portable`: a document that would compile for some
//! targets only is refused, and one that moves between tools is not.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HOST: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: web01
  resources:
    - id: conf
      type: file
      params:
        path: /etc/app.conf
        content: "x\n"
"#;

/// The same document with a condition only a tool can check, on its 15th line.
fn with_runtime_when() -> String {
    format!(
        "{HOST}    - id: svc\n      type: service\n      params:\n        name: app\n      \
         runtimeWhen: ansible_os_family == 'Debian'\n"
    )
}

fn scratch(test: &str, text: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), text).unwrap();
    dir
}

fn meridian(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir)
        .env("MERIDIAN_PLUGIN_DIR", meridian_target_fake::plugin_dir())
        .env_remove("MERIDIAN_STATE_DIR")
        .output()
        .expect("meridian runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// What the refusal says, which is the same in the text and the JSON output.
fn refusal() -> String {
    r#"resource "svc" [non-portable-runtime-condition]: runtimeWhen ansible_os_family == 'Debian' is checked by the tool on the node, not by Meridian, so this document compiles for ansible, chef, dsc and salt only; a compile-time when is decided here and compiles for any target"#
        .to_owned()
}

#[test]
fn validate_alone_still_accepts_a_runtime_when() {
    let dir = scratch("portable-plain", &with_runtime_when());
    let out = meridian(&dir, &["validate", "site.yaml"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "1 document valid\n");
}

#[test]
fn validate_portable_refuses_a_runtime_when_at_its_resource() {
    let dir = scratch("portable-refused", &with_runtime_when());
    let out = meridian(&dir, &["validate", "--portable", "site.yaml"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out), "");
    assert_eq!(
        stderr(&out),
        format!("error: site.yaml:16:7: {}\n", refusal())
    );
}

#[test]
fn validate_portable_accepts_a_document_with_no_runtime_when() {
    let dir = scratch("portable-clean", HOST);
    let out = meridian(&dir, &["validate", "--portable", "site.yaml"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "1 document valid\n");
    assert_eq!(stderr(&out), "");
}

#[test]
fn a_portable_refusal_is_a_diagnostic_of_the_json_object() {
    let dir = scratch("portable-json", &with_runtime_when());
    let out = meridian(
        &dir,
        &["--output", "json", "validate", "--portable", "site.yaml"],
    );
    assert_eq!(out.status.code(), Some(1));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("one JSON object");
    assert_eq!(json["command"], "validate");
    assert_eq!(json["ok"], false);
    assert_eq!(json["documents"], 0);
    let diagnostic = &json["diagnostics"][0];
    assert_eq!(diagnostic["file"], "site.yaml");
    assert_eq!(diagnostic["line"], 16);
    assert_eq!(diagnostic["column"], 7);
    assert_eq!(diagnostic["path"], "spec.resources[1].runtimeWhen");
    assert_eq!(diagnostic["message"], refusal());
    assert_eq!(json["diagnostics"].as_array().map(Vec::len), Some(1));
}

#[test]
fn every_offending_resource_is_named_not_only_the_first() {
    let dir = scratch(
        "portable-two",
        &format!("{}{}", with_runtime_when(), "    - id: svc2\n      type: service\n      params:\n        name: other\n      runtimeWhen: ansible_os_family == 'RedHat'\n"),
    );
    let out = meridian(&dir, &["validate", "--portable", "site.yaml"]);
    assert_eq!(out.status.code(), Some(1));
    let text = stderr(&out);
    assert!(text.contains(r#"resource "svc""#), "{text}");
    assert!(text.contains(r#"resource "svc2""#), "{text}");
    assert_eq!(text.lines().count(), 2, "{text}");
}

#[test]
fn validate_portable_refuses_a_native_type_and_names_the_shared_one() {
    let dir = scratch(
        "portable-native",
        &format!(
            "{HOST}    - id: pkg\n      type: ansible.builtin.apt\n      params:\n        name: nginx\n"
        ),
    );
    let out = meridian(&dir, &["validate", "--portable", "site.yaml"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        "error: site.yaml:16:7: resource \"pkg\" [native-type]: type \"ansible.builtin.apt\" is \
         ansible's own, so the document compiles for ansible only and no longer moves to \
         another configuration management target; the shared type \"package\" does the same \
         on every target\n"
    );
    // Without --portable the same document is valid.
    assert!(meridian(&dir, &["validate", "site.yaml"]).status.success());
}

#[test]
fn a_native_type_with_no_shared_equivalent_is_refused_without_a_suggestion() {
    let dir = scratch(
        "portable-native-only",
        &format!(
            "{HOST}    - id: line\n      type: ansible.builtin.lineinfile\n      params:\n        path: /etc/hosts\n        line: x\n"
        ),
    );
    let out = meridian(
        &dir,
        &["--output", "json", "validate", "--portable", "site.yaml"],
    );
    assert_eq!(out.status.code(), Some(1));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("one JSON object");
    let diagnostic = &json["diagnostics"][0];
    assert_eq!(diagnostic["path"], "spec.resources[1].type");
    let message = diagnostic["message"].as_str().unwrap();
    assert!(message.contains("[native-type]"), "{message}");
    assert!(!message.contains("shared type"), "{message}");
}
