//! `meridian lab report`: what a lab run came to, read back from the run
//! directory `meridian lab run` wrote.
//!
//! The run directory holds `results.json`, written by `lab run`, and may hold
//! `swept.json`, written by `lab sweep` when it found an environment the run
//! left behind. The report is built from those two files alone, so it needs
//! no plugin, no document and no state of its own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value as Json};

use meridian_test::{CaseResult, Status, SweepOutcome, Swept};

/// The file `lab run` writes into the run directory and `lab report` reads.
pub const RESULTS_FILE: &str = "results.json";

/// The file `lab sweep` adds to a run directory: what it removed there.
pub const SWEPT_FILE: &str = "swept.json";

/// The words a report counts, in the order it prints them. A flaky cell is
/// counted on its own and does not fail the run.
pub const WORDS: [&str; 5] = ["passed", "failed", "error", "flaky", "skipped"];

/// One phase of a cell: `provision`, `verify` or `destroy`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phase {
    pub name: String,
    pub status: String,
    pub millis: u128,
    pub failures: Vec<String>,
}

/// One case an endpoint reported in a cell's verify phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointCase {
    pub endpoint: String,
    /// Empty when the endpoint gave no report.
    pub case: String,
    pub status: String,
    pub message: String,
    pub millis: u128,
}

impl EndpointCase {
    fn label(&self) -> String {
        if self.case.is_empty() {
            self.endpoint.clone()
        } else {
            format!("{}/{}", self.endpoint, self.case)
        }
    }
}

/// A cell's second attempt. A failed cell is rerun once, so a flake is told
/// apart from a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rerun {
    pub status: String,
    pub millis: u128,
    pub failures: Vec<String>,
}

/// One cell of the run, as the run directory records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub number: usize,
    /// `test: case [axis=value, ...]`.
    pub name: String,
    /// `test: case`, the environment the cell provisions.
    pub environment: String,
    pub values: BTreeMap<String, String>,
    pub run_id: String,
    pub status: String,
    pub millis: u128,
    pub failures: Vec<String>,
    pub phases: Vec<Phase>,
    /// What the verify phase's endpoints reported, case by case.
    pub endpoints: Vec<EndpointCase>,
    pub rerun: Option<Rerun>,
}

impl Cell {
    /// How the cell ended once its second attempt is accounted for: `flaky`
    /// when it failed the first time and passed when rerun.
    pub fn outcome(&self) -> &str {
        match &self.rerun {
            Some(rerun) if rerun.status == Status::Passed.as_str() && !self.passed() => "flaky",
            _ => &self.status,
        }
    }

    fn passed(&self) -> bool {
        self.status == Status::Passed.as_str()
    }

    /// `size=small, zone=a`: the combination, as the matrix shows it.
    fn combination(&self) -> String {
        if self.values.is_empty() {
            return "no matrix".to_owned();
        }
        self.values
            .iter()
            .map(|(axis, value)| format!("{axis}={value}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// One environment the sweep found of this run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweptEntry {
    pub dir: String,
    pub name: String,
    pub run_id: String,
    pub outcome: String,
    pub error: Option<String>,
}

/// A run: its cells, and what the sweep found of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub lab: String,
    pub run: String,
    pub cells: Vec<Cell>,
    pub swept: Vec<SweptEntry>,
}

impl Report {
    /// Cells by outcome, every word of [`WORDS`] present. A status this
    /// report does not know counts as a failure, never as a pass.
    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts: BTreeMap<&'static str, usize> = WORDS.iter().map(|w| (*w, 0)).collect();
        for cell in &self.cells {
            let word = match cell.outcome() {
                "passed" | "failed" | "error" | "flaky" | "skipped" => cell.outcome(),
                _ => "failed",
            };
            if let Some(count) = counts.get_mut(word) {
                *count += 1;
            }
        }
        counts
    }

    /// The environments the sweep found that the run should have destroyed
    /// itself: a leak, whether the sweep removed it (`destroyed`) or could
    /// not (`failed`, and it is still up). A `not-due` environment was left
    /// on purpose.
    pub fn leaks(&self) -> Vec<&SweptEntry> {
        self.swept
            .iter()
            .filter(|s| s.outcome != "not-due")
            .collect()
    }

    /// The cell a swept environment belonged to: its run id is the run's id
    /// and the cell's number, joined by a dash.
    pub fn cell_of(&self, swept: &SweptEntry) -> Option<&Cell> {
        swept
            .run_id
            .strip_prefix(&format!("{}-", self.run))
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| self.cells.iter().find(|c| c.number == n))
    }

    /// Whether the run is a pass: no cell failed or could not run, and the
    /// sweep found nothing of it. A flaky cell is counted, not hidden, and
    /// does not fail the run.
    pub fn ok(&self) -> bool {
        let counts = self.counts();
        counts["failed"] == 0 && counts["error"] == 0 && self.leaks().is_empty()
    }
}

/// One cell of a run as it is recorded: the first attempt, and the second
/// attempt of a cell that failed.
pub fn cell_of(
    cell: &meridian_test::Cell,
    result: &CaseResult,
    rerun: Option<&CaseResult>,
) -> Cell {
    Cell {
        number: cell.number,
        name: cell.name.clone(),
        environment: environment_of(&cell.name),
        values: cell.values.clone(),
        run_id: result.run_id.clone(),
        status: result.status.as_str().to_owned(),
        millis: result.millis,
        failures: result.failures.clone(),
        phases: result
            .phases
            .iter()
            .map(|p| Phase {
                name: p.name.to_owned(),
                status: p.status.as_str().to_owned(),
                millis: p.millis,
                failures: p.failures.clone(),
            })
            .collect(),
        endpoints: result
            .endpoints
            .iter()
            .map(|e| EndpointCase {
                endpoint: e.endpoint.clone(),
                case: e.id.clone(),
                status: e.status.as_str().to_owned(),
                message: e.message.clone(),
                millis: e.millis,
            })
            .collect(),
        rerun: rerun.map(|r| Rerun {
            status: r.status.as_str().to_owned(),
            millis: r.millis,
            failures: r.failures.clone(),
        }),
    }
}

/// `test: case [size=small]` is the cell of the environment `test: case`.
fn environment_of(name: &str) -> String {
    match name.split_once(" [") {
        Some((environment, _)) => environment.to_owned(),
        None => name.to_owned(),
    }
}

/// A run's report as the run directory holds it.
pub fn report_json(report: &Report) -> Json {
    Json::Object(report_fields(report))
}

/// The fields of [`report_json`], for a command that prints them under
/// `command` and `ok`.
pub fn report_fields(report: &Report) -> Map<String, Json> {
    let counts = report.counts();
    let mut summary = Map::new();
    summary.insert("cells".to_owned(), Json::from(report.cells.len()));
    for word in WORDS {
        summary.insert(word.to_owned(), Json::from(counts[word]));
    }
    summary.insert("leaks".to_owned(), Json::from(report.leaks().len()));
    let mut object = Map::new();
    object.insert("lab".to_owned(), Json::from(report.lab.clone()));
    object.insert("run".to_owned(), Json::from(report.run.clone()));
    object.insert(
        "cells".to_owned(),
        Json::Array(report.cells.iter().map(cell_json).collect()),
    );
    object.insert(
        "swept".to_owned(),
        Json::Array(report.swept.iter().map(swept_json).collect()),
    );
    object.insert("summary".to_owned(), Json::Object(summary));
    object
}

fn cell_json(cell: &Cell) -> Json {
    let mut object = Map::new();
    object.insert("cell".to_owned(), Json::from(cell.number));
    object.insert("name".to_owned(), Json::from(cell.name.clone()));
    object.insert(
        "environment".to_owned(),
        Json::from(cell.environment.clone()),
    );
    object.insert(
        "values".to_owned(),
        serde_json::to_value(&cell.values).unwrap_or_else(|_| Json::Object(Map::new())),
    );
    object.insert("runId".to_owned(), Json::from(cell.run_id.clone()));
    object.insert("status".to_owned(), Json::from(cell.status.clone()));
    object.insert("outcome".to_owned(), Json::from(cell.outcome()));
    object.insert("millis".to_owned(), Json::from(cell.millis as u64));
    object.insert(
        "failures".to_owned(),
        Json::Array(cell.failures.iter().cloned().map(Json::from).collect()),
    );
    object.insert(
        "phases".to_owned(),
        Json::Array(
            cell.phases
                .iter()
                .map(|p| {
                    json!({
                        "name": p.name,
                        "status": p.status,
                        "millis": p.millis as u64,
                        "failures": p.failures,
                    })
                })
                .collect(),
        ),
    );
    object.insert(
        "endpoints".to_owned(),
        Json::Array(
            cell.endpoints
                .iter()
                .map(|e| {
                    json!({
                        "endpoint": e.endpoint,
                        "case": e.case,
                        "status": e.status,
                        "message": e.message,
                        "millis": e.millis as u64,
                    })
                })
                .collect(),
        ),
    );
    object.insert(
        "rerun".to_owned(),
        match &cell.rerun {
            None => Json::Null,
            Some(rerun) => json!({
                "status": rerun.status,
                "millis": rerun.millis,
                "failures": rerun.failures,
            }),
        },
    );
    Json::Object(object)
}

fn swept_json(swept: &SweptEntry) -> Json {
    json!({
        "dir": swept.dir,
        "name": swept.name,
        "runId": swept.run_id,
        "outcome": swept.outcome,
        "error": swept.error,
    })
}

/// Writes the run's `results.json` and says where. A problem writing it is
/// an error: without it there is nothing to report on.
pub fn write(dir: &Path, report: &Report) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(RESULTS_FILE);
    let mut text = serde_json::to_string_pretty(&report_json(report))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    text.push('\n');
    std::fs::write(&path, text)?;
    Ok(path)
}

/// Reads a run directory, or the `results.json` in it, and the sweep beside
/// it when `lab sweep` has recorded one.
pub fn read(dir: &Path) -> Result<Report, String> {
    let path = if dir.is_dir() {
        dir.join(RESULTS_FILE)
    } else {
        dir.to_path_buf()
    };
    let shown = path.display().to_string();
    let bytes = std::fs::read(&path).map_err(|e| {
        format!("{shown}: cannot read this run's results: {e}; `meridian lab run` writes them")
    })?;
    let value: Json = serde_json::from_slice(&bytes).map_err(|e| format!("{shown}: {e}"))?;
    let mut report = from_json(&value).map_err(|e| format!("{shown}: {e}"))?;
    let swept = path.with_file_name(SWEPT_FILE);
    if let Ok(bytes) = std::fs::read(&swept) {
        if let Ok(value) = serde_json::from_slice::<Json>(&bytes) {
            report.swept.extend(swept_from_json(&value));
        }
    }
    Ok(report)
}

fn from_json(value: &Json) -> Result<Report, String> {
    let text = |key: &str| -> Result<String, String> {
        value
            .get(key)
            .and_then(Json::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("{key} is missing or is not text"))
    };
    let lab = text("lab")?;
    let run = text("run")?;
    let mut cells = Vec::new();
    for item in value
        .get("cells")
        .and_then(Json::as_array)
        .ok_or("cells is missing or is not a list")?
    {
        cells.push(cell_from_json(item)?);
    }
    let swept = value.get("swept").map(swept_from_json).unwrap_or_default();
    Ok(Report {
        lab,
        run,
        cells,
        swept,
    })
}

fn cell_from_json(value: &Json) -> Result<Cell, String> {
    let text = |key: &str| -> String {
        value
            .get(key)
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let number = value
        .get("cell")
        .or_else(|| value.get("number"))
        .and_then(Json::as_u64)
        .ok_or("a cell has no number")? as usize;
    let name = text("name");
    let environment = match value.get("environment").and_then(Json::as_str) {
        Some(environment) => environment.to_owned(),
        None => environment_of(&name),
    };
    let mut values = BTreeMap::new();
    if let Some(map) = value.get("values").and_then(Json::as_object) {
        for (axis, value) in map {
            if let Some(word) = value.as_str() {
                values.insert(axis.clone(), word.to_owned());
            }
        }
    }
    let mut phases = Vec::new();
    for phase in value
        .get("phases")
        .and_then(Json::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        phases.push(Phase {
            name: phase
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            status: phase
                .get("status")
                .and_then(Json::as_str)
                .unwrap_or("failed")
                .to_owned(),
            millis: millis(phase),
            failures: words(phase.get("failures")),
        });
    }
    let field = |v: &Json, key: &str| {
        v.get(key)
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    // A run recorded before endpoints existed has none.
    let endpoints = value
        .get("endpoints")
        .and_then(Json::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|e| EndpointCase {
            endpoint: field(e, "endpoint"),
            case: field(e, "case"),
            status: e
                .get("status")
                .and_then(Json::as_str)
                .unwrap_or("failed")
                .to_owned(),
            message: field(e, "message"),
            millis: millis(e),
        })
        .collect();
    let rerun = value.get("rerun").and_then(|r| {
        r.as_object().map(|_| Rerun {
            status: r
                .get("status")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            millis: millis(r),
            failures: words(r.get("failures")),
        })
    });
    Ok(Cell {
        number,
        name,
        environment,
        values,
        run_id: text("runId"),
        status: text("status"),
        millis: millis(value),
        failures: words(value.get("failures")),
        phases,
        endpoints,
        rerun,
    })
}

fn millis(value: &Json) -> u128 {
    value.get("millis").and_then(Json::as_u64).unwrap_or(0) as u128
}

fn words(value: Option<&Json>) -> Vec<String> {
    value
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn swept_from_json(value: &Json) -> Vec<SweptEntry> {
    let items = value
        .get("environments")
        .and_then(Json::as_array)
        .or_else(|| value.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    items
        .iter()
        .map(|s| SweptEntry {
            dir: s
                .get("dir")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            name: s
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            run_id: s
                .get("runId")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            outcome: s
                .get("outcome")
                .and_then(Json::as_str)
                .unwrap_or("failed")
                .to_owned(),
            error: s.get("error").and_then(Json::as_str).map(str::to_owned),
        })
        .collect()
}

/// Records what `lab sweep` found of a run in the run's own directory, so
/// `lab report` attributes a leak to the cell that made it. An environment
/// that is not under `<state>/lab/<lab>/<run>/` is left alone.
pub fn record_swept(state_dir: &Path, swept: &[Swept]) -> Vec<String> {
    let mut by_run: BTreeMap<PathBuf, Vec<SweptEntry>> = BTreeMap::new();
    for entry in swept {
        let Some(dir) = run_dir_of(state_dir, &entry.dir) else {
            continue;
        };
        let (outcome, error) = match &entry.outcome {
            SweepOutcome::Destroyed => ("destroyed", None),
            SweepOutcome::NotDue => ("not-due", None),
            SweepOutcome::Failed(why) => ("failed", Some(why.clone())),
        };
        by_run.entry(dir).or_default().push(SweptEntry {
            dir: entry.dir.display().to_string(),
            name: entry.name.clone(),
            run_id: entry.run_id.clone(),
            outcome: outcome.to_owned(),
            error,
        });
    }
    let mut problems = Vec::new();
    for (dir, entries) in by_run {
        let path = dir.join(SWEPT_FILE);
        // A second sweep of the same run replaces what the first said about
        // an environment it has now removed.
        let mut lines = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok())
            .map(|value| swept_from_json(&value))
            .unwrap_or_default();
        lines.retain(|s| !entries.iter().any(|e| e.dir == s.dir));
        lines.extend(entries);
        let mut text = serde_json::to_string_pretty(&json!({
            "environments": lines.iter().map(swept_json).collect::<Vec<_>>(),
        }))
        .unwrap_or_default();
        text.push('\n');
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &text)) {
            problems.push(format!("cannot record the sweep in {}: {e}", dir.display()));
        }
    }
    problems
}

/// The run directory a swept environment's state was under:
/// `<state>/lab/<lab>/<run>/<cell>-<case>`.
fn run_dir_of(state_dir: &Path, dir: &Path) -> Option<PathBuf> {
    let rest = dir.strip_prefix(state_dir).ok()?;
    let parts: Vec<_> = rest.components().collect();
    if parts.len() < 4 || parts[0].as_os_str() != "lab" {
        return None;
    }
    let mut out = state_dir.to_path_buf();
    for part in &parts[..3] {
        out.push(part);
    }
    Some(out)
}

/// The report as Markdown: the counts, the matrix, what each phase came to,
/// why anything failed, and what the sweep found.
pub fn markdown(report: &Report) -> String {
    let counts = report.counts();
    let leaks = report.leaks().len();
    let mut out = format!("# Lab report: {}, run {}\n\n", report.lab, report.run);
    let mut summary = cells(report.cells.len());
    for word in WORDS {
        if counts[word] > 0 {
            summary.push_str(&format!(", {} {word}", counts[word]));
        }
    }
    if leaks > 0 {
        summary.push_str(&format!(", {leaks} leaked"));
    }
    out.push_str(&summary);
    out.push_str(if report.ok() {
        ".\n\n"
    } else {
        "; not a pass.\n\n"
    });

    let environments = unique(report.cells.iter().map(|c| c.environment.clone()));
    let combinations = unique(report.cells.iter().map(Cell::combination));
    if !report.cells.is_empty() {
        out.push_str(&format!(
            "| environment | {} |\n",
            combinations
                .iter()
                .map(|c| cell_text(c))
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        out.push_str(&separator(1 + combinations.len()));
        for environment in &environments {
            let mut row = format!("| {} |", cell_text(environment));
            for combination in &combinations {
                let cell = report
                    .cells
                    .iter()
                    .find(|c| &c.environment == environment && &c.combination() == combination);
                row.push_str(&format!(" {} |", cell.map_or("-", |c| word(c.outcome()))));
            }
            out.push_str(&row);
            out.push('\n');
        }
        out.push('\n');
    }

    let phases = unique(
        report
            .cells
            .iter()
            .flat_map(|c| c.phases.iter().map(|p| p.name.clone())),
    );
    if !phases.is_empty() {
        out.push_str("## By phase\n\n");
        out.push_str(&format!(
            "| cell | {} |\n",
            phases
                .iter()
                .map(|p| cell_text(p))
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        out.push_str(&separator(1 + phases.len()));
        for cell in &report.cells {
            let mut row = format!("| {} |", cell_text(&cell.name));
            for phase in &phases {
                let said = cell
                    .phases
                    .iter()
                    .find(|p| &p.name == phase)
                    .map_or("-", |p| word(&p.status));
                row.push_str(&format!(" {said} |"));
            }
            out.push_str(&row);
            out.push('\n');
        }
        out.push('\n');
    }

    let probed: Vec<&Cell> = report
        .cells
        .iter()
        .filter(|c| !c.endpoints.is_empty())
        .collect();
    if !probed.is_empty() {
        out.push_str("## Endpoint cases\n\n");
        out.push_str("| cell | case | result | message |\n");
        out.push_str(&separator(4));
        for cell in probed {
            for e in &cell.endpoints {
                out.push_str(&format!(
                    "| {} | {} | {} | {} |\n",
                    cell_text(&cell.name),
                    cell_text(&e.label()),
                    word(&e.status),
                    cell_text(&e.message)
                ));
            }
        }
        out.push('\n');
    }

    let why: Vec<&Cell> = report
        .cells
        .iter()
        .filter(|c| !matches!(c.outcome(), "passed" | "skipped"))
        .collect();
    if !why.is_empty() {
        out.push_str("## Why\n\n");
        for cell in why {
            out.push_str(&format!(
                "- **{}**: {}\n",
                item_text(&cell.name, 2),
                word(cell.outcome())
            ));
            for failure in &cell.failures {
                out.push_str(&format!("  - {}\n", item_text(failure, 4)));
            }
            if let Some(rerun) = &cell.rerun {
                out.push_str(&format!("  - rerun: {}\n", word(&rerun.status)));
                for failure in &rerun.failures {
                    out.push_str(&format!("    - {}\n", item_text(failure, 6)));
                }
            }
        }
        out.push('\n');
    }

    if !report.swept.is_empty() {
        out.push_str("## Swept\n\n");
        for entry in &report.swept {
            let who = match report.cell_of(entry) {
                Some(cell) => cell.name.clone(),
                None => entry.run_id.clone(),
            };
            out.push_str(&format!(
                "- **{}**: {} — {}\n",
                word(&entry.outcome),
                item_text(&who, 2),
                item_text(&entry.dir, 2)
            ));
            if let Some(error) = &entry.error {
                out.push_str(&format!("  - {}\n", item_text(error, 4)));
            }
        }
        out.push('\n');
    }
    out
}

/// Text for a table cell: a `|` would end the cell and a line break the row.
fn cell_text(text: &str) -> String {
    text.replace('|', "\\|")
        .replace("\r\n", " ")
        .replace(['\n', '\r'], " ")
}

/// Text for a list item: each further line is indented `indent` spaces, so
/// it stays inside the item.
fn item_text(text: &str, indent: usize) -> String {
    text.lines()
        .collect::<Vec<_>>()
        .join(&format!("\n{}", " ".repeat(indent)))
}

/// `| --- | --- |`, one column per cell of the row.
fn separator(columns: usize) -> String {
    let mut out = String::from("|");
    for _ in 0..columns {
        out.push_str(" --- |");
    }
    out.push('\n');
    out
}

fn unique(words: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in words {
        if !out.contains(&word) {
            out.push(word);
        }
    }
    out
}

/// One status as a page shows it.
fn word(status: &str) -> &str {
    match status {
        "passed" => "pass",
        "failed" => "fail",
        "skipped" => "skip",
        "destroyed" => "swept",
        "not-due" => "not due",
        other => other,
    }
}

fn cells(n: usize) -> String {
    if n == 1 {
        "1 cell".to_owned()
    } else {
        format!("{n} cells")
    }
}
