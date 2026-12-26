//! `meridian destroy` against a real `ansible-playbook`: the inverse Meridian
//! stored beside the source, adjusted by hand, is what runs — Meridian does
//! not recompute one and overwrite the edit (decision 0062).
//!
//! An ansible document is one of the six configuration management targets, so
//! it is the only kind of document that carries a stored teardown; the fake
//! target is not one of the six, so it cannot exercise this path. The tests
//! run against this machine over ansible's `local` connection, so they need
//! no root and no SSH. They run when `MERIDIAN_TEST_REAL_ANSIBLE=1`, as the
//! `ansible` workflow sets after installing `ansible-core`:
//!
//! ```sh
//! MERIDIAN_TEST_REAL_ANSIBLE=1 cargo test -p meridian-cli --test destroy_real -- --ignored
//! ```
//!
//! Without the variable they pass without doing anything; with it, an
//! `ansible-playbook` that does not run is a failure.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use meridian_plugin_testkit::{plugin_binary, real_tool_asked, scratch};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// The source document: one file, made present on this machine. `{path}` is
/// replaced with a scratch path.
const SITE: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: localhost
  resources:
    - id: landed
      type: file
      params:
        path: {path}
        content: "applied"
"#;

/// Whether these tests were asked for, and an ansible-playbook is there.
fn asked() -> bool {
    if real_tool_asked("ANSIBLE").is_none() {
        return false;
    }
    let runs = Command::new("ansible-playbook")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    assert!(
        runs,
        "MERIDIAN_TEST_REAL_ANSIBLE=1, and ansible-playbook does not run"
    );
    true
}

fn plugin_dir() -> String {
    plugin_binary("meridian-target-ansible")
        .parent()
        .expect("the plugin binary is in a directory")
        .to_string_lossy()
        .into_owned()
}

fn meridian(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("MERIDIAN_PLUGIN_DIR", plugin_dir())
        // The document's host is this machine, reached without SSH.
        .env("MERIDIAN_ANSIBLE_ARGS", "--connection local")
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_BACKEND")
        .stdin(Stdio::null())
        .args(args)
        .current_dir(dir)
        .output()
        .expect("meridian runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn ok(output: &Output) -> String {
    assert!(
        output.status.success(),
        "exit {:?}\n{}",
        output.status.code(),
        text(output)
    );
    text(output)
}

/// A teardown document a user wrote and adjusted by hand: it removes a file of
/// its own choosing, not the one the source made.
fn hand_edited(path: &str) -> String {
    format!(
        "apiVersion: meridian/v1\n\
         kind: ResourceSet\n\
         metadata:\n\
         \x20 name: web_teardown\n\
         \x20 labels:\n\
         \x20   meridian.io/teardown: web\n\
         spec:\n\
         \x20 target: ansible\n\
         \x20 targetHost:\n\
         \x20   from: inline\n\
         \x20   host: localhost\n\
         \x20 resources:\n\
         \x20   - id: decoy\n\
         \x20     type: file\n\
         \x20     state: absent\n\
         \x20     params:\n\
         \x20       path: {path}\n"
    )
}

#[ignore = "needs a real ansible-playbook; see docs/contributing/real-tool-tests.md"]
#[test]
fn destroy_runs_the_stored_hand_edited_teardown_not_a_fresh_inverse() {
    if !asked() {
        return;
    }
    let dir = scratch(TMP, "destroy-real-teardown");
    let landed = dir.join("landed.conf");
    let decoy = dir.join("decoy.conf");
    fs::write(
        dir.join("site.yaml"),
        SITE.replace("{path}", &landed.display().to_string()),
    )
    .unwrap();

    // An apply makes the file and stores the inverse beside the source.
    ok(&meridian(&dir, &["apply", "site.yaml"]));
    assert!(landed.is_file(), "the apply made the file");
    let teardown = dir.join("site.teardown.yaml");
    let generated = fs::read_to_string(&teardown).expect("the inverse is stored beside the source");
    assert!(generated.contains("state: absent"), "{generated}");
    assert!(
        generated.contains(&landed.display().to_string()),
        "the inverse names the file that was made:\n{generated}"
    );

    // The user adjusts it to remove a decoy of their own instead, keeping the
    // hash line, so the edit runs without --yes for as long as the source is
    // unchanged (the --yes below confirms the destroy itself).
    fs::write(&decoy, "hand-made").unwrap();
    let hash_line = generated.lines().next().expect("the hash line");
    fs::write(
        &teardown,
        format!("{hash_line}\n{}", hand_edited(&decoy.display().to_string())),
    )
    .unwrap();

    ok(&meridian(&dir, &["destroy", "--yes", "site.yaml"]));

    // The stored, hand-edited document is what ran: the decoy is gone, and the
    // file the source made is untouched — a fresh inverse would have removed it.
    assert!(
        !decoy.exists(),
        "the hand-edited teardown removed the decoy"
    );
    assert!(
        landed.is_file(),
        "the file the source made was not removed, so the stored teardown ran, not a recomputed inverse"
    );
}

/// Two files: `plain` always, and `guarded` only when `data.debug` is true.
/// `{plain}` and `{guarded}` are replaced with scratch paths.
const GUARDED: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: localhost
  resources:
    - id: plain
      type: file
      params:
        path: {plain}
        content: "applied"
    - id: guarded
      type: file
      when: data.debug == true
      params:
        path: {guarded}
        content: "applied"
"#;

/// The stored teardown is the inverse of what the apply compiled (decision
/// 0074): a resource whose `when` was false at apply is not removed by the
/// destroy, even when the destroy is given data that makes it true, and with
/// data that made it true at apply it is.
#[ignore = "needs a real ansible-playbook; see docs/contributing/real-tool-tests.md"]
#[test]
fn destroy_removes_only_what_the_apply_compiled() {
    if !asked() {
        return;
    }
    for (debug, removed) in [(false, false), (true, true)] {
        let dir = scratch(TMP, &format!("destroy-real-when-{debug}"));
        let plain = dir.join("plain.conf");
        let guarded = dir.join("guarded.conf");
        fs::write(
            dir.join("site.yaml"),
            GUARDED
                .replace("{plain}", &plain.display().to_string())
                .replace("{guarded}", &guarded.display().to_string()),
        )
        .unwrap();
        fs::write(dir.join("apply.yaml"), format!("debug: {debug}\n")).unwrap();
        fs::write(dir.join("destroy.yaml"), format!("debug: {}\n", !debug)).unwrap();
        // A file of the user's own at the guarded path, which the apply with
        // `debug: false` neither made nor touched.
        fs::write(&guarded, "the user's own").unwrap();

        ok(&meridian(
            &dir,
            &["apply", "--data", "apply.yaml", "site.yaml"],
        ));
        assert!(plain.is_file(), "the apply made the plain file");
        // Destroy-time data that differs from the apply's decides nothing.
        ok(&meridian(
            &dir,
            &["destroy", "--yes", "--data", "destroy.yaml", "site.yaml"],
        ));
        assert!(!plain.exists(), "debug={debug}: the plain file is removed");
        assert_eq!(
            !guarded.exists(),
            removed,
            "debug={debug}: the guarded file is removed only when the apply made it"
        );
    }
}
