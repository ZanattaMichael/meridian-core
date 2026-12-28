//! `meridian lab`: runs a Lab document's cells, lists the last run, and
//! sweeps what expired runs left behind.

use crate::*;

use meridian_test::{
    CaseResult, CellResult, Discovery, FileResult, LabFile, Note, Provider, Run, Runner, Scope,
    Status, SweepOutcome, TestFile,
};

use super::testing::{case_json, print_case};

/// What a cell that failed and passed when rerun is called, printed under it.
const FLAKY_WHY: &str = ": failed, then passed when rerun";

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
            project,
            run,
            plugins,
            state_dir,
        } => {
            let scope = if by_tag {
                if older_than.is_some_and(|age| age.is_zero()) && run.is_empty() {
                    return Err(Failure::Usage(
                        "--by-tag with --older-than 0s needs --run: by tag, 0s reaches every lab \
                         resource in the account, other runners' runs in flight included, so name \
                         the runs to sweep, as in --run l0c3d51ee"
                            .to_owned(),
                    ));
                }
                Some(scope(&provider, &region, all_regions, &project, &run)?)
            } else if provider.is_empty()
                && region.is_empty()
                && !all_regions
                && project.is_empty()
                && run.is_empty()
            {
                None
            } else {
                return Err(Failure::Usage(
                    "--provider, --region, --all-regions, --project and --run need --by-tag: a sweep reads the state \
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
        LabCommand::Report {
            run_dir,
            lab,
            run,
            state_dir,
        } => report(
            run_dir.as_deref(),
            lab.as_deref(),
            run.as_deref(),
            &state_dir,
        ),
    }
}

/// A finished run read back: the matrix, what each phase came to, and what
/// the sweep found of it. It needs no document and no plugin, only the run
/// directory `lab run` wrote.
fn report(
    run_dir: Option<&Path>,
    lab: Option<&str>,
    run: Option<&str>,
    state_dir: &Path,
) -> Result<(), Failure> {
    let dir = match run_dir {
        Some(dir) => dir.to_path_buf(),
        None => {
            let lab = lab.ok_or_else(|| {
                Failure::Message(format!(
                    "name the run directory, or the lab whose run to read with --lab; \
                     a run's results are in {}/lab/<lab>/<run>",
                    state_dir.display()
                ))
            })?;
            let base = state_dir.join("lab").join(lab);
            match run {
                Some(id) => base.join(id),
                None => {
                    let last: Option<serde_json::Value> =
                        std::fs::read(base.join(meridian_test::LAST_RUN_FILE))
                            .ok()
                            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
                    let id = last
                        .as_ref()
                        .and_then(|l| l["run"].as_str())
                        .ok_or_else(|| {
                            Failure::Message(format!(
                                "{}: no run is recorded there: name one with --run, or run the \
                                 lab first",
                                base.display()
                            ))
                        })?;
                    base.join(id)
                }
            }
        }
    };
    let report = crate::lab_report::read(&dir).map_err(Failure::Message)?;
    if json_output() {
        emit(report.ok(), crate::lab_report::report_fields(&report));
    } else {
        out!("{}", crate::lab_report::markdown(&report));
    }
    if report.ok() {
        Ok(())
    } else {
        Err(Failure::Reported)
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
        endpoints: Vec::new(),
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
        "lab {}: run {run}, {}, {} at a time",
        lab.name,
        count(cells.len(), "cell"),
        lab.concurrency,
    );
    let results = meridian_test::run_lab(&lab, &tests, &cells, &runner, &run);
    let reruns = rerun_failed(&lab, &tests, &cells, &results, &runner, &run);
    // The run is over: whatever a cell left is a leak, destroyed now and
    // failing the run, unless `--keep` asked for it to stay.
    let swept = if keep {
        Vec::new()
    } else {
        meridian_test::sweep_run(state_dir, &lab.name, &run, &registry)
    };
    if let Err(e) = registry.close() {
        eprintln!("warning: {e}");
    }
    // A cell that failed and passed when rerun is flaky: counted on its own,
    // and not a failure of the run.
    let settled = |r: &CellResult| -> &str {
        match reruns.get(&r.cell.number) {
            Some(again) if again.status == Status::Passed && r.result.status != Status::Passed => {
                "flaky"
            }
            _ => r.result.status.as_str(),
        }
    };
    let passed = results.iter().filter(|r| settled(r) == "passed").count();
    let flaky = results.iter().filter(|r| settled(r) == "flaky").count();
    let failed = results.iter().filter(|r| settled(r) == "failed").count();
    let errors = results.iter().filter(|r| settled(r) == "error").count();
    let left_up = swept
        .iter()
        .filter(|s| matches!(s.outcome, SweepOutcome::Failed(_)))
        .count();
    let ok = failed == 0 && errors == 0 && swept.is_empty();
    remember(state_dir, &lab, &run, &results, settled);
    keep_results(state_dir, &lab, &run, &results, &reruns);
    for problem in crate::lab_report::record_swept(state_dir, &swept) {
        eprintln!("warning: {problem}");
    }
    let mut junit_problem = None;
    if let Some(path) = junit {
        match std::fs::write(path, junit_of(&lab.path, &results, &reruns)) {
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
                    results
                        .iter()
                        .map(|r| cell_json(r, reruns.get(&r.cell.number)))
                        .collect::<Vec<_>>()
                        .into(),
                ),
                (
                    "summary",
                    serde_json::json!({
                        "cells": results.len(),
                        "passed": passed,
                        "failed": failed,
                        "errors": errors,
                        "flaky": flaky,
                        "leaks": swept.len(),
                        "leftUp": left_up,
                    }),
                ),
                (
                    "swept",
                    swept.iter().map(swept_json).collect::<Vec<_>>().into(),
                ),
            ]),
        );
    } else {
        outln!("{} ({}, run {run})", lab.path.display(), lab.name);
        for r in &results {
            print_case(&r.cell.name, &r.result);
            if settled(r) == "flaky" {
                outln!("  flaky {}{}", r.cell.name, FLAKY_WHY);
            }
        }
        let mut line = format!("{}: {passed} passed", count(results.len(), "cell"));
        if failed > 0 {
            line.push_str(&format!(", {failed} failed"));
        }
        if errors > 0 {
            line.push_str(&format!(", {errors} could not run"));
        }
        if flaky > 0 {
            line.push_str(&format!(", {flaky} flaky"));
        }
        outln!("{line}");
        if !swept.is_empty() {
            for s in &swept {
                print_swept(s);
            }
            outln!(
                "swept: {} a cell left: {} destroyed, {left_up} still up",
                count(swept.len(), "environment"),
                swept.len() - left_up
            );
        }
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

/// The run as JUnit, a suite per cell. A flaky cell is written as its second
/// attempt, which passed, so a test-report action agrees with the exit code.
fn junit_of(
    lab: &Path,
    results: &[CellResult],
    reruns: &std::collections::BTreeMap<usize, CaseResult>,
) -> String {
    let suites: Vec<FileResult> = results
        .iter()
        .map(|r| {
            let case = match reruns.get(&r.cell.number) {
                Some(again) if again.status == Status::Passed => again.clone(),
                _ => r.result.clone(),
            };
            FileResult {
                path: lab.to_path_buf(),
                name: r.cell.name.clone(),
                cases: vec![case],
            }
        })
        .collect();
    meridian_test::junit(&suites)
}

fn cell_json(r: &CellResult, rerun: Option<&CaseResult>) -> serde_json::Value {
    let mut json = case_json(&r.result);
    if let Some(map) = json.as_object_mut() {
        map.insert("cell".to_owned(), r.cell.number.into());
        map.insert("name".to_owned(), r.cell.name.clone().into());
        map.insert(
            "values".to_owned(),
            serde_json::to_value(&r.cell.values).unwrap_or_default(),
        );
        map.insert(
            "rerun".to_owned(),
            match rerun {
                None => serde_json::Value::Null,
                Some(again) => serde_json::json!({
                    "status": again.status.as_str(),
                    "millis": again.millis as u64,
                    "failures": again.failures,
                }),
            },
        );
    }
    json
}

/// A cell that failed is run once more, so a flake is told apart from a
/// failure: the second results, by cell number. An empty map when nothing
/// failed. A cell whose directory is still there (`--keep`, or its destroy
/// did not finish) is not rerun: its environment is still up, and a second
/// attempt would only report that.
fn rerun_failed(
    lab: &LabFile,
    tests: &[TestFile],
    cells: &[meridian_test::Cell],
    results: &[CellResult],
    runner: &Runner<'_>,
    run: &str,
) -> std::collections::BTreeMap<usize, CaseResult> {
    let base = runner.state_dir.join("lab").join(&lab.name).join(run);
    let mut again: Vec<meridian_test::Cell> = Vec::new();
    for (cell, r) in cells.iter().zip(results) {
        if !matches!(r.result.status, Status::Failed | Status::Error) {
            continue;
        }
        if runner.keep {
            eprintln!("not rerunning {}: --keep keeps its environment", cell.name);
        } else if meridian_test::cell_dir(&base, tests, cell).exists() {
            eprintln!(
                "not rerunning {}: its environment was not destroyed; `meridian lab sweep` removes it",
                cell.name
            );
        } else {
            again.push(cell.clone());
        }
    }
    if again.is_empty() {
        return Default::default();
    }
    eprintln!(
        "rerunning {} once, so a flake is not reported as a failure",
        count(again.len(), "cell")
    );
    meridian_test::run_lab(lab, tests, &again, runner, run)
        .into_iter()
        .map(|r| (r.cell.number, r.result))
        .collect()
}

/// Keeps the run's results in its own directory, for `meridian lab report`.
/// A problem writing them is a warning: the run itself is reported.
fn keep_results(
    state_dir: &Path,
    lab: &LabFile,
    run: &str,
    results: &[CellResult],
    reruns: &std::collections::BTreeMap<usize, CaseResult>,
) {
    let dir = state_dir.join("lab").join(&lab.name).join(run);
    let report = crate::lab_report::Report {
        lab: lab.name.clone(),
        run: run.to_owned(),
        cells: results
            .iter()
            .map(|r| crate::lab_report::cell_of(&r.cell, &r.result, reruns.get(&r.cell.number)))
            .collect(),
        swept: Vec::new(),
    };
    match crate::lab_report::write(&dir, &report) {
        Ok(_) => eprintln!(
            "report: `meridian lab report {}` reads this run back",
            dir.display()
        ),
        Err(e) => eprintln!(
            "warning: cannot keep this run's results in {}: {e}",
            dir.display()
        ),
    }
}

/// Keeps how each cell of this run ended, after its rerun (`flaky` for one
/// that passed on the second attempt), for `meridian lab list`. A problem
/// writing it is a warning: the run itself is reported.
fn remember<'a>(
    state_dir: &Path,
    lab: &LabFile,
    run: &str,
    results: &'a [CellResult],
    settled: impl Fn(&'a CellResult) -> &'a str,
) {
    let dir = state_dir.join("lab").join(&lab.name);
    let record = serde_json::json!({
        "run": run,
        "cells": results.iter().map(|r| serde_json::json!({
            "name": r.cell.name,
            "status": settled(r),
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
fn scope(
    providers: &[String],
    regions: &[String],
    all_regions: bool,
    projects: &[String],
    runs: &[String],
) -> Result<Scope, Failure> {
    if let Some(empty) = runs.iter().find(|run| run.trim().is_empty()) {
        return Err(Failure::Usage(format!(
            "--run {empty:?}: name a lab run id, as `lab list` or the run's tags show it"
        )));
    }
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
        projects: projects.to_vec(),
        runs: runs.to_vec(),
    };
    for name in providers {
        let provider = Provider::parse(name).ok_or_else(|| {
            Failure::Usage(format!(
                "--provider {name}: name aws, azure or gcp, the clouds a sweep by tag can ask"
            ))
        })?;
        if !scope.providers.contains(&provider) {
            scope.providers.push(provider);
        }
    }
    // `--all-regions` widens one cloud's own default; Azure is asked by
    // subscription and Google Cloud by project, so the flag means nothing
    // there.
    if all_regions && !scope.providers.contains(&Provider::Aws) {
        return Err(Failure::Usage(
            "--all-regions asks every AWS region, so name --provider aws as well: Azure is \
             asked by subscription and Google Cloud by project, which have no regions to widen"
                .to_owned(),
        ));
    }
    if !projects.is_empty() && !scope.providers.contains(&Provider::Gcp) {
        return Err(Failure::Usage(
            "--project names Google Cloud projects, so name --provider gcp as well".to_owned(),
        ));
    }
    Ok(scope)
}

/// One environment a sweep found, as `lab sweep` and `lab run` print it.
fn swept_json(s: &meridian_test::Swept) -> serde_json::Value {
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
}

fn print_swept(s: &meridian_test::Swept) {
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

fn sweep(
    older_than: Option<Duration>,
    by_tag: Option<Scope>,
    plugins: &PluginDirs,
    state_dir: &Path,
) -> Result<(), Failure> {
    let registry = registry(plugins)?;
    let swept = meridian_test::sweep(state_dir, &registry, older_than);
    for problem in crate::lab_report::record_swept(state_dir, &swept) {
        eprintln!("warning: {problem}");
    }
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
                swept.iter().map(swept_json).collect::<Vec<_>>().into(),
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
            object.insert(
                "runsUnmatched".to_owned(),
                discovery.runs_unmatched.clone().into(),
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
            print_swept(s);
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
            for run in &discovery.runs_unmatched {
                outln!(
                    "no match   --run {run}: no resource carries this run's tag; give the lab run \
                     id `lab list` shows, not a cell's"
                );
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

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_test::PhaseResult;

    fn case(status: Status) -> CaseResult {
        CaseResult {
            name: "network".to_owned(),
            run: Run::Lifecycle,
            status,
            failures: if status == Status::Passed {
                Vec::new()
            } else {
                vec!["verify: the address did not answer".to_owned()]
            },
            stages: Vec::new(),
            run_id: "l0000beef-1".to_owned(),
            phases: vec![PhaseResult {
                name: "verify",
                status,
                failures: Vec::new(),
                millis: 1,
            }],
            endpoints: Vec::new(),
            millis: 1,
        }
    }

    /// A flaky cell is written as the attempt that passed, so a test-report
    /// action reading the JUnit agrees with the run's exit code; a cell that
    /// failed twice stays a failure.
    #[test]
    fn junit_writes_a_flaky_cell_as_its_passing_rerun() {
        let lab = Path::new("nightly.lab.yaml");
        let cell = |number: usize| meridian_test::Cell {
            number,
            test: 0,
            case: 0,
            values: Default::default(),
            name: format!("site: network [{number}]"),
        };
        let results = vec![
            CellResult {
                cell: cell(1),
                result: case(Status::Failed),
            },
            CellResult {
                cell: cell(2),
                result: case(Status::Failed),
            },
        ];
        let reruns = [(1, case(Status::Passed)), (2, case(Status::Failed))]
            .into_iter()
            .collect();
        let xml = junit_of(lab, &results, &reruns);
        assert!(
            xml.contains("tests=\"2\" failures=\"1\" errors=\"0\""),
            "{xml}"
        );
        let flaky = xml
            .split("<testsuite name=\"site: network [1]\"")
            .nth(1)
            .and_then(|rest| rest.split("</testsuite>").next())
            .unwrap();
        assert!(!flaky.contains("<failure"), "{xml}");
    }
}
