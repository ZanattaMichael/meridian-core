//! `meridian diagnose --against`: what the failed steps differ in from the
//! last run in which they succeeded — the artifact, the values handed to the
//! tool, the machine, the plugin and the tool's own version.
//!
//! The runs are real apply runs against the fake target, and the comparison is
//! read from the record and from `history/`, with no plugin and no lock.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

/// One document, whose single file is `content`.
fn document(content: &str) -> String {
    format!(
        r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: network
spec:
  target: fake
  resources:
    - id: page
      type: file
      params:
        content: {content}
"#
    )
}

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("against-{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), document("hello")).unwrap();
    dir
}

fn meridian_with(dir: &Path, env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir)
        .env("MERIDIAN_PLUGIN_DIR", meridian_target_fake::plugin_dir())
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_OUTPUT")
        .env_remove("MERIDIAN_NO_LOGS")
        .env_remove("FAKE_TOOL_VERSION");
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("meridian runs")
}

fn meridian(dir: &Path, args: &[&str]) -> Output {
    meridian_with(dir, &[], args)
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Every run's id, oldest first.
fn run_ids(dir: &Path) -> Vec<String> {
    let mut ids: Vec<String> = fs::read_dir(dir.join(".meridian/runs"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort();
    ids
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// The one object on stdout, checked against `schemas/output/diagnose`.
fn checked(output: &Output) -> Value {
    let text = stdout(output);
    let value: Value = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}):\n{text}"));
    let path = repo_root().join("schemas/output/diagnose.schema.json");
    let schema: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let validator = jsonschema::draft7::new(&schema).unwrap();
    let problems: Vec<String> = validator
        .iter_errors(&value)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(problems.is_empty(), "{problems:#?}\n{text}");
    value
}

/// The state file the fake target reads, which a run that must fail without
/// the document changing is broken through: a tool that fails for a reason
/// outside the document leaves the artifact exactly as it was.
fn state_file(dir: &Path) -> PathBuf {
    dir.join(".meridian/infrastructure/network/fake/state.json")
}

#[test]
fn a_changed_document_is_reported_with_the_files_that_differ() {
    let dir = scratch("document");
    let good = meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(good.status.code(), Some(0), "{}", stderr(&good));
    let ids = run_ids(&dir);
    assert_eq!(ids.len(), 1);
    let good_id = ids[0].clone();

    // A second file, whose content makes the fake fail: the document changed,
    // and the run that carries the change is the one to diagnose.
    fs::write(
        dir.join("site.yaml"),
        document("hello").replace(
            "        content: hello\n",
            "        content: hello\n    - id: banner\n      type: file\n      params:\n        content: FAIL\n",
        ),
    )
    .unwrap();
    let failed = meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(failed.status.code(), Some(1), "{}", stderr(&failed));

    let out = meridian(&dir, &["diagnose", "--against", "last-good"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains(&format!(
            "against {good_id}, the last run in which these steps succeeded:"
        )),
        "{text}"
    );
    assert!(text.contains("  network  fake"), "{text}");
    assert!(text.contains("      files/banner: added"), "{text}");
    assert!(
        !text.contains("the cause is outside the document"),
        "{text}"
    );

    // Without the flag the object is exactly what it was.
    let plain = checked(&meridian(&dir, &["diagnose", "--output", "json"]));
    assert!(
        plain.get("comparison").is_none(),
        "no comparison is reported without --against: {plain}"
    );

    let json = checked(&meridian(
        &dir,
        &["diagnose", "--against", "last-good", "--output", "json"],
    ));
    let comparison = &json["comparison"];
    assert_eq!(comparison["against"], good_id.as_str());
    assert_eq!(comparison["outsideTheDocument"], false);
    assert_eq!(comparison["tools"], serde_json::json!([]));
    let step = &comparison["steps"][0];
    assert_eq!(step["name"], "network");
    assert_eq!(step["kind"], "Infrastructure");
    assert_eq!(step["target"], "fake");
    assert!(step["artifact"]["lastGood"].as_str().is_some());
    assert_ne!(step["artifact"]["lastGood"], step["artifact"]["failed"]);
    assert_eq!(step["inputs"]["lastGood"], Value::Null);
    assert_eq!(
        step["files"],
        serde_json::json!([{"path": "files/banner", "change": "added"}])
    );
    assert_eq!(step["snapshotMissing"], false);
}

#[test]
fn a_tool_version_change_is_named_before_the_diff() {
    let dir = scratch("version");
    let good = meridian_with(
        &dir,
        &[("FAKE_TOOL_VERSION", "1.0.0")],
        &["apply", "site.yaml"],
    );
    assert_eq!(good.status.code(), Some(0), "{}", stderr(&good));
    let good_id = run_ids(&dir)[0].clone();

    // The document does not change; the state the tool reads is broken, so
    // this run fails for a reason outside the document.
    fs::write(state_file(&dir), "not json").unwrap();
    let failed = meridian_with(
        &dir,
        &[("FAKE_TOOL_VERSION", "2.0.0")],
        &["apply", "site.yaml"],
    );
    assert_eq!(failed.status.code(), Some(1), "{}", stderr(&failed));

    let out = meridian(&dir, &["diagnose", "--against", "last-good"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let tool_line =
        "  fake tool version 1.0.0 -> 2.0.0 (a different tool can explain this on its own)";
    assert!(text.contains(tool_line), "{text}");
    // The version is said before any step's artifact.
    let at_tool = text.find(tool_line).unwrap();
    let at_step = text.find("  network  fake").unwrap();
    assert!(at_tool < at_step, "{text}");
    assert!(text.contains(&format!("against {good_id}")), "{text}");

    let json = checked(&meridian(
        &dir,
        &["diagnose", "--against", "last-good", "--output", "json"],
    ));
    let tool = &json["comparison"]["tools"][0];
    assert_eq!(tool["target"], "fake");
    assert_eq!(tool["tool"]["lastGood"], "1.0.0");
    assert_eq!(tool["tool"]["failed"], "2.0.0");
    assert_eq!(json["comparison"]["outsideTheDocument"], false);
    // The artifact did not change, so no file is named.
    assert_eq!(
        json["comparison"]["steps"][0]["files"],
        serde_json::json!([])
    );
}

#[test]
fn the_same_artifact_and_versions_say_the_cause_is_outside_the_document() {
    let dir = scratch("outside");
    let good = meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(good.status.code(), Some(0), "{}", stderr(&good));
    fs::write(state_file(&dir), "not json").unwrap();
    let failed = meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(failed.status.code(), Some(1), "{}", stderr(&failed));

    let out = meridian(&dir, &["diagnose", "--against", "last-good"]);
    let text = stdout(&out);
    assert!(
        text.contains(
            "  the same artifact, values and versions: the cause is outside the document"
        ),
        "{text}"
    );
    assert!(!text.contains("    artifact sha256:"), "{text}");

    let json = checked(&meridian(
        &dir,
        &["diagnose", "--against", "last-good", "--output", "json"],
    ));
    assert_eq!(json["comparison"]["outsideTheDocument"], true);
    assert_eq!(
        json["comparison"]["steps"][0]["artifact"]["lastGood"],
        json["comparison"]["steps"][0]["artifact"]["failed"]
    );
}

#[test]
fn a_pruned_snapshot_is_compared_by_hash_and_says_so() {
    let dir = scratch("pruned");
    let good = meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(good.status.code(), Some(0), "{}", stderr(&good));
    // The snapshots of the earlier run are removed, as a pruned history would.
    let history = dir.join(".meridian/history");
    let before = walk(&history);
    assert!(!before.is_empty(), "the run kept a snapshot");
    for path in before {
        fs::remove_file(path).unwrap();
    }

    fs::write(
        dir.join("site.yaml"),
        document("hello").replace(
            "        content: hello\n",
            "        content: hello\n    - id: banner\n      type: file\n      params:\n        content: FAIL\n",
        ),
    )
    .unwrap();
    assert_eq!(
        meridian(&dir, &["apply", "site.yaml"]).status.code(),
        Some(1)
    );

    let out = meridian(&dir, &["diagnose", "--against", "last-good"]);
    let text = stdout(&out);
    assert!(
        text.contains("      the snapshot is gone, so only the hashes are compared"),
        "{text}"
    );
    let json = checked(&meridian(
        &dir,
        &["diagnose", "--against", "last-good", "--output", "json"],
    ));
    let step = &json["comparison"]["steps"][0];
    assert_eq!(step["snapshotMissing"], true);
    assert_eq!(step["files"], serde_json::json!([]));
    assert_ne!(step["artifact"]["lastGood"], step["artifact"]["failed"]);
}

#[test]
fn a_named_run_of_another_document_is_refused() {
    let dir = scratch("other");
    // A run of another document, which succeeded.
    fs::write(
        dir.join("other.yaml"),
        document("elsewhere").replace("name: network", "name: other"),
    )
    .unwrap();
    let other = meridian(&dir, &["apply", "other.yaml"]);
    assert_eq!(other.status.code(), Some(0), "{}", stderr(&other));
    let other_id = run_ids(&dir)[0].clone();

    fs::write(
        dir.join("site.yaml"),
        document("hello").replace(
            "        content: hello\n",
            "        content: hello\n    - id: banner\n      type: file\n      params:\n        content: FAIL\n",
        ),
    )
    .unwrap();
    assert_eq!(
        meridian(&dir, &["apply", "site.yaml"]).status.code(),
        Some(1)
    );

    let out = meridian(&dir, &["diagnose", "--against", &other_id]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains(&format!(
            "run {other_id} is a run of other documents (other; this run: network)"
        )),
        "{}",
        stderr(&out)
    );
}

#[test]
fn the_same_document_by_another_path_is_compared() {
    // Runs are matched by `metadata.name`, so `site.yaml` and `./site.yaml`
    // (or another checkout's absolute path) are the same document.
    let dir = scratch("path-spelling");
    fs::write(dir.join("site.yaml"), document("hello")).unwrap();
    let good = meridian(&dir, &["apply", "site.yaml"]);
    assert_eq!(good.status.code(), Some(0), "{}", stderr(&good));
    let good_id = run_ids(&dir)[0].clone();
    fs::write(
        dir.join("site.yaml"),
        document("hello").replace(
            "        content: hello\n",
            "        content: hello\n    - id: banner\n      type: file\n      params:\n        content: FAIL\n",
        ),
    )
    .unwrap();
    assert_eq!(
        meridian(&dir, &["apply", "./site.yaml"]).status.code(),
        Some(1)
    );
    let out = meridian(&dir, &["diagnose", "--against", "last-good"]);
    assert!(
        stdout(&out).contains(&format!("against {good_id}")),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
}

#[test]
fn with_no_successful_run_there_is_nothing_to_compare() {
    let dir = scratch("none");
    fs::write(dir.join("site.yaml"), document("FAIL")).unwrap();
    assert_eq!(
        meridian(&dir, &["apply", "site.yaml"]).status.code(),
        Some(1)
    );
    let out = meridian(&dir, &["diagnose", "--against", "last-good"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("no earlier run of these documents in which network succeeded"),
        "{}",
        stderr(&out)
    );
}

/// Every file under `dir`, recursively.
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
