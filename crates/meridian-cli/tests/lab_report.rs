//! `meridian lab report`, run as a process over a canned run directory: the
//! matrix, the phase table, why each cell that did not pass did not pass,
//! what the sweep found, and the JSON object the report prints for tools.
//!
//! The run directory is canned rather than produced here, because a cell that
//! fails and passes when rerun is a flake, and the fake target cannot be made
//! to flake on purpose: the report is about what a run recorded, so the
//! fixture is the run.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value as Json;

/// The canned run, as `meridian lab run` would have written it.
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lab-report")
}

fn meridian(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env_remove("MERIDIAN_STATE_DIR")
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

fn json(output: &Output) -> Json {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(output)))
}

fn valid(output: &Output, schema: &str) -> Json {
    let value = json(output);
    let path = meridian_plugin_testkit::repo_root()
        .join("schemas/output")
        .join(schema);
    let schema: Json = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let errors: Vec<String> = jsonschema::draft7::new(&schema)
        .unwrap()
        .iter_errors(&value)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}\n{value:#}");
    value
}

/// A run directory of its own, with the `results.json` and `swept.json`
/// given.
fn run_dir(test: &str, results: &str, swept: Option<&str>) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("lab-report")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("results.json"), results).unwrap();
    if let Some(swept) = swept {
        fs::write(dir.join("swept.json"), swept).unwrap();
    }
    dir
}

/// One cell, so a test can say one thing about it.
fn one_cell(cell: &str) -> String {
    format!(
        r#"{{
  "lab": "nightly",
  "run": "l0000beef",
  "cells": [{cell}],
  "swept": []
}}"#
    )
}

const FAILED_THEN_PASSED: &str = r#"{
      "cell": 1,
      "name": "site: network [size=small]",
      "environment": "site: network",
      "values": { "size": "small" },
      "runId": "l0000beef-1",
      "status": "failed",
      "millis": 800,
      "failures": ["verify: the address is 10.0.0.6, not 10.0.0.5"],
      "phases": [
        { "name": "provision", "status": "passed", "millis": 600, "failures": [] },
        { "name": "verify", "status": "failed", "millis": 50, "failures": ["the address is 10.0.0.6, not 10.0.0.5"] },
        { "name": "destroy", "status": "passed", "millis": 150, "failures": [] }
      ],
      "rerun": { "status": "passed", "millis": 800, "failures": [] }
    }"#;

const PASSED_CELL: &str = r#"{
      "cell": 1,
      "name": "site: network [size=small]",
      "environment": "site: network",
      "values": { "size": "small" },
      "runId": "l0000beef-1",
      "status": "passed",
      "millis": 800,
      "failures": [],
      "phases": [
        { "name": "provision", "status": "passed", "millis": 600, "failures": [] },
        { "name": "verify", "status": "passed", "millis": 50, "failures": [] },
        { "name": "destroy", "status": "passed", "millis": 150, "failures": [] }
      ],
      "rerun": null
    }"#;

#[test]
fn the_report_of_a_canned_run_is_the_golden_page() {
    let out = meridian(&fixture(), &["lab", "report", "."]);
    // A run with a failed cell and a leak of it is not a pass.
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let expected = fs::read_to_string(fixture().join("report.md")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn the_json_carries_the_matrix_the_flake_and_the_leak() {
    let out = meridian(&fixture(), &["lab", "report", ".", "--output", "json"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let report = valid(&out, "lab-report.schema.json");
    assert_eq!(report["command"], "lab report");
    assert_eq!(report["ok"], false);
    assert_eq!(report["lab"], "nightly");
    assert_eq!(report["run"], "l0000abcd");
    assert_eq!(report["summary"]["cells"], 4);
    assert_eq!(report["summary"]["passed"], 2);
    assert_eq!(report["summary"]["failed"], 1);
    assert_eq!(report["summary"]["flaky"], 1);
    assert_eq!(report["summary"]["leaks"], 1);
    let cells = report["cells"].as_array().unwrap();
    assert_eq!(cells[0]["outcome"], "passed");
    assert_eq!(cells[0]["rerun"], Json::Null);
    assert_eq!(cells[1]["status"], "failed");
    assert_eq!(cells[1]["rerun"]["status"], "failed");
    assert_eq!(cells[2]["status"], "failed");
    assert_eq!(cells[2]["outcome"], "flaky");
    assert_eq!(cells[2]["rerun"]["status"], "passed");
    // The cell that was swept is named, so a leak has an owner.
    assert_eq!(report["swept"][0]["outcome"], "destroyed");
    assert_eq!(report["swept"][0]["runId"], "l0000abcd-2");
}

#[test]
fn a_cell_that_passed_when_rerun_is_flaky_and_not_a_failure() {
    let dir = run_dir("flaky", &one_cell(FAILED_THEN_PASSED), None);
    let out = meridian(&dir, &["lab", "report", ".", "--output", "json"]);
    assert!(out.status.success(), "{}", text(&out));
    let report = valid(&out, "lab-report.schema.json");
    assert_eq!(report["ok"], true);
    assert_eq!(report["summary"]["failed"], 0);
    assert_eq!(report["summary"]["flaky"], 1);
    assert_eq!(report["cells"][0]["outcome"], "flaky");

    // Markdown says so too, in the matrix and in the why.
    let page = meridian(&dir, &["lab", "report", "."]);
    assert!(page.status.success(), "{}", text(&page));
    let said = String::from_utf8_lossy(&page.stdout).into_owned();
    assert!(said.contains("| site: network | flaky |"), "{said}");
    assert!(said.contains("rerun: pass"), "{said}");
}

#[test]
fn a_resource_the_sweep_removed_fails_the_report_and_names_the_cell() {
    let swept = r#"{
  "environments": [
    {
      "dir": ".meridian/lab/nightly/l0000beef/1-network",
      "name": "site: network [size=small]",
      "runId": "l0000beef-1",
      "outcome": "destroyed",
      "error": null
    }
  ]
}"#;
    let dir = run_dir("leak", &one_cell(PASSED_CELL), Some(swept));
    let out = meridian(&dir, &["lab", "report", ".", "--output", "json"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let report = valid(&out, "lab-report.schema.json");
    assert_eq!(report["summary"]["leaks"], 1);
    assert_eq!(report["ok"], false);
    let page = meridian(&dir, &["lab", "report", "."]);
    let said = String::from_utf8_lossy(&page.stdout).into_owned();
    assert!(
        said.contains(
            "- **swept**: site: network [size=small] — .meridian/lab/nightly/l0000beef/1-network"
        ),
        "{said}"
    );
}

/// An environment the sweep could not destroy is still up: a leak, as much
/// as one it removed.
#[test]
fn an_environment_the_sweep_could_not_destroy_is_a_leak() {
    let swept = r#"{
  "environments": [
    {
      "dir": ".meridian/lab/nightly/l0000beef/1-network",
      "name": "site: network [size=small]",
      "runId": "l0000beef-1",
      "outcome": "failed",
      "error": "destroy: the bucket is not empty"
    }
  ]
}"#;
    let dir = run_dir("leak_failed", &one_cell(PASSED_CELL), Some(swept));
    let out = meridian(&dir, &["lab", "report", ".", "--output", "json"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let report = valid(&out, "lab-report.schema.json");
    assert_eq!(report["summary"]["leaks"], 1);
    assert_eq!(report["ok"], false);
    let page = meridian(&dir, &["lab", "report", "."]);
    let said = String::from_utf8_lossy(&page.stdout).into_owned();
    assert!(
        said.contains("1 cell, 1 passed, 1 leaked; not a pass."),
        "{said}"
    );
    assert!(
        said.contains("  - destroy: the bucket is not empty\n"),
        "{said}"
    );
}

/// A `|` in a value or a name stays inside its table cell, and a failure
/// over two lines stays inside its list item.
#[test]
fn table_cells_and_list_items_hold_what_would_break_them() {
    let cell = FAILED_THEN_PASSED
        .replace("\"size\": \"small\"", "\"size\": \"a|b\"")
        .replace("site: network [size=small]", "site: network [size=a|b]")
        .replace(
            "\"failures\": [\"verify: the address is 10.0.0.6, not 10.0.0.5\"]",
            "\"failures\": [\"verify: first line\\nsecond line\"]",
        );
    let dir = run_dir("escape", &one_cell(&cell), None);
    let page = meridian(&dir, &["lab", "report", "."]);
    let said = String::from_utf8_lossy(&page.stdout).into_owned();
    assert!(said.contains("| environment | size=a\\|b |\n"), "{said}");
    assert!(said.contains("| site: network [size=a\\|b] |"), "{said}");
    assert!(
        said.contains("  - verify: first line\n    second line\n"),
        "{said}"
    );
}

#[test]
fn a_run_that_was_never_kept_says_how_to_make_one() {
    let dir = run_dir("empty", &one_cell(FAILED_THEN_PASSED), None);
    let out = meridian(&dir, &["lab", "report", "gone"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("`meridian lab run` writes them"),
        "{}",
        text(&out)
    );

    let out = meridian(&dir, &["lab", "report", "--lab", "nightly"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("no run is recorded there: name one with --run"),
        "{}",
        text(&out)
    );
}
