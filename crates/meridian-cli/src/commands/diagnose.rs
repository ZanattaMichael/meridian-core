//! `meridian diagnose`: what broke in a run, where, and what to run next.
//! It reads the record, the events and the failures this machine kept; it
//! runs no tool, loads no target plugin and takes no lock.

use crate::*;

use meridian_orchestrator::compare::{self, Comparison};
use meridian_orchestrator::diagnose::{self, Diagnosis, Entry, Filter, ResourceFailure};
use meridian_orchestrator::logs;
use serde_json::{json, Value as Json};

/// How many failures of one machine are shown before the rest are counted.
const SHOWN: usize = 5;

/// What `meridian diagnose` was asked for.
pub(crate) struct DiagnoseQuery<'a> {
    pub(crate) run: Option<&'a str>,
    /// `last-good`, or the id of the run to compare with.
    pub(crate) against: Option<&'a str>,
    pub(crate) filter: Filter<'a>,
}

pub(crate) fn diagnose(state: &State, query: &DiagnoseQuery<'_>) -> Result<(), Failure> {
    let backend = backend(state)?;
    let backend = backend.as_ref();
    let run = match query.run {
        Some(id) => record::load_run(backend, id)
            .map_err(Failure::Message)?
            .ok_or_else(|| {
                Failure::Message(format!("there is no run {id} in {}", backend.describe()))
            })?,
        None => {
            let mut found = None;
            for id in record::list_runs(backend)
                .map_err(Failure::Message)?
                .iter()
                .rev()
            {
                if let Some(run) = record::load_run(backend, id).map_err(Failure::Message)? {
                    if diagnose::has_failed(&run) {
                        found = Some(run);
                        break;
                    }
                }
            }
            match found {
                Some(run) => run,
                None => {
                    if json_output() {
                        emit(true, body([("run", Json::Null), ("failed", json!([]))]));
                    } else {
                        outln!("no failed run is recorded in {}", backend.describe());
                    }
                    return Ok(());
                }
            }
        }
    };
    let events = record::load_events(backend, &run.id).map_err(Failure::Message)?;
    let kept = logs::read_failures(&state.state_dir, &run.id);
    let found = diagnose::diagnose(&run, &events, &kept, query.filter);
    // The comparison is an addition to the diagnosis, never a second shape:
    // without `--against` the object is exactly what it was.
    let comparison = match query.against {
        None => None,
        Some(against) => Some(compared(backend, state, &run, &found, against)?),
    };
    if json_output() {
        let mut body = diagnosis_json(&found);
        if let Some(comparison) = &comparison {
            body.insert("comparison".to_owned(), comparison_json(comparison));
        }
        emit(true, body);
    } else {
        print_diagnosis(&found);
        if let Some(comparison) = &comparison {
            print_comparison(comparison, query.against == Some("last-good"));
        }
    }
    Ok(())
}

/// The run the failed one is compared with, and what differs.
///
/// `last-good` is the newest earlier run of the same documents in which every
/// compared step succeeded; a run named outright must be one of the same
/// documents and must have reached every step, or it is refused rather than
/// compared (decision 0070).
fn compared(
    backend: &dyn meridian_orchestrator::backend::Backend,
    state: &State,
    run: &record::RunRecord,
    found: &Diagnosis,
    against: &str,
) -> Result<Comparison, Failure> {
    let steps: Vec<&record::StepRecord> = found.failed.iter().map(|step| &step.step).collect();
    if steps.is_empty() {
        return Err(Failure::Message(
            "there is no failed step to compare; `diagnose` without --against shows the run"
                .to_owned(),
        ));
    }
    let good = if against == "last-good" {
        let wanted: Vec<meridian_orchestrator::StageId> =
            steps.iter().map(|step| step.id.clone()).collect();
        compare::last_good(backend, run, &|step: &record::StepRecord| {
            wanted.contains(&step.id)
        })
        .map_err(Failure::Message)?
        .ok_or_else(|| {
            Failure::Message(format!(
                "no earlier run of these documents in which {} succeeded is recorded in {}",
                steps
                    .iter()
                    .map(|step| step.id.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                backend.describe()
            ))
        })?
    } else {
        let good = record::load_run(backend, against)
            .map_err(Failure::Message)?
            .ok_or_else(|| {
                Failure::Message(format!(
                    "there is no run {against} in {}",
                    backend.describe()
                ))
            })?;
        if !compare::same_documents(&good, run) {
            let names = |record: &record::RunRecord| {
                if record.documents.is_empty() {
                    "no recorded document names".to_owned()
                } else {
                    record.documents.join(", ")
                }
            };
            return Err(Failure::Message(format!(
                "run {against} is a run of other documents ({}; this run: {}), so the two are \
                 not compared",
                names(&good),
                names(run)
            )));
        }
        if let Some(step) = steps.iter().find(|step| {
            !good.steps.iter().any(|s| {
                s.id == step.id
                    && s.target == step.target
                    && s.status == record::StepStatus::Succeeded
            })
        }) {
            return Err(Failure::Message(format!(
                "run {against} did not succeed at step {} on {}, so there is nothing to compare",
                step.id.name, step.target
            )));
        }
        good
    };
    Ok(compare::compare(&state.state_dir, run, &good, &steps))
}

/// What differs, after the diagnosis itself.
fn print_comparison(c: &Comparison, last_good: bool) {
    outln!("");
    let which = if last_good {
        ", the last run in which these steps succeeded"
    } else {
        ""
    };
    outln!("against {}{which}:", c.against.id);
    // A different tool is said first: on its own it can explain a failure
    // that no change to the document accounts for.
    for tool in &c.tools {
        if tool.tool_changed() {
            outln!(
                "  {} tool version {} -> {} (a different tool can explain this on its own)",
                tool.target,
                tool.tool.0,
                tool.tool.1
            );
        }
        if tool.plugin_changed() {
            outln!(
                "  {} plugin built for SDK {} -> {}",
                tool.target,
                tool.plugin.0,
                tool.plugin.1
            );
        }
    }
    for step in &c.steps {
        outln!("  {}  {}", step.step.name, step.target);
        if step.endpoint != step.good_endpoint {
            outln!(
                "    endpoint {} -> {}",
                none_if_empty(&step.good_endpoint),
                none_if_empty(&step.endpoint)
            );
        }
        if step.artifact.0 != step.artifact.1 {
            outln!("    artifact {} -> {}", step.artifact.0, step.artifact.1);
            if step.snapshot_missing {
                outln!("      the snapshot is gone, so only the hashes are compared");
            }
            for file in &step.files {
                outln!("      {}: {}", file.path, file.change.as_str());
            }
        }
        if step.inputs.0 != step.inputs.1 {
            outln!(
                "    inputs {} -> {}",
                none_if_empty(&step.inputs.0),
                none_if_empty(&step.inputs.1)
            );
        }
    }
    if c.outside_the_document() {
        outln!("  the same artifact, values and versions: the cause is outside the document");
    }
}

fn none_if_empty(text: &str) -> &str {
    if text.is_empty() {
        "none"
    } else {
        text
    }
}

fn comparison_json(c: &Comparison) -> Json {
    let tools: Vec<Json> = c
        .tools
        .iter()
        .map(|tool| {
            json!({
                "target": tool.target.as_str(),
                "plugin": {"lastGood": tool.plugin.0.as_str(), "failed": tool.plugin.1.as_str()},
                "tool": {"lastGood": text_or_null(&tool.tool.0), "failed": text_or_null(&tool.tool.1)},
            })
        })
        .collect();
    let steps: Vec<Json> = c
        .steps
        .iter()
        .map(|step| {
            json!({
                "name": step.step.name.as_str(),
                "kind": step.step.kind.as_str(),
                "target": step.target.as_str(),
                "endpoint": {
                    "lastGood": text_or_null(&step.good_endpoint),
                    "failed": text_or_null(&step.endpoint),
                },
                "artifact": {
                    "lastGood": text_or_null(&step.artifact.0),
                    "failed": text_or_null(&step.artifact.1),
                },
                "inputs": {
                    "lastGood": text_or_null(&step.inputs.0),
                    "failed": text_or_null(&step.inputs.1),
                },
                "files": step
                    .files
                    .iter()
                    .map(|file| json!({"path": file.path.as_str(), "change": file.change.as_str()}))
                    .collect::<Vec<_>>(),
                "snapshotMissing": step.snapshot_missing,
            })
        })
        .collect();
    json!({
        "against": c.against.id.as_str(),
        "outsideTheDocument": c.outside_the_document(),
        "tools": tools,
        "steps": steps,
    })
}

fn print_diagnosis(d: &Diagnosis) {
    let run = &d.run;
    let failed = run
        .steps
        .iter()
        .filter(|s| s.status == record::StepStatus::Failed)
        .count();
    let mut head = format!("run {}: {}, {}", run.id, run.mode, run.status.as_str());
    if failed > 0 {
        head.push_str(&format!(" ({failed} of {} steps failed", run.steps.len()));
        if !d.skipped.is_empty() {
            head.push_str(&format!("; {} not run because of it", d.skipped.len()));
        }
        head.push(')');
    }
    outln!("{head}");
    if !run.resumes.is_empty() {
        outln!("resumes {}", run.resumes);
    }
    if d.failed.is_empty() {
        outln!("nothing failed that matches");
    }
    for step in &d.failed {
        for entry in &step.entries {
            outln!("");
            print_entry(&step.step, entry);
        }
    }
    if !d.skipped.is_empty() {
        outln!("");
        let mut by_cause: Vec<(&str, Vec<&str>)> = Vec::new();
        for s in &d.skipped {
            match by_cause.iter_mut().find(|(c, _)| *c == s.because_of) {
                Some((_, names)) => names.push(&s.step.id.name),
                None => by_cause.push((&s.because_of, vec![&s.step.id.name])),
            }
        }
        for (because, names) in by_cause {
            let why = if because.is_empty() {
                "earlier-step-failed".to_owned()
            } else {
                format!("earlier-step-failed: {because}")
            };
            outln!("not run: {} ({why})", names.join(", "));
        }
    }
    if !d.failed.is_empty() && !d.kept_here {
        outln!("");
        outln!(
            "the tools' own words were kept on the machine that ran {}",
            run.id
        );
    }
}

fn print_entry(step: &record::StepRecord, entry: &Entry) {
    let place = match entry.endpoints.as_slice() {
        [] => "-".to_owned(),
        [one] => one.clone(),
        many => format!("{} machines", many.len()),
    };
    outln!(
        "{}  {}  {place}  {}",
        step.id.name,
        step.target,
        entry.cause
    );
    if entry.endpoints.len() > 1 {
        let shown: Vec<&str> = entry
            .endpoints
            .iter()
            .take(SHOWN)
            .map(String::as_str)
            .collect();
        let mut line = shown.join(", ");
        if entry.endpoints.len() > SHOWN {
            line.push_str(&format!(" and {} more", entry.endpoints.len() - SHOWN));
        }
        outln!("  {line}");
    }
    for f in entry.failures.iter().take(SHOWN) {
        let line = [f.resource.as_str(), f.summary.as_str(), f.at.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("  ");
        if !line.is_empty() {
            outln!("  {line}");
        }
    }
    if entry.failures.len() > SHOWN {
        outln!("  and {} more", entry.failures.len() - SHOWN);
    }
    for next in &entry.next {
        outln!("  next: {next}");
    }
}

fn text_or_null(text: &str) -> Json {
    if text.is_empty() {
        Json::Null
    } else {
        Json::from(text)
    }
}

fn failure_json(f: &ResourceFailure) -> Json {
    json!({
        "endpoint": text_or_null(&f.endpoint),
        "resource": text_or_null(&f.resource),
        "cause": f.cause,
        "toolCode": text_or_null(&f.tool_code),
        "summary": text_or_null(&f.summary),
        "at": text_or_null(&f.at),
    })
}

fn diagnosis_json(d: &Diagnosis) -> serde_json::Map<String, Json> {
    let run = &d.run;
    let failed: Vec<Json> = d
        .failed
        .iter()
        .map(|s| {
            json!({
                "name": s.step.id.name,
                "kind": s.step.id.kind.as_str(),
                "target": s.step.target,
                "endpoint": text_or_null(&s.step.endpoint),
                "reason": text_or_null(&s.step.reason),
                "entries": s.entries.iter().map(|e| json!({
                    "cause": e.cause,
                    "endpoints": e.endpoints,
                    "failures": e.failures.iter().map(failure_json).collect::<Vec<_>>(),
                    "next": e.next,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let skipped: Vec<Json> = d
        .skipped
        .iter()
        .map(|s| {
            json!({
                "name": s.step.id.name,
                "kind": s.step.id.kind.as_str(),
                "becauseOf": text_or_null(&s.because_of),
            })
        })
        .collect();
    body([
        (
            "run",
            json!({
                "id": run.id,
                "mode": run.mode,
                "status": run.status.as_str(),
                "resumes": text_or_null(&run.resumes),
                "steps": run.steps.len(),
            }),
        ),
        ("failed", failed.into()),
        ("skipped", skipped.into()),
        ("keptHere", d.kept_here.into()),
    ])
}
