//! `meridian lab`, run as a process against the fake target: the matrix
//! expands, exclusions and filters leave cells out, cells run side by side
//! and one failing does not stop the others, `list` shows the last run, and
//! `sweep` destroys what a kept or expired run left.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value as Json;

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
    - id: tag
      type: file
      params:
        content: "${{ meridian.run.id }} ${{ meridian.lab.size }} ${{ meridian.lab.zone }}"
  outputs:
    - name: address
      value: "${vm.content}"
"#;

const TEST: &str = r#"apiVersion: meridian/v1
kind: Test
metadata:
  name: site
spec:
  documents: [site.yaml]
  cases:
    - name: network
      run: lifecycle
      assert:
        - stages.network.outputs.address == '10.0.0.5'
"#;

fn lab_file(expiry: &str) -> String {
    format!(
        r#"apiVersion: meridian/v1
kind: Lab
metadata:
  name: nightly
spec:
  environments: [site.test.yaml]
  matrix:
    size: [small, large, FAIL]
    zone: [a, b]
  exclude:
    - {{size: large, zone: b}}
  concurrency: 3
  expiry: {expiry}
"#
    )
}

fn scratch(test: &str, expiry: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("lab")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), SITE).unwrap();
    fs::write(dir.join("site.test.yaml"), TEST).unwrap();
    fs::write(dir.join("nightly.lab.yaml"), lab_file(expiry)).unwrap();
    dir
}

fn meridian(dir: &Path, args: &[&str]) -> Output {
    meridian_with(dir, args, &[])
}

/// The same, with the environment a test needs on top: the fake target's
/// switches are read from the process environment it inherits.
fn meridian_with(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("FAKE_TAGS", "on")
        .env(
            "MERIDIAN_PLUGIN_DIR",
            meridian_target_fake::plugin_dir().display().to_string(),
        )
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_RUN_ID")
        .stdin(Stdio::null())
        .args(args)
        .current_dir(dir);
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

/// Every cell's state directory left under the lab's run. The run's own
/// `results.json` and `swept.json` sit beside them and are not a cell.
fn left(dir: &Path, run: &str) -> Vec<String> {
    let base = dir.join(".meridian/lab/nightly").join(run);
    let mut names: Vec<String> = fs::read_dir(&base)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn every_cell_runs_and_one_failing_does_not_stop_the_others() {
    let dir = scratch("matrix", "1h");
    let out = meridian(
        &dir,
        &[
            "lab",
            "run",
            "nightly.lab.yaml",
            "--output",
            "json",
            "--junit",
            "lab.xml",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    // The first line gives the cells and the lab's concurrency apart.
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(" cells, 3 at a time"), "{stderr}");
    let result = valid(&out, "lab-run.schema.json");
    // A cell that failed again on its rerun is a failure in the JUnit too.
    let xml = fs::read_to_string(dir.join("lab.xml")).unwrap();
    assert!(
        xml.contains("<testsuite name=\"site: network [size=FAIL, zone=a]\""),
        "{xml}"
    );
    assert!(
        xml.contains("<testsuites name=\"meridian test\" tests=\"15\" failures=\""),
        "{xml}"
    );
    assert!(xml.matches("<failure").count() >= 2, "{xml}");
    let run = result["run"].as_str().unwrap().to_owned();
    let cells: Vec<(String, String, String)> = result["cells"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap().to_owned(),
                c["status"].as_str().unwrap().to_owned(),
                c["runId"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let expected = [
        ("site: network [size=small, zone=a]", "passed"),
        ("site: network [size=small, zone=b]", "passed"),
        ("site: network [size=large, zone=a]", "passed"),
        ("site: network [size=FAIL, zone=a]", "failed"),
        ("site: network [size=FAIL, zone=b]", "failed"),
    ];
    assert_eq!(cells.len(), expected.len(), "{cells:?}");
    for (i, ((name, status, id), (want, want_status))) in cells.iter().zip(expected).enumerate() {
        assert_eq!((name.as_str(), status.as_str()), (want, want_status));
        assert_eq!(id, &format!("{run}-{}", i + 1));
    }
    assert_eq!(result["summary"]["failed"], 2);
    // A cell that failed is run once more, so a flake is told apart from a
    // failure.
    assert!(
        text(&out).contains("rerunning 2 cells once"),
        "{}",
        text(&out)
    );
    // The run is kept in its own directory, with each second attempt.
    let results = dir
        .join(".meridian/lab/nightly")
        .join(&run)
        .join("results.json");
    let kept: Json = serde_json::from_str(&fs::read_to_string(&results).unwrap()).unwrap();
    let cells = kept["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 5);
    assert_eq!(cells[0]["rerun"], Json::Null);
    assert_eq!(cells[3]["rerun"]["status"], "failed");
    assert_eq!(kept["summary"]["failed"], 2);
    assert_eq!(kept["summary"]["flaky"], 0);

    // Reading the run back needs no document and no plugin: its name is
    // enough, and the run it reports on is the last one.
    let report = meridian(&dir, &["lab", "report", "--lab", "nightly"]);
    assert_eq!(report.status.code(), Some(1), "{}", text(&report));
    let said = String::from_utf8_lossy(&report.stdout).into_owned();
    assert!(said.contains("# Lab report: nightly, run "), "{said}");
    assert!(
        said.contains("| site: network | pass | pass | pass | fail | fail |"),
        "{said}"
    );
    let report = valid(
        &meridian(
            &dir,
            &["lab", "report", "--lab", "nightly", "--output", "json"],
        ),
        "lab-report.schema.json",
    );
    assert_eq!(report["summary"]["failed"], 2);
    assert_eq!(report["summary"]["cells"], 5);
    // A failed provision is still destroyed: nothing is left.
    assert_eq!(left(&dir, &run), Vec::<String>::new());
}

#[test]
fn a_filter_picks_cells_and_junit_has_a_suite_per_cell() {
    let dir = scratch("filter", "1h");
    let out = meridian(
        &dir,
        &[
            "lab",
            "run",
            "nightly.lab.yaml",
            "--filter",
            "size=small",
            "--junit",
            "lab.xml",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.contains("  ok    site: network [size=small, zone=a] (lifecycle, 1 document)\n"),
        "{said}"
    );
    assert!(said.ends_with("2 cells: 2 passed\n"), "{said}");
    let xml = fs::read_to_string(dir.join("lab.xml")).unwrap();
    assert!(
        xml.contains("<testsuite name=\"site: network [size=small, zone=b]\""),
        "{xml}"
    );
    assert!(xml.contains("name=\"network: destroy\""), "{xml}");

    let refused = meridian(
        &dir,
        &["lab", "run", "nightly.lab.yaml", "--filter", "region=x"],
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        text(&refused).contains("--filter region: the lab has no such axis (it has: size, zone)")
    );
}

#[test]
fn list_shows_each_cell_and_how_it_last_ended() {
    let dir = scratch("list", "1h");
    let before = meridian(&dir, &["lab", "list", "nightly.lab.yaml"]);
    assert!(before.status.success(), "{}", text(&before));
    let said = String::from_utf8_lossy(&before.stdout);
    assert!(said.contains("(nightly, never run)"), "{said}");
    assert!(
        said.contains("  not-run   site: network [size=FAIL, zone=b]\n"),
        "{said}"
    );

    let _ = meridian(
        &dir,
        &["lab", "run", "nightly.lab.yaml", "--filter", "zone=b"],
    );
    let after = meridian(
        &dir,
        &["lab", "list", "nightly.lab.yaml", "--output", "json"],
    );
    let result = valid(&after, "lab-list.schema.json");
    let last: Vec<&str> = result["cells"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["last"].as_str().unwrap())
        .collect();
    assert_eq!(last, ["not-run", "passed", "not-run", "not-run", "failed"]);
}

#[test]
fn sweep_destroys_kept_environments_once_they_are_due() {
    let dir = scratch("sweep", "1h");
    let out = meridian(
        &dir,
        &[
            "lab",
            "run",
            "nightly.lab.yaml",
            "--filter",
            "size=small",
            "--keep",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let run = json(&out)["run"].as_str().unwrap().to_owned();
    assert_eq!(left(&dir, &run), ["1-network", "2-network"]);
    // Each cell named what it made with its own run id and its values.
    let tag = dir
        .join(".meridian/lab/nightly")
        .join(&run)
        .join("2-network/infrastructure/network/fake/current/files/tag");
    assert_eq!(fs::read_to_string(tag).unwrap(), format!("{run}-2 small b"));
    // And the lab's tags are on everything it made that takes tags.
    let tags = dir
        .join(".meridian/lab/nightly")
        .join(&run)
        .join("2-network/infrastructure/network/fake/current/tags/vm");
    let tags: Json = serde_json::from_str(&fs::read_to_string(tags).unwrap()).unwrap();
    assert_eq!(tags["meridian-lab-run"], run.as_str(), "{tags}");
    assert_eq!(tags["meridian-lab-cell"], "2", "{tags}");
    let expires: u64 = tags["meridian-lab-expires"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(expires > now && expires <= now + 3600, "{tags}");

    // Not expired yet.
    let early = meridian(&dir, &["lab", "sweep"]);
    assert!(early.status.success(), "{}", text(&early));
    assert!(text(&early).contains("2 environments: 0 destroyed, 0 failed, 2 not due"));
    assert_eq!(left(&dir, &run).len(), 2);

    let swept = meridian(
        &dir,
        &["lab", "sweep", "--older-than", "0s", "--output", "json"],
    );
    let result = valid(&swept, "lab-sweep.schema.json");
    assert_eq!(result["summary"]["destroyed"], 2, "{result:#}");
    assert_eq!(left(&dir, &run), Vec::<String>::new());

    // What the sweep found of the run is kept in the run's directory, so its
    // report can say the run leaked.
    let recorded: Json = serde_json::from_str(
        &fs::read_to_string(
            dir.join(".meridian/lab/nightly")
                .join(&run)
                .join("swept.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let outcomes: Vec<&str> = recorded["environments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["destroyed", "destroyed"], "{recorded:#}");
    let report = meridian(
        &dir,
        &["lab", "report", "--lab", "nightly", "--output", "json"],
    );
    assert_eq!(report.status.code(), Some(1), "{}", text(&report));
    let report = valid(&report, "lab-report.schema.json");
    assert_eq!(report["summary"]["leaks"], 2, "{report:#}");
    assert_eq!(report["ok"], false);
}

#[test]
fn sweep_destroys_what_an_expired_run_left_without_being_told_an_age() {
    let dir = scratch("expired", "1s");
    let out = meridian(
        &dir,
        &[
            "lab",
            "run",
            "nightly.lab.yaml",
            "--filter",
            "size=large",
            "--keep",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let run = json(&out)["run"].as_str().unwrap().to_owned();
    assert_eq!(left(&dir, &run), ["1-network"]);
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let swept = meridian(&dir, &["lab", "sweep"]);
    assert!(swept.status.success(), "{}", text(&swept));
    assert!(
        text(&swept).contains("1 environment: 1 destroyed, 0 failed, 0 not due"),
        "{}",
        text(&swept)
    );
    assert_eq!(left(&dir, &run), Vec::<String>::new());
}

#[test]
fn a_lab_with_a_mistake_is_refused_before_anything_runs() {
    let dir = scratch("mistakes", "1h");
    for (body, said) in [
        (
            lab_file("1h").replace("zone: b}", "region: b}"),
            "spec.exclude[0].region: no such axis in spec.matrix",
        ),
        (
            lab_file("1h").replace("zone: [a, b]", "run: [a, b]"),
            "spec.matrix.run: an axis is named with letters, digits and _, and is not run, cell, expires",
        ),
        (
            lab_file("1h").replace("name: nightly", "name: Nightly Run"),
            "metadata.name: lowercase letters, digits and -, as it names a directory",
        ),
    ] {
        fs::write(dir.join("bad.lab.yaml"), body).unwrap();
        let out = meridian(&dir, &["lab", "run", "bad.lab.yaml"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(text(&out).contains(said), "{}", text(&out));
        assert!(!dir.join(".meridian/lab").exists());
    }
}

#[test]
fn a_kept_cell_that_failed_is_not_rerun() {
    let dir = scratch("keep_no_rerun", "1h");
    let out = meridian(
        &dir,
        &[
            "lab",
            "run",
            "nightly.lab.yaml",
            "--filter",
            "size=FAIL",
            "--filter",
            "zone=a",
            "--keep",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-run.schema.json");
    // Its environment is still there, so a second attempt could only
    // report that; the run says why it did not make one.
    assert!(
        text(&out).contains(
            "not rerunning site: network [size=FAIL, zone=a]: --keep keeps its environment"
        ),
        "{}",
        text(&out)
    );
    assert!(
        !text(&out).contains("rerunning 1 cell once"),
        "{}",
        text(&out)
    );
    assert_eq!(result["cells"][0]["rerun"], Json::Null);
}

/// The lab with one cell: a rerun of it belongs to one attempt, and not to a
/// neighbour that would share the marker the first apply leaves.
fn one_cell_lab() -> String {
    r#"apiVersion: meridian/v1
kind: Lab
metadata:
  name: nightly
spec:
  environments: [site.test.yaml]
  matrix:
    size: [small]
    zone: [a]
  concurrency: 1
  expiry: 1h
"#
    .to_owned()
}

#[test]
fn a_cell_that_fails_once_and_passes_on_its_rerun_is_flaky_and_the_run_passes() {
    let dir = scratch("flaky", "1h");
    fs::write(dir.join("nightly.lab.yaml"), one_cell_lab()).unwrap();
    // The fake target fails the first apply and writes this marker, so the
    // second attempt of the same document passes.
    let marker = dir.join("first-attempt");
    let out = meridian_with(
        &dir,
        &[
            "lab",
            "run",
            "nightly.lab.yaml",
            "--junit",
            "lab.xml",
            "--output",
            "json",
        ],
        &[("FAKE_FAIL_ONCE", marker.to_str().unwrap())],
    );
    // A flake is not a failure of the run.
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(marker.exists(), "the first apply writes its marker");
    assert!(
        text(&out).contains("rerunning 1 cell once"),
        "{}",
        text(&out)
    );
    let result = valid(&out, "lab-run.schema.json");
    // The cell's own result is the first attempt's, and its rerun is carried
    // beside it; the settled count is the one the run is judged by.
    assert_eq!(result["cells"][0]["status"], "failed");
    assert_eq!(result["cells"][0]["rerun"]["status"], "passed");
    // A flaky cell is counted under `flaky` only, not also under `passed`.
    assert_eq!(result["summary"]["passed"], 0);
    assert_eq!(result["summary"]["failed"], 0);
    assert_eq!(result["summary"]["flaky"], 1);
    // The JUnit agrees with the exit code: the rerun's pass, and no failure.
    let xml = fs::read_to_string(dir.join("lab.xml")).unwrap();
    assert!(!xml.contains("<failure"), "{xml}");
    assert!(xml.contains(r#"failures="0""#), "{xml}");
    // `lab list` reports what the cell settled at, not its first attempt.
    let list = meridian(&dir, &["lab", "list", "nightly.lab.yaml"]);
    assert_eq!(list.status.code(), Some(0), "{}", text(&list));
    assert!(
        text(&list).contains("flaky") && text(&list).contains("site: network [size=small, zone=a]"),
        "{}",
        text(&list)
    );
}

// `meridian lab fault --output json` is one object, declared by a schema.

/// The document a fault breaks: its content comes from a data file the
/// injection rewrites, so a fault that rewrites it makes the apply fail.
const FAULT_SITE: &str = r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: site
spec:
  target: fake
  resources:
    - id: motd
      type: file
      params:
        content: "${{ data.text }}"
"#;

/// The environment one fault case provisions and destroys.
const FAULT_TEST: &str = r#"apiVersion: meridian/v1
kind: Test
metadata:
  name: env
spec:
  documents: [site.yaml]
  data: [site.data.yaml]
  cases:
    - name: fresh
      run: lifecycle
"#;

/// A fault that rewrites the data file and expects the apply to fail because
/// of it. The injection names the data file by absolute path: it runs from the
/// proof's own working directory, not the fixture's.
fn fault_file(dir: &Path) -> String {
    let data = dir.join("site.data.yaml").display().to_string();
    format!(
        "\
apiVersion: meridian/v1
kind: Fault
metadata:
  name: content-turns-fail
spec:
  applies: {{ category: infrastructure }}
  inject:
    command: [sh, -c, \"printf 'text: FAIL\\n' > {data}\"]
  expect:
    run: failed
    cause: resource-failed
    resource: data.json
    diagnose: {{ first: data.json }}
"
    )
}

fn fault_scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("lab-fault")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), FAULT_SITE).unwrap();
    fs::write(dir.join("site.test.yaml"), FAULT_TEST).unwrap();
    fs::write(dir.join("site.data.yaml"), "text: welcome\n").unwrap();
    fs::write(dir.join("content-turns-fail.fault.yaml"), fault_file(&dir)).unwrap();
    dir
}

#[test]
fn a_fault_proof_prints_one_object_matching_its_schema() {
    let dir = fault_scratch("proven");
    let out = meridian(
        &dir,
        &[
            "lab",
            "fault",
            "content-turns-fail.fault.yaml",
            "--environment",
            "site.test.yaml",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let object = valid(&out, "lab-fault.schema.json");
    assert_eq!(object["command"], "lab fault");
    assert_eq!(object["ok"], true);
    assert_eq!(object["fault"], "content-turns-fail");
    assert_eq!(object["environment"], "env");
    assert_eq!(object["result"]["run"], "lifecycle");
    assert_eq!(object["result"]["status"], "passed");
    assert!(object["result"]["runId"].is_string());
    // The proof destroyed its environment, so the case's own directory is gone.
    assert!(!dir
        .join(".meridian/faults/content-turns-fail/env/fresh")
        .exists());
}

#[test]
fn a_refused_fault_prints_the_shared_error_object() {
    let dir = fault_scratch("refused");
    let out = meridian(
        &dir,
        &[
            "lab",
            "fault",
            "content-turns-fail.fault.yaml",
            "--environment",
            "site.test.yaml",
            "--case",
            "none",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    // A fault that never ran has no result, so it prints the object every
    // command prints when it failed before it had one.
    let object = valid(&out, "error.schema.json");
    assert_eq!(object["command"], "lab fault");
    assert_eq!(object["ok"], false);
    assert!(
        object["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("--case none"),
        "{object}"
    );
}

#[test]
fn a_kept_fault_with_a_probe_prints_its_skipped_phases_within_its_schema() {
    let dir = fault_scratch("kept");
    // A probe is parsed but not asserted yet, so the proof skips it.
    let fault = dir.join("content-turns-fail.fault.yaml");
    let mut body = fs::read_to_string(&fault).unwrap();
    body.push_str("    probe: motd-content\n");
    fs::write(&fault, body).unwrap();
    let out = meridian(
        &dir,
        &[
            "lab",
            "fault",
            "content-turns-fail.fault.yaml",
            "--environment",
            "site.test.yaml",
            "--keep",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let object = valid(&out, "lab-fault.schema.json");
    assert_eq!(object["result"]["status"], "passed");
    let phases = object["result"]["phases"].as_array().unwrap();
    let status = |name: &str| {
        phases
            .iter()
            .find(|p| p["name"] == name)
            .map(|p| p["status"].clone())
    };
    assert_eq!(status("probe"), Some("skipped".into()), "{object}");
    assert_eq!(status("destroy"), Some("skipped".into()), "{object}");
    // --keep leaves the case's directory; the test removes it.
    let kept = dir.join(".meridian/faults/content-turns-fail/env/fresh");
    assert!(kept.exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// A lab whose `LOCKED` cell makes a file the fake target cannot destroy, so
/// that cell leaves its environment behind.
fn locked_lab() -> String {
    r#"apiVersion: meridian/v1
kind: Lab
metadata:
  name: nightly
spec:
  environments: [site.test.yaml]
  matrix:
    size: [small, LOCKED]
    zone: [a]
  concurrency: 2
  expiry: 1h
"#
    .to_owned()
}

#[test]
fn a_run_sweeps_what_its_cells_left_and_fails_when_it_cannot() {
    let dir = scratch("run-sweeps", "1h");
    fs::write(dir.join("nightly.lab.yaml"), locked_lab()).unwrap();
    let out = meridian(
        &dir,
        &["lab", "run", "nightly.lab.yaml", "--output", "json"],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-run.schema.json");
    let run = result["run"].as_str().unwrap().to_owned();
    let swept = result["swept"].as_array().unwrap();
    assert_eq!(
        swept.len(),
        1,
        "only the locked cell left anything: {result:#}"
    );
    assert_eq!(swept[0]["outcome"], "failed", "{result:#}");
    assert!(
        swept[0]["dir"].as_str().unwrap().ends_with("2-network"),
        "{result:#}"
    );
    assert_eq!(result["summary"]["leaks"], 1, "{result:#}");
    assert_eq!(result["summary"]["leftUp"], 1, "{result:#}");
    assert_eq!(result["ok"], false);
    assert_eq!(left(&dir, &run), ["2-network"]);
    // The report reads the run's own sweep as a leak.
    let report = meridian(
        &dir,
        &["lab", "report", "--lab", "nightly", "--output", "json"],
    );
    assert_eq!(report.status.code(), Some(1), "{}", text(&report));
    assert_eq!(
        valid(&report, "lab-report.schema.json")["summary"]["leaks"],
        1
    );

    let text_out = meridian(&dir, &["lab", "run", "nightly.lab.yaml"]);
    assert_eq!(text_out.status.code(), Some(1));
    assert!(
        text(&text_out).contains("swept: 1 environment a cell left: 0 destroyed, 1 still up"),
        "{}",
        text(&text_out)
    );
}

#[test]
fn a_run_whose_cells_cleaned_up_sweeps_nothing() {
    let dir = scratch("run-clean", "1h");
    let out = meridian(
        &dir,
        &[
            "lab",
            "run",
            "nightly.lab.yaml",
            "--filter",
            "size=small",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-run.schema.json");
    assert_eq!(result["swept"], serde_json::json!([]), "{result:#}");
    assert_eq!(result["summary"]["leaks"], 0, "{result:#}");
}
