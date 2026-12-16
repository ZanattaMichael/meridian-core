//! `meridian lab`: runs a Lab document's cells, lists the last run, and
//! sweeps what expired runs left behind.

use crate::*;

use meridian_test::{
    CaseResult, CellResult, Discovery, FileResult, LabFile, Note, Provider, Run, Runner, Scope,
    Status, SweepOutcome, TestFile,
};

use super::testing::{case_json, print_case};

pub(crate) fn lab(command: LabCommand) -> Result<(), Failure> {
    match command {
        LabCommand::Run {
            file,
            filter,
            junit,
            plugins,
            state_dir,
            keep,
        } => run(&file, &filter, junit.as_deref(), &plugins, &state_dir, keep),
        LabCommand::List { file, state_dir } => list(&file, &state_dir),
        LabCommand::Sweep {
            older_than,
            by_tag,
            provider,
            region,
            all_regions,
            plugins,
            state_dir,
        } => {
            let scope = if by_tag {
                Some(scope(&provider, &region, all_regions)?)
            } else if provider.is_empty() && region.is_empty() && !all_regions {
                None
            } else {
                return Err(Failure::Usage(
                    "--provider, --region and --all-regions need --by-tag: a sweep reads the state \
                     directory, and `--by-tag` asks the clouds as well"
                        .to_owned(),
                ));
            };
            sweep(older_than, scope, &plugins, &state_dir)
        }
        LabCommand::Fault {
            file,
            environment,
            case,
            plugins,
            state_dir,
            keep,
        } => fault(
            &file,
            &environment,
            case.as_deref(),
            &plugins,
            &state_dir,
            keep,
        ),
    }
}

/// The lifecycle case `case` names: its name, or its 1-based place among
/// the file's lifecycle cases. The first when `case` is none.
fn locate(tests: &[TestFile], case: Option<&str>) -> Result<(usize, usize), Failure> {
    let mut matches = Vec::new();
    for (t, file) in tests.iter().enumerate() {
        let lifecycle: Vec<usize> = file
            .cases
            .iter()
            .enumerate()
            .filter(|(_, c)| c.run == Run::Lifecycle)
            .map(|(i, _)| i)
            .collect();
        for (place, &index) in lifecycle.iter().enumerate() {
            let wanted = match case {
                None => place == 0,
                Some(name) => {
                    name == file.cases[index].name || name.parse::<usize>().ok() == Some(place + 1)
                }
            };
            if wanted {
                matches.push((t, index));
            }
        }
    }
    match (case, matches.len()) {
        (None, 1) => Ok(matches[0]),
        (None, 0) => Err(Failure::Message(
            "the Test file holds no lifecycle case; a fault needs an environment a run \
             provisions and destroys"
                .to_owned(),
        )),
        (None, _) => Err(Failure::Message(format!(
            "the Test files hold {} lifecycle cases; name one with --case",
            matches.len()
        ))),
        (Some(_), 1) => Ok(matches[0]),
        (Some(name), 0) => Err(Failure::Message(format!(
            "--case {name}: no lifecycle case of that name or place"
        ))),
        (Some(name), _) => Err(Failure::Message(format!(
            "--case {name}: more than one lifecycle case matches; name it exactly"
        ))),
    }
}

fn fault(
    file: &Path,
    environment: &Path,
    case: Option<&str>,
    plugins: &PluginDirs,
    state_dir: &Path,
    keep: bool,
) -> Result<(), Failure> {
    let fault = meridian_test::load_fault(file).map_err(Failure::Message)?;
    let tests = meridian_test::load(environment).map_err(Failure::Message)?;
    let (t, index) = locate(&tests, case)?;
    let registry = registry(plugins)?;
    let resolve = |paths: &[PathBuf]| -> Result<Vec<PathBuf>, String> {
        in_modules(paths, state_dir).map_err(|e| match e {
            Failure::Message(text) => text,
            _ => "a module could not be resolved".to_owned(),
        })
    };
    let runner = Runner {
        registry: &registry,
        state_dir: state_dir.to_path_buf(),
        resolve: &resolve,
        keep,
    };
    let result = meridian_test::run_fault(&fault, &tests[t], index, &runner);
    if let Err(e) = registry.close() {
        eprintln!("warning: {e}");
    }
    let as_case = CaseResult {
        name: result.name.clone(),
        run: Run::Lifecycle,
        status: result.status,
        failures: result.failures.clone(),
        stages: Vec::new(),
        run_id: result.run_id.clone(),
        phases: result.phases.clone(),
        millis: result.millis,
    };
    if json_output() {
        emit(
            result.status == Status::Passed,
            body([
                ("fault", result.name.clone().into()),
                ("environment", tests[t].name.clone().into()),
                ("run", result.run_id.clone().into()),
                ("result", case_json(&as_case)),
            ]),
        );
    } else {
        outln!("{} ({})", file.display(), result.name);
        print_case("", &as_case);
    }
    match result.status {
        Status::Passed => Ok(()),
        _ => Err(Failure::Reported),
    }
}

/// The lab and every Test file it names, read before anything runs.
fn read(file: &Path, state_dir: &Path) -> Result<(LabFile, Vec<TestFile>), Failure> {
    let lab = meridian_test::load_lab(file).map_err(Failure::Message)?;
    let mut tests = Vec::new();
    for path in in_modules(&lab.environments, state_dir)? {
        tests.extend(meridian_test::load(&path).map_err(Failure::Message)?);
    }
    Ok((lab, tests))
}

fn run(
    file: &Path,
    filter: &[String],
    junit: Option<&Path>,
    plugins: &PluginDirs,
    state_dir: &Path,
    keep: bool,
) -> Result<(), Failure> {
    let filters = filter
        .iter()
        .map(|text| {
            text.split_once('=')
                .map(|(a, v)| (a.trim().to_owned(), v.trim().to_owned()))
                .ok_or_else(|| {
                    Failure::Message(format!(
                        "--filter {text}: expected AXIS=VALUE, as in --filter target=terraform"
                    ))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (lab, tests) = read(file, state_dir)?;
    let cells = meridian_test::cells(&lab, &tests, &filters).map_err(Failure::Message)?;
    if cells.is_empty() {
        return Err(Failure::Message(
            "no cells: the Test files hold no lifecycle case, or every combination is excluded \
             or filtered out"
                .to_owned(),
        ));
    }
    let registry = registry(plugins)?;
    let resolve = |paths: &[PathBuf]| -> Result<Vec<PathBuf>, String> {
        in_modules(paths, state_dir).map_err(|e| match e {
            Failure::Message(text) => text,
            _ => "a module could not be resolved".to_owned(),
        })
    };
    let runner = Runner {
        registry: &registry,
        state_dir: state_dir.to_path_buf(),
        resolve: &resolve,
        keep,
    };
    let run = meridian_test::new_lab_run_id(&lab);
    eprintln!(
        "lab {}: run {run}, {} at a time",
        lab.name,
        count(cells.len(), "cell"),
    );
    let results = meridian_test::run_lab(&lab, &tests, &cells, &runner, &run);
    if let Err(e) = registry.close() {
        eprintln!("warning: {e}");
    }
    let passed = results
        .iter()
        .filter(|r| r.result.status == Status::Passed)
        .count();
    let failed = results
        .iter()
        .filter(|r| r.result.status == Status::Failed)
        .count();
    let errors = results
        .iter()
        .filter(|r| r.result.status == Status::Error)
        .count();
    let ok = failed == 0 && errors == 0;
    remember(state_dir, &lab, &run, &results);
    let mut junit_problem = None;
    if let Some(path) = junit {
        let suites: Vec<FileResult> = results
            .iter()
            .map(|r| FileResult {
                path: lab.path.clone(),
                name: r.cell.name.clone(),
                cases: vec![r.result.clone()],
            })
            .collect();
        match std::fs::write(path, meridian_test::junit(&suites)) {
            Ok(()) => eprintln!("report: wrote junit to {}", path.display()),
            Err(e) => junit_problem = Some(format!("cannot write {}: {e}", path.display())),
        }
    }
    if json_output() {
        emit(
            ok && junit_problem.is_none(),
            body([
                ("lab", lab.name.clone().into()),
                ("run", run.clone().into()),
                (
                    "cells",
                    results.iter().map(cell_json).collect::<Vec<_>>().into(),
                ),
                (
                    "summary",
                    serde_json::json!({
                        "cells": results.len(),
                        "passed": passed,
                        "failed": failed,
                        "errors": errors,
                    }),
                ),
            ]),
        );
    } else {
        outln!("{} ({}, run {run})", lab.path.display(), lab.name);
        for r in &results {
            print_case(&r.cell.name, &r.result);
        }
        let mut line = format!("{}: {passed} passed", count(results.len(), "cell"));
        if failed > 0 {
            line.push_str(&format!(", {failed} failed"));
        }
        if errors > 0 {
            line.push_str(&format!(", {errors} could not run"));
        }
        outln!("{line}");
    }
    if let Some(problem) = junit_problem {
        return Err(Failure::Message(problem));
    }
    if ok {
        Ok(())
    } else {
        Err(Failure::Reported)
    }
}

fn cell_json(r: &CellResult) -> serde_json::Value {
    let mut json = case_json(&r.result);
    if let Some(map) = json.as_object_mut() {
        map.insert("cell".to_owned(), r.cell.number.into());
        map.insert("name".to_owned(), r.cell.name.clone().into());
        map.insert(
            "values".to_owned(),
            serde_json::to_value(&r.cell.values).unwrap_or_default(),
        );
    }
    json
}

/// Keeps how each cell of this run ended, for `meridian lab list`. A
/// problem writing it is a warning: the run itself is reported.
fn remember(state_dir: &Path, lab: &LabFile, run: &str, results: &[CellResult]) {
    let dir = state_dir.join("lab").join(&lab.name);
    let record = serde_json::json!({
        "run": run,
        "cells": results.iter().map(|r| serde_json::json!({
            "name": r.cell.name,
            "status": r.result.status.as_str(),
            "runId": r.result.run_id,
        })).collect::<Vec<_>>(),
    });
    let written = std::fs::create_dir_all(&dir).and_then(|()| {
        std::fs::write(
            dir.join(meridian_test::LAST_RUN_FILE),
            format!("{record:#}\n"),
        )
    });
    if let Err(e) = written {
        eprintln!(
            "warning: cannot keep this run's results in {}: {e}",
            dir.display()
        );
    }
}

fn list(file: &Path, state_dir: &Path) -> Result<(), Failure> {
    let (lab, tests) = read(file, state_dir)?;
    let cells = meridian_test::cells(&lab, &tests, &[]).map_err(Failure::Message)?;
    let last: Option<serde_json::Value> = std::fs::read(
        state_dir
            .join("lab")
            .join(&lab.name)
            .join(meridian_test::LAST_RUN_FILE),
    )
    .ok()
    .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let run = last
        .as_ref()
        .and_then(|l| l["run"].as_str())
        .map(str::to_owned);
    let status_of = |name: &str| -> String {
        last.as_ref()
            .and_then(|l| l["cells"].as_array())
            .and_then(|cells| cells.iter().find(|c| c["name"] == name))
            .and_then(|c| c["status"].as_str())
            .unwrap_or("not-run")
            .to_owned()
    };
    if json_output() {
        emit(
            true,
            body([
                ("lab", lab.name.clone().into()),
                ("lastRun", run.into()),
                (
                    "cells",
                    cells
                        .iter()
                        .map(|c| {
                            serde_json::json!({
                                "cell": c.number,
                                "name": c.name,
                                "values": c.values,
                                "last": status_of(&c.name),
                            })
                        })
                        .collect::<Vec<_>>()
                        .into(),
                ),
            ]),
        );
    } else {
        match &run {
            Some(run) => outln!("{} ({}, last run {run})", lab.path.display(), lab.name),
            None => outln!("{} ({}, never run)", lab.path.display(), lab.name),
        }
        for c in &cells {
            outln!("  {:<8}  {}", status_of(&c.name), c.name);
        }
        outln!("{}", count(cells.len(), "cell"));
    }
    Ok(())
}

/// The clouds a `--by-tag` sweep asks, or why the command line does not say.
fn scope(providers: &[String], regions: &[String], all_regions: bool) -> Result<Scope, Failure> {
    if providers.is_empty() {
        return Err(Failure::Usage(
            "--by-tag needs --provider: name the clouds to ask, as in --provider aws, so a \
             local sweep never queries a cloud nobody named"
                .to_owned(),
        ));
    }
    let mut scope = Scope {
        providers: Vec::new(),
        regions: regions.to_vec(),
        all_regions,
    };
    for name in providers {
        let provider = Provider::parse(name).ok_or_else(|| {
            Failure::Usage(format!(
                "--provider {name}: name aws or azure, the clouds a sweep by tag can ask"
            ))
        })?;
        if !scope.providers.contains(&provider) {
            scope.providers.push(provider);
        }
    }
    // `--all-regions` widens one cloud's own default; Azure is asked by
    // subscription, so the flag means nothing there.
    if all_regions && !scope.providers.contains(&Provider::Aws) {
        return Err(Failure::Usage(
            "--all-regions asks every AWS region, so name --provider aws as well: Azure is \
             asked by subscription, which has no regions to widen"
                .to_owned(),
        ));
    }
    Ok(scope)
}

fn sweep(
    older_than: Option<Duration>,
    by_tag: Option<Scope>,
    plugins: &PluginDirs,
    state_dir: &Path,
) -> Result<(), Failure> {
    let registry = registry(plugins)?;
    let swept = meridian_test::sweep(state_dir, &registry, older_than);
    if let Err(e) = registry.close() {
        eprintln!("warning: {e}");
    }
    let discovery = by_tag.map(|scope| meridian_test::sweep_by_tag(&scope, older_than));
    let destroyed = swept
        .iter()
        .filter(|s| s.outcome == SweepOutcome::Destroyed)
        .count();
    let failed = swept
        .iter()
        .filter(|s| matches!(s.outcome, SweepOutcome::Failed(_)))
        .count();
    let left = swept.len() - destroyed - failed;
    let by_tag_destroyed = discovery.as_ref().map_or(0, Discovery::destroyed);
    let by_tag_failed = discovery
        .as_ref()
        .map_or(0, |d| d.failed() + d.provider_failures());
    let by_tag_not_due = discovery.as_ref().map_or(0, Discovery::not_due);
    let by_tag_pending = discovery.as_ref().map_or(0, Discovery::pending);
    let ok = failed == 0 && discovery.as_ref().is_none_or(Discovery::is_ok);
    if json_output() {
        let mut object = body([
            (
                "environments",
                swept
                    .iter()
                    .map(|s| {
                        let (outcome, error) = match &s.outcome {
                            SweepOutcome::Destroyed => ("destroyed", None),
                            SweepOutcome::NotDue => ("not-due", None),
                            SweepOutcome::Failed(why) => ("failed", Some(why.clone())),
                        };
                        serde_json::json!({
                            "dir": s.dir.display().to_string(),
                            "name": s.name,
                            "runId": s.run_id,
                            "outcome": outcome,
                            "error": error,
                        })
                    })
                    .collect::<Vec<_>>()
                    .into(),
            ),
            (
                "summary",
                serde_json::json!({
                    "destroyed": destroyed,
                    "failed": failed,
                    "notDue": left,
                }),
            ),
        ]);
        if let Some(discovery) = &discovery {
            object.insert(
                "discoveredByTag".to_owned(),
                discovery
                    .found
                    .iter()
                    .map(|s| {
                        serde_json::json!({
                            "provider": s.found.provider.name(),
                            "resourceId": s.found.id,
                            "kind": s.found.kind,
                            "runId": s.found.run_id,
                            "cell": s.found.cell,
                            "outcome": s.outcome.name(),
                            "error": s.outcome.error(),
                        })
                    })
                    .collect::<Vec<_>>()
                    .into(),
            );
            object.insert(
                "providerNotes".to_owned(),
                discovery
                    .notes
                    .iter()
                    .map(|note| {
                        let (outcome, reason) = match &note.note {
                            Note::Skipped(why) => ("skipped", why.clone()),
                            Note::Failed(why) => ("failed", why.clone()),
                        };
                        serde_json::json!({
                            "provider": note.provider.name(),
                            "outcome": outcome,
                            "reason": reason,
                        })
                    })
                    .collect::<Vec<_>>()
                    .into(),
            );
            if let Some(summary) = object.get_mut("summary").and_then(|s| s.as_object_mut()) {
                summary.insert(
                    "byTag".to_owned(),
                    serde_json::json!({
                        "found": discovery.found.len(),
                        "destroyed": by_tag_destroyed,
                        "failed": by_tag_failed,
                        "pending": by_tag_pending,
                        "notDue": by_tag_not_due,
                    }),
                );
            }
        }
        emit(ok, object);
    } else {
        for s in &swept {
            let what = if s.name.is_empty() {
                s.dir.display().to_string()
            } else {
                format!("{} ({}, {})", s.name, s.run_id, s.dir.display())
            };
            match &s.outcome {
                SweepOutcome::Destroyed => outln!("destroyed  {what}"),
                SweepOutcome::NotDue => outln!("not due    {what}"),
                SweepOutcome::Failed(why) => {
                    outln!("FAILED     {what}");
                    outln!("           - {why}");
                }
            }
        }
        outln!(
            "{}: {destroyed} destroyed, {failed} failed, {left} not due",
            count(swept.len(), "environment")
        );
        if let Some(discovery) = &discovery {
            for s in &discovery.found {
                let what = format!(
                    "{}:{} ({})",
                    s.found.provider.name(),
                    s.found.id,
                    s.found.run_id
                );
                match &s.outcome {
                    meridian_test::TagOutcome::Destroyed => outln!("destroyed  {what}"),
                    meridian_test::TagOutcome::NotDue => outln!("not due    {what}"),
                    meridian_test::TagOutcome::Failed(why) => {
                        outln!("FAILED     {what}");
                        outln!("           - {why}");
                    }
                    meridian_test::TagOutcome::Pending(why) => {
                        outln!("PENDING    {what}");
                        outln!("           - {why}");
                    }
                }
            }
            for note in &discovery.notes {
                match &note.note {
                    Note::Skipped(why) => outln!("skipped    {}: {why}", note.provider.name()),
                    Note::Failed(why) => {
                        outln!("FAILED     {}: {why}", note.provider.name());
                    }
                }
            }
            let pending = if by_tag_pending > 0 {
                format!(", {by_tag_pending} pending")
            } else {
                String::new()
            };
            outln!(
                "by tag: {}: {by_tag_destroyed} destroyed, {by_tag_failed} failed{pending}, \
                 {by_tag_not_due} not due",
                count(discovery.found.len(), "resource")
            );
        }
    }
    if ok {
        Ok(())
    } else {
        Err(Failure::Reported)
    }
}
