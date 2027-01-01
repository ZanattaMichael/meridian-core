//! The commands that run or read a run: `compile`, `plan`, `apply`, `drift`,
//! `rollback`, `status`, `runs`, `events`, `report` and `unlock`.

use crate::*;
use std::collections::BTreeSet;

/// What a command adds to the workflow it runs.
#[derive(Default)]
pub(crate) struct How<'a> {
    /// `compile --out`
    pub(crate) out: Option<&'a Path>,
    /// `apply --resume`
    pub(crate) resume: Option<&'a str>,
    /// `apply --on-failure rollback`
    pub(crate) rollback_on_failure: bool,
    /// `rollback --run`
    pub(crate) rollback_of: Option<&'a str>,
    /// `plan --detailed-exitcode`
    pub(crate) detailed_exitcode: bool,
    /// `plan --out`
    pub(crate) plan_out: Option<&'a Path>,
    /// `apply --plan`
    pub(crate) from_plan: Option<&'a Path>,
    /// `apply --plan --accept-unknown`
    pub(crate) accept_unknown: bool,
    /// `plan --destroy`
    pub(crate) destroy: bool,
    /// `destroy --yes`
    pub(crate) confirmed: bool,
    /// `plan --endpoint/--resource/--exact` and `apply`'s
    pub(crate) narrow: Option<&'a meridian_sdk::Narrowing>,
    /// `apply --keep-unassigned` and `plan`'s
    pub(crate) keep_unassigned: bool,
}

/// What `apply --plan` is given, against what the plan was taken with: a
/// thing left out on the command line is the plan's, and one given must be
/// the plan's, so the apply is of the plan and not of something like it.
fn from_the_plan<T: Clone + PartialEq>(
    what: &str,
    given: &[T],
    planned: &[T],
    show: impl Fn(&T) -> String,
) -> Result<Vec<T>, Failure> {
    if given.is_empty() {
        return Ok(planned.to_vec());
    }
    if given != planned {
        let list = |items: &[T]| items.iter().map(&show).collect::<Vec<_>>().join(" ");
        return Err(Failure::Message(format!(
            "the plan was taken with {what} `{}`, and this apply names `{}`; give the plan's, \
             or leave {what} out to take it from the plan",
            list(planned),
            list(given)
        )));
    }
    Ok(given.to_vec())
}

pub(crate) fn orchestrate(workflow: &Workflow, mode: Mode, how: &How<'_>) -> Result<(), Failure> {
    let (out, resume) = (how.out, how.resume);
    if workflow.events.is_some() && json_output() {
        // Both want standard output for themselves.
        return Err(Failure::Message(
            "--events json writes every event to standard output, where --output json writes \
             the result; use one of them, or --report json=FILE for the run as a file"
                .to_owned(),
        ));
    }
    // What is run: the command line's, or with `apply --plan` the plan's
    // where the command line left it out.
    let mut plan_file = match how.from_plan {
        None => None,
        Some(path) => Some(PlanFile::read(path).map_err(Failure::Message)?),
    };
    // Which data files are not what the plan was taken with. This never
    // refuses the apply: it only names the file when a stage then fails
    // with `plan-differs`.
    if let Some(plan) = plan_file.as_mut() {
        plan.changed_data = plan
            .asked
            .data
            .iter()
            .zip(&plan.asked.data_hashes)
            .filter(|(path, hash)| {
                std::fs::read(path).map_or(true, |bytes| file_hash(&bytes) != **hash)
            })
            .map(|(path, _)| path.clone())
            .collect();
    }
    let planned = plan_file.as_ref().map(|plan| &plan.asked);
    let path_text = |path: &PathBuf| path.display().to_string();
    // `meridian` is Meridian's own key in the data; the run id is carried
    // there as one more --set, so a saved plan holds it too.
    let reserved = meridian_ir::RESERVED_DATA_KEY;
    if let Some(set) = workflow.set.iter().find(|set| {
        let key = set.split('=').next().unwrap_or("");
        key == reserved || key.starts_with(&format!("{reserved}."))
    }) {
        return Err(Failure::Message(format!(
            "--set {set}: data.{reserved} is Meridian's own; give the run id with --run-id"
        )));
    }
    let mut given_sets = workflow.set.clone();
    if let Some(id) = &workflow.run_id {
        meridian_ir::check_run_id(id).map_err(|e| Failure::Message(format!("--run-id: {e}")))?;
        given_sets.push(format!("{reserved}.run.id={id:?}"));
    }
    // Parameters are carried the same way, so a saved plan holds them.
    let given_params = parameter_sets(&workflow.param, &workflow.param_file)?;
    given_sets.extend(given_params.sets.iter().cloned());
    // A directory stands for the documents in it, so a plan records the
    // files themselves and an apply of the same directory matches it.
    let given_files = document_files(&workflow.files)?;
    let (files, data_files, sets, selectors) = match planned {
        None => (
            given_files,
            workflow.data.clone(),
            given_sets,
            workflow.selector.clone(),
        ),
        Some(asked) => (
            from_the_plan(
                "the documents",
                &given_files,
                &asked.files.iter().map(PathBuf::from).collect::<Vec<_>>(),
                path_text,
            )?,
            from_the_plan(
                "--data",
                &workflow.data,
                &asked.data.iter().map(PathBuf::from).collect::<Vec<_>>(),
                path_text,
            )?,
            from_the_plan("--set", &given_sets, &asked.set, String::clone)?,
            if workflow.selector.is_empty() && !asked.selector.is_empty() {
                vec![asked.selector.clone()]
            } else {
                workflow.selector.clone()
            },
        ),
    };
    if files.is_empty() {
        return Err(Failure::Usage(format!(
            "the following required arguments were not provided:\n  <FILES>...\n\nUsage: \
             meridian {} <FILES>...{}",
            mode.as_str(),
            if mode == Mode::Apply {
                "\n\nWith `apply --plan FILE`, the documents may be left out and are taken from \
                 the plan"
            } else {
                ""
            }
        )));
    }
    let mut bundle = load(&files, &workflow.state.state_dir, mode == Mode::Destroy)?;
    // A configuration management document's teardown is stored beside it by
    // `apply`, so a user can adjust it before a destroy runs it (decision
    // 0062). `plan` writes nothing. It is computed once the data is read,
    // from the resources the run's conditions keep (decision 0074).
    let teardowns = match mode {
        Mode::Apply => Some(TeardownUse::Write),
        Mode::Plan if how.destroy => Some(TeardownUse::Preview),
        Mode::Destroy => Some(TeardownUse::Destroy {
            confirmed: how.confirmed,
        }),
        _ => None,
    };
    let mut selector = Selector::all();
    for text in &selectors {
        selector = selector.and(Selector::parse(text).map_err(Failure::Message)?);
    }
    if let Some(asked) = planned {
        if selector.to_string() != asked.selector {
            return Err(Failure::Message(format!(
                "the plan was taken with the selector `{}`, and this apply selects `{selector}`; \
                 give the plan's, or leave -l out to take it from the plan",
                asked.selector
            )));
        }
    }
    let data_document = read_data_sources(
        find_data_document(&files, &workflow.state.state_dir)?,
        &workflow.state.plugins,
    )?;
    // With documents on endpoints, the run's own data leaves out the layers
    // that read an endpoint; each instance resolves them for its own.
    let on_endpoints = bundle
        .documents
        .iter()
        .any(|d| matches!(d, meridian_ir::Document::ResourceSet(rs) if rs.spec.instance.is_some()));
    let run_document = match &data_document {
        Some((file, doc)) if on_endpoints => Some((file.clone(), doc.without_endpoint_layers())),
        other => other.clone(),
    };
    let data = run_data(
        run_document.as_ref(),
        &data_files,
        &sets,
        &workflow.state.state_dir,
        Some("give the run id with --run-id"),
    )?;
    instance_data(
        &mut bundle,
        data_document.as_ref(),
        &data_files,
        &sets,
        &workflow.state.state_dir,
        Some("give the run id with --run-id"),
    )?;
    let unassigned = assigned(&mut bundle, &data)?;
    check_parameters(&bundle, &given_params)?;
    if selected(&bundle, &selector, &data) == 0 {
        // Doing nothing and reporting success would read as "all applied".
        return Err(Failure::Message(format!(
            "no document's labels match the selector {selector}"
        )));
    }
    // An instance the data no longer assigns is destroyed by the apply,
    // with the teardown stored when it was applied (decision 0115). It is
    // read before this apply stores the new one. A plan says what would go.
    // `apply --plan` carries out the plan and nothing else, so it leaves
    // them, as `--keep-unassigned` does.
    let mut unassigned = match mode {
        Mode::Apply | Mode::Plan
            if !how.keep_unassigned
                && !how.destroy
                && how.from_plan.is_none()
                && !unassigned.is_empty() =>
        {
            let mut gone = meridian_ir::Bundle::new(unassigned);
            gone.definitions = bundle.definitions.clone();
            gone.composites = bundle.composites.clone();
            let use_ = if mode == Mode::Apply {
                TeardownUse::Destroy {
                    confirmed: how.confirmed,
                }
            } else {
                TeardownUse::Preview
            };
            attach_teardowns(&mut gone, &files, &data, use_)?;
            Some(gone)
        }
        _ => None,
    };
    if let Some(teardowns) = teardowns {
        attach_teardowns(&mut bundle, &files, &data, teardowns)?;
    }
    // Where the reports go and who is sent the events are settled before
    // anything runs, so a misspelt format cannot cost a finished apply its
    // report.
    let reports = workflow
        .report
        .iter()
        .map(|text| parse_report(text))
        .collect::<Result<Vec<_>, _>>()
        .map_err(Failure::Message)?;
    let sinks = sink::specs(
        &workflow.sink,
        &workflow.sink_config,
        &plugin_dirs(&workflow.state.plugins),
    )
    .map_err(Failure::Message)?;
    // A `command` sink runs the program its own setting names, which the
    // operator typed; a named sink is a program found in a plugin directory.
    for spec in sinks.iter().filter(|s| s.name != "command") {
        check_helper(&workflow.state.plugins, "the notify sink", &spec.program)?;
    }
    // What was typed, for the record: the files and the selection. Backend
    // settings are left out, because one of them can be a credential.
    let mut command = vec![mode.as_str().to_owned()];
    command.extend(files.iter().map(|f| f.display().to_string()));
    for text in &selectors {
        command.push(format!("-l {text}"));
    }
    if let Some(path) = how.plan_out {
        command.push(format!("--out {}", path.display()));
    }
    if let Some(path) = how.from_plan {
        command.push(format!("--plan {}", path.display()));
    }
    if how.accept_unknown {
        command.push("--accept-unknown".to_owned());
    }
    match resume {
        None => {}
        Some("last") => command.push("--resume".to_owned()),
        Some(run) => command.push(format!("--resume={run}")),
    }
    if how.rollback_on_failure {
        command.push("--on-failure rollback".to_owned());
    }
    if workflow.tool_debug > 0 {
        command.push(format!("--tool-debug={}", workflow.tool_debug));
        for step in &workflow.tool_debug_step {
            command.push(format!("--tool-debug-step {step}"));
        }
    }
    if how.destroy {
        command.push("--destroy".to_owned());
    }
    if let Some(limit) = workflow.stage_timeout {
        command.push(format!("--stage-timeout {}", describe_duration(limit)));
    }
    for path in &workflow.policy {
        command.push(format!("--policy {}", path.display()));
    }
    let policy = if workflow.policy.is_empty() {
        None
    } else if !matches!(mode, Mode::Plan | Mode::Apply) || how.destroy {
        // Saying nothing would read as "checked".
        return Err(Failure::Message(format!(
            "--policy is checked by plan and apply, and {} asks no policy; remove it",
            if how.destroy {
                "plan --destroy"
            } else {
                mode.as_str()
            }
        )));
    } else {
        let policy = Policy::find(
            &workflow.policy_engine,
            &plugin_dirs(&workflow.state.plugins),
            workflow.policy.clone(),
        )
        .map_err(Failure::Message)?;
        check_helper(
            &workflow.state.plugins,
            "the policy engine",
            &policy.program,
        )?;
        Some(policy)
    };
    let (analyzers, baseline) = analyzers(workflow, mode, &mut command)?;
    let options = Options {
        data,
        analyzers,
        fail_on: workflow.fail_on,
        baseline,
        // Compiling keeps no record, so it needs no backend to be there.
        backend: match mode {
            Mode::Compile | Mode::Inspect => None,
            Mode::Plan | Mode::Apply | Mode::Drift | Mode::Rollback | Mode::Destroy => {
                Some(backend(&workflow.state)?)
            }
        },
        lock_timeout: workflow.lock_timeout,
        resume: resume.map(|run| match run {
            "last" => Resume::Last,
            id => Resume::Run(id.to_owned()),
        }),
        command: command.join(" "),
        keep_runs: workflow.keep_runs,
        on_failure: if how.rollback_on_failure {
            OnFailure::Rollback
        } else {
            OnFailure::Stop
        },
        rollback_of: match how.rollback_of {
            None => Resume::Last,
            Some(id) => Resume::Run(id.to_owned()),
        },
        policy,
        save_plan: how.plan_out.is_some(),
        from_plan: plan_file.as_ref().map(|plan| Arc::new(plan.clone())),
        accept_unknown: how.accept_unknown,
        destroy: how.destroy,
        strict_secrets: workflow.strict_secrets,
        tool_debug: workflow.tool_debug,
        tool_debug_steps: workflow.tool_debug_step.clone(),
        // Compiling drives no tool, so there is nothing to interrupt but the
        // process itself, which Ctrl-C does as it always did.
        stop: Stop {
            when: (mode != Mode::Compile).then(interrupt::install),
            after: workflow.stage_timeout,
            ..Stop::default()
        },
        narrow: how.narrow.cloned(),
        ..Options::new(&workflow.state.state_dir)
    };
    let registry = registry(&workflow.state.plugins)?;
    check_requirements(&bundle, &selector, &options.data, &registry)?;
    // Of the unassigned instances, only those applied before have anything
    // to destroy.
    if let Some(gone) = unassigned.as_mut() {
        let state =
            meridian_orchestrator::RunState::read(options.store().as_ref()).unwrap_or_default();
        gone.documents.retain(|d| {
            state
                .get(&meridian_orchestrator::StageId {
                    kind: meridian_orchestrator::StageKind::ResourceSet,
                    name: d.name().to_owned(),
                })
                .is_some()
                && selector.matches(&d.labels().clone())
        });
        for d in &gone.documents {
            let what = if mode == Mode::Apply {
                "this apply destroys"
            } else {
                "an apply would destroy"
            };
            eprintln!(
                "note: {}: its endpoint's data no longer assigns it; {what} what it applied \
                 (--keep-unassigned leaves it)",
                d.name()
            );
        }
        if mode != Mode::Apply || gone.documents.is_empty() {
            unassigned = None;
        }
    }
    if mode == Mode::Destroy && !how.confirmed {
        confirm_destroy(&bundle, &selector, &options.data, &files)?;
    }
    if mode == Mode::Apply && !how.confirmed {
        confirm_adopt(&bundle, &selector, &options, &registry, &files)?;
    }
    let mut printer = Printer {
        mode,
        out,
        events: workflow.events.is_some(),
        json: json_output(),
        seen: Vec::new(),
        sinks: Dispatcher::start(sinks, workflow.sink_timeout).map_err(Failure::Message)?,
    };
    // Each step's tool output is kept, masked, on this machine; a compile
    // runs no tool and keeps no record.
    let (report, log_warnings) = if mode == Mode::Compile || workflow.no_logs {
        let report = run_selected(&bundle, &registry, mode, &options, &selector, &mut printer);
        (report, Vec::new())
    } else {
        let mut keeper = Keeper::new(&mut printer, &workflow.state.state_dir, workflow.log_limit);
        let mut report = run_selected(&bundle, &registry, mode, &options, &selector, &mut keeper);
        // Once the apply did all it was asked, what the data no longer
        // assigns is destroyed, as part of the same run's result.
        if let Some(gone) = unassigned.as_ref().filter(|_| report.succeeded()) {
            let removed = run_selected(
                gone,
                &registry,
                Mode::Destroy,
                &options,
                &selector,
                &mut keeper,
            );
            report.stages.extend(removed.stages);
            report.warnings.extend(removed.warnings);
            if report.refused.is_none() {
                report.refused = removed.refused;
            }
        }
        let warnings = keeper.close();
        (report, warnings)
    };
    for warning in &log_warnings {
        eprintln!("warning: {warning}");
    }
    // The sinks are closed and the reports written whatever the run did: a
    // failed run is the one most worth hearing about.
    let mut sink_failed = false;
    for delivery in printer.sinks.finish() {
        if let Some(problem) = delivery.problem() {
            if delivery.required {
                sink_failed = true;
                eprintln!("error: {problem}");
            } else {
                eprintln!("warning: {problem}");
            }
        }
    }
    if !printer.seen.is_empty() {
        let mut folded = Report::from_events(&printer.seen);
        if let Some(backend) = &options.backend {
            if let Ok(Some(record)) = record::load_run(backend.as_ref(), &report.run_id) {
                folded = folded.with_record(&record);
            }
        }
        for (format, path) in &reports {
            match write_report(&folded, *format, path) {
                Ok(()) => eprintln!("report: wrote {} to {}", format.as_str(), path.display()),
                Err(why) => eprintln!("warning: {why}"),
            }
        }
        // The pipeline engine, where there is one, is shown the same report
        // as its job summary, and each failed step as an annotation at its
        // document.
        if engine().is_some() {
            annotate(&meridian_report::engine::problems(
                &folded,
                &positions(&bundle),
            ));
            let kept_in = options
                .backend
                .as_ref()
                .map(|backend| backend.describe())
                .unwrap_or_default();
            summarise(&meridian_report::engine::run_summary(&folded, &kept_in));
        }
    }
    // A plugin that will not exit is worth a warning, not a failed run.
    if let Err(e) = registry.close() {
        eprintln!("warning: {e}");
    }
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    // The plan is written once the run is over and every stage planned; a
    // plan with a failed stage is nothing anyone can apply, and saying so
    // beats a file that looks like one.
    let mut plan_about = None;
    let mut plan_failed = false;
    if let Some(path) = how.plan_out {
        if report.refused.is_none() {
            let written = options
                .backend
                .as_ref()
                .ok_or_else(|| "a plan keeps a record".to_owned())
                .and_then(|backend| RunState::read(backend.as_ref()))
                .and_then(|state| {
                    PlanFile::from_report(
                        &report,
                        &state,
                        Asked {
                            files: files.iter().map(|f| f.display().to_string()).collect(),
                            data: data_files.iter().map(|f| f.display().to_string()).collect(),
                            data_hashes: data_files
                                .iter()
                                .map(|f| {
                                    std::fs::read(f).map(|b| file_hash(&b)).unwrap_or_default()
                                })
                                .collect(),
                            set: sets.clone(),
                            selector: selector.to_string(),
                            command: options.command.clone(),
                        },
                    )
                })
                .and_then(|plan| plan.write(path).map(|()| plan));
            match written {
                Ok(plan) => {
                    eprintln!("plan: wrote {}", path.display());
                    plan_about = Some(PlanAbout {
                        file: path.to_path_buf(),
                        run: String::new(),
                        has_changes: plan.has_changes(),
                    });
                }
                Err(why) => {
                    eprintln!("error: the plan was not saved: {why}");
                    plan_failed = true;
                }
            }
        }
    }
    if let Some(plan) = &plan_file {
        plan_about = Some(PlanAbout {
            file: how.from_plan.map(Path::to_path_buf).unwrap_or_default(),
            run: plan.run.clone(),
            has_changes: plan.has_changes(),
        });
    }
    // The one object a machine reads, whatever the run did; the lines that
    // follow are for the person reading standard error.
    if json_output() {
        let ok = report.refused.is_none() && report.succeeded() && !sink_failed && !plan_failed;
        emit(ok, output::run(&report, mode, out, plan_about.as_ref()));
    }
    if let Some(refusal) = &report.refused {
        if json_output() {
            eprintln!("error: {refusal}");
            report_refusal(&refusal.to_string());
            return Err(Failure::Reported);
        }
        return Err(Failure::Message(refusal.to_string()));
    }
    if mode == Mode::Drift {
        let drifted = report
            .stages
            .iter()
            .filter(|s| matches!(s.outcome, Outcome::Drift(Drift::Drifted(_))))
            .count();
        let line = format!(
            "drift: {drifted} of {} drifted",
            count(report.stages.len(), "stage")
        );
        if workflow.events.is_some() || json_output() {
            eprintln!("{line}");
        } else {
            outln!("{line}");
        }
    }
    if !report.succeeded() {
        let failed: Vec<&StageReport> = report
            .stages
            .iter()
            .filter(|s| matches!(s.outcome, Outcome::Failed(_)))
            .collect();
        let denied = !failed.is_empty()
            && failed
                .iter()
                .all(|s| s.reason == Some(Reason::PolicyDenied));
        let applied = report
            .stages
            .iter()
            .any(|s| matches!(s.outcome, Outcome::Applied { .. }));
        // A line that can be pasted: the same documents and selection.
        let files: Vec<String> = workflow
            .files
            .iter()
            .map(|f| f.display().to_string())
            .collect();
        let selectors: Vec<String> = workflow
            .selector
            .iter()
            .map(|text| format!(" -l {text}"))
            .collect();
        if report.interrupted() {
            if mode == Mode::Apply {
                eprintln!(
                    "run {} was interrupted. `meridian apply --resume {}{}` continues from the \
                     stage that was stopped",
                    report.run_id,
                    files.join(" "),
                    selectors.join("")
                );
            } else {
                eprintln!("run {} was interrupted", report.run_id);
            }
            return Err(Failure::Interrupted);
        }
        if denied && mode == Mode::Apply && !applied {
            eprintln!(
                "run {} was stopped by its policy before anything was applied",
                report.run_id
            );
        } else if mode == Mode::Apply && how.from_plan.is_some() {
            eprintln!(
                "run {} failed. A saved plan is applied whole: take a new plan with \
                 `meridian plan --out` and apply that",
                report.run_id
            );
        } else if mode == Mode::Apply && report.rollbacks.is_empty() {
            eprintln!(
                "run {} failed. Once the cause is fixed, `meridian apply --resume {}{}` \
                 continues from the stage that failed",
                report.run_id,
                files.join(" "),
                selectors.join("")
            );
        }
        return Err(Failure::Reported);
    }
    if report.drifted() {
        return Err(Failure::Drifted);
    }
    if sink_failed {
        return Err(Failure::Reported);
    }
    if plan_failed {
        return Err(Failure::Reported);
    }
    if how.detailed_exitcode && report.stages.iter().any(stage_has_changes) {
        return Err(Failure::Changes);
    }
    Ok(())
}

/// Asks the person at the terminal before anything is destroyed. Without a
/// terminal to ask, `--yes` is the only answer.
fn confirm_destroy(
    bundle: &meridian_ir::Bundle,
    selector: &Selector,
    data: &meridian_sdk::Data,
    files: &[PathBuf],
) -> Result<(), Failure> {
    use std::io::{BufRead, IsTerminal, Write};
    let again = || {
        let files: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
        files.join(" ")
    };
    if json_output() || !std::io::stdin().is_terminal() {
        return Err(Failure::Message(format!(
            "destroy asks before it removes anything, and there is no terminal to ask; \
             `meridian plan --destroy {0}` shows what would go, and `meridian destroy --yes \
             {0}` destroys it",
            again()
        )));
    }
    let count = selected(bundle, selector, data);
    eprint!(
        "This removes what the tools of {} made, last first. `meridian plan --destroy {}` \
         shows what would go.\nType yes to destroy: ",
        count_of(count, "document"),
        again()
    );
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|e| Failure::Message(format!("reading the answer: {e}")))?;
    if answer.trim() != "yes" {
        return Err(Failure::Message("nothing was destroyed".to_owned()));
    }
    Ok(())
}

/// Asks the person at the terminal before an apply takes over what exists by
/// replacing it: a resource the plan reports as `adopt` (a document's
/// `adopt: replace`). The removal is destructive, so, as `destroy` does, an
/// apply asks first. Only what the plan would really take over asks: after
/// the first apply nothing is left to adopt, so a later apply of the same
/// document is not asked again. Without a terminal to ask, `--yes` is the
/// only answer.
fn confirm_adopt(
    bundle: &meridian_ir::Bundle,
    selector: &Selector,
    options: &Options,
    registry: &Registry,
    files: &[PathBuf],
) -> Result<(), Failure> {
    // A document that declares no `adopt: replace` takes nothing over, so
    // there is nothing to preview and nothing to ask: the common apply does
    // not pay for a plan.
    if replacing_resources(bundle, selector, &options.data).is_empty() {
        return Ok(());
    }
    // What the plan reports, not what the document declares: an adoption
    // left on a document that is already in place does nothing, and must
    // not ask. A preview that did not run to the end cannot say there is
    // nothing to take over, so the document's own declaration is the safe
    // answer — but only for the stage it could not reach. A stage the
    // preview did reach `Planned` reports what it would take over, even
    // when that is nothing (its `adopt: replace` is already in place), and
    // must not be named from its declaration: that would list a container
    // the apply will not touch. So the two are joined: the plan's own
    // adoptions, and the declaration of the replacing stages the plan did
    // not reach (deferred, unrun, failed, or a plan that refused part way —
    // a resource set on an infrastructure document that has not been
    // applied: it holds a declared `adopt: replace`, yet reports no
    // `adopt` change, so without the fallback the apply would remove its
    // container unasked).
    let plan = run_selected(bundle, registry, Mode::Plan, options, selector, &mut Quiet);
    let planned: Vec<StageId> = plan
        .stages
        .iter()
        .filter(|stage| matches!(stage.outcome, Outcome::Planned(_)))
        .map(|stage| stage.id.clone())
        .collect();
    let unreached: Vec<StageId> = stages_replacing(bundle, selector, &options.data)
        .into_iter()
        .filter(|id| !planned.contains(id))
        .collect();
    let mut replacing = adopting(&plan);
    replacing.extend(replacing_resources_of(
        bundle,
        selector,
        &options.data,
        &unreached,
    ));
    replacing.sort();
    replacing.dedup();
    if replacing.is_empty() {
        return Ok(());
    }
    use std::io::{BufRead, IsTerminal, Write};
    let again = || {
        let files: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
        files.join(" ")
    };
    let which = replacing.join(", ");
    if json_output() || !std::io::stdin().is_terminal() {
        return Err(Failure::Message(format!(
            "this apply takes over {which} by removing and making each again, and there is no \
             terminal to ask; `meridian plan {0}` shows what would be replaced, and `meridian \
             apply --yes {0}` confirms it",
            again()
        )));
    }
    eprint!(
        "This apply takes over what exists by replacing it: {which}. `meridian plan {}` shows \
         what would be replaced.\nType yes to apply: ",
        again()
    );
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|e| Failure::Message(format!("reading the answer: {e}")))?;
    if answer.trim() != "yes" {
        return Err(Failure::Message("nothing was applied".to_owned()));
    }
    Ok(())
}

fn count_of(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// The analyzers a run puts every stage through, with their settings, and
/// the findings the project accepts. Settled before anything runs, as the
/// policy is, so that a misspelt name cannot cost a finished apply its
/// check.
fn analyzers(
    workflow: &Workflow,
    mode: Mode,
    command: &mut Vec<String>,
) -> Result<(Vec<Analyzer>, Baseline), Failure> {
    let names: Vec<&str> = workflow
        .analyze
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        if !workflow.analyze_config.is_empty() || workflow.analyze_baseline.is_some() {
            return Err(Failure::Message(
                "--analyze-config and --analyze-baseline go with --analyze, and no analyzer was \
                 named"
                    .to_owned(),
            ));
        }
        return Ok((Vec::new(), Baseline::default()));
    }
    if !matches!(mode, Mode::Compile | Mode::Plan | Mode::Apply) {
        // Saying nothing would read as "analyzed".
        return Err(Failure::Message(format!(
            "--analyze is run by compile, plan and apply, and {} analyzes nothing; remove it",
            mode.as_str()
        )));
    }
    let dirs = plugin_dirs(&workflow.state.plugins);
    let mut analyzers = Vec::new();
    for name in names {
        if analyzers.iter().any(|a: &Analyzer| a.name == name) {
            continue;
        }
        let analyzer = Analyzer::find(name, &dirs).map_err(Failure::Message)?;
        check_helper(&workflow.state.plugins, "the analyzer", &analyzer.program)?;
        analyzers.push(analyzer);
    }
    for text in &workflow.analyze_config {
        let (name, key, value) = Analyzer::parse_setting(text).map_err(Failure::Message)?;
        let Some(analyzer) = analyzers.iter_mut().find(|a| a.name == name) else {
            return Err(Failure::Message(format!(
                "--analyze-config {text}: no analyzer {name:?} was named with --analyze"
            )));
        };
        analyzer.settings.insert(key, value);
    }
    let baseline = match &workflow.analyze_baseline {
        None => Baseline::default(),
        Some(path) => {
            let name = path.display().to_string();
            let raw = std::fs::read(path)
                .map_err(|e| Failure::Message(format!("reading the baseline {name}: {e}")))?;
            let value = meridian_ir::parse_value(&name, &raw)
                .map_err(|e| Failure::Message(e.to_string()))?;
            Baseline::from_value(&value)
                .map_err(|why| Failure::Message(format!("the baseline {name}: {why}")))?
        }
    };
    command.push(format!(
        "--analyze {}",
        analyzers
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(",")
    ));
    if workflow.fail_on != FailOn::default() {
        command.push(format!("--fail-on {}", workflow.fail_on.as_str()));
    }
    if let Some(path) = &workflow.analyze_baseline {
        command.push(format!("--analyze-baseline {}", path.display()));
    }
    Ok((analyzers, baseline))
}

/// Writes a report to a file, making the directory it goes in.
pub(crate) fn write_report(report: &Report, format: Format, path: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| {
        format!(
            "the {} report could not be written to {}: {e}",
            format.as_str(),
            path.display()
        )
    };
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    std::fs::write(path, meridian_report::render(report, format)).map_err(failed)
}

/// Reports on a recorded run, or on a file of events.
pub(crate) fn report(
    state: &State,
    run: Option<&str>,
    format: Format,
    out: Option<&Path>,
    from: Option<&Path>,
) -> Result<(), Failure> {
    let folded = match from {
        Some(path) => {
            let text = if path == Path::new("-") {
                std::io::read_to_string(std::io::stdin())
            } else {
                std::fs::read_to_string(path)
            }
            .map_err(|e| Failure::Message(format!("reading {}: {e}", path.display())))?;
            let events = meridian_orchestrator::event::from_jsonl(&text);
            if events.is_empty() {
                return Err(Failure::Message(format!(
                    "{} holds no events; it should be what `--events json` wrote",
                    path.display()
                )));
            }
            Report::from_events(&events)
        }
        None => {
            let backend = backend(state)?;
            let backend = backend.as_ref();
            let record = match run {
                Some(id) => record::load_run(backend, id)
                    .map_err(Failure::Message)?
                    .ok_or_else(|| {
                        Failure::Message(format!("there is no run {id} in {}", backend.describe()))
                    })?,
                None => record::last_run(backend, None)
                    .map_err(Failure::Message)?
                    .ok_or_else(|| {
                        Failure::Message(format!(
                            "no run has been recorded in {}",
                            backend.describe()
                        ))
                    })?,
            };
            let events = record::load_events(backend, &record.id).map_err(Failure::Message)?;
            Report::from_events(&events).with_record(&record)
        }
    };
    match out {
        Some(path) => write_report(&folded, format, path).map_err(Failure::Message),
        None => {
            let _ = std::io::stdout()
                .lock()
                .write_all(meridian_report::render(&folded, format).as_bytes());
            Ok(())
        }
    }
}

/// Shows the current or last run, and whether the state is locked.
pub(crate) fn status(state: &State) -> Result<(), Failure> {
    let backend = backend(state)?;
    let backend = backend.as_ref();
    let held = lock::holder(backend).map_err(Failure::Message)?;
    let last = record::last_run(backend, None).map_err(Failure::Message)?;
    if json_output() {
        emit(
            true,
            body([
                ("backend", backend.describe().into()),
                (
                    "run",
                    last.as_ref().map_or(serde_json::Value::Null, |run| {
                        output::record(run, held.as_ref().is_some_and(|lock| lock.id == run.id))
                    }),
                ),
                (
                    "lock",
                    held.as_ref().map_or(serde_json::Value::Null, output::lock),
                ),
            ]),
        );
        return Ok(());
    }
    match last {
        None => outln!("no run has been recorded in {}", backend.describe()),
        Some(run) => print_run(&run, held.as_ref().is_some_and(|lock| lock.id == run.id)),
    }
    match held {
        Some(lock) => outln!("locked: {lock}"),
        None => outln!("not locked"),
    }
    Ok(())
}

/// Lists every recorded run, oldest first.
pub(crate) fn runs(state: &State) -> Result<(), Failure> {
    let backend = backend(state)?;
    let backend = backend.as_ref();
    let ids = record::list_runs(backend).map_err(Failure::Message)?;
    if json_output() {
        let held = lock::holder(backend).map_err(Failure::Message)?;
        let mut runs = Vec::new();
        for id in ids {
            if let Some(run) = record::load_run(backend, &id).map_err(Failure::Message)? {
                let holds = held.as_ref().is_some_and(|lock| lock.id == run.id);
                runs.push(output::record(&run, holds));
            }
        }
        emit(
            true,
            body([
                ("backend", backend.describe().into()),
                ("runs", serde_json::Value::Array(runs)),
            ]),
        );
        return Ok(());
    }
    if ids.is_empty() {
        outln!("no run has been recorded in {}", backend.describe());
        return Ok(());
    }
    for id in ids {
        let Some(run) = record::load_run(backend, &id).map_err(Failure::Message)? else {
            continue;
        };
        let failed = run
            .steps
            .iter()
            .filter(|step| step.status == record::StepStatus::Failed)
            .count();
        let mut line = format!(
            "{}  {:<8} {:<10} {}",
            run.id,
            run.mode,
            run.status.as_str(),
            count(run.steps.len(), "step")
        );
        if failed > 0 {
            line.push_str(&format!(", {failed} failed"));
        }
        if !run.resumes.is_empty() {
            line.push_str(&format!(", resumes {}", run.resumes));
        }
        outln!("{line}");
    }
    Ok(())
}

/// Prints a run's events as they were recorded.
pub(crate) fn events(state: &State, run: Option<&str>, types: &[String]) -> Result<(), Failure> {
    let backend = backend(state)?;
    let backend = backend.as_ref();
    let id = match run {
        Some(id) => {
            if record::load_run(backend, id)
                .map_err(Failure::Message)?
                .is_none()
            {
                return Err(Failure::Message(format!(
                    "there is no run {id} in {}",
                    backend.describe()
                )));
            }
            id.to_owned()
        }
        None => match record::last_run(backend, None).map_err(Failure::Message)? {
            Some(run) => run.id,
            None => {
                return Err(Failure::Message(format!(
                    "no run has been recorded in {}",
                    backend.describe()
                )))
            }
        },
    };
    let mut out = Stdout;
    for event in record::load_events(backend, &id).map_err(Failure::Message)? {
        if types.is_empty() || types.iter().any(|pattern| event.matches(pattern)) {
            let _ = writeln!(out, "{}", event.to_json());
        }
    }
    Ok(())
}

/// Removes a lock a run left behind.
pub(crate) fn unlock(state: &State, id: &str) -> Result<(), Failure> {
    let backend = backend(state)?;
    let removed = lock::force_unlock(backend.as_ref(), id).map_err(Failure::Message)?;
    if json_output() {
        emit(true, body([("removed", output::lock(&removed))]));
    } else {
        outln!("removed {removed}");
    }
    Ok(())
}

/// What `--param`, `--param-file` and `MERIDIAN_PARAM_<NAME>` gave, as the
/// `--set`s that carry them in the data under Meridian's own key, and the
/// names each gave, to check against the documents.
pub(crate) struct GivenParams {
    pub(crate) sets: Vec<String>,
    /// `(how it was given, name)`, as given.
    pub(crate) names: Vec<(String, String)>,
}

pub(crate) fn parameter_sets(params: &[String], files: &[PathBuf]) -> Result<GivenParams, Failure> {
    use meridian_ir::params::{env_name, name_ok, FROM_ENV, FROM_FILE, FROM_TEXT};
    let reserved = meridian_ir::RESERVED_DATA_KEY;
    let mut given = GivenParams {
        sets: Vec::new(),
        names: Vec::new(),
    };
    let quoted = |text: &str| serde_json::to_string(text).unwrap_or_default();
    for file in files {
        let name = file.display().to_string();
        let raw = std::fs::read(file)
            .map_err(|e| Failure::Message(format!("reading the parameter file {name}: {e}")))?;
        let values = match meridian_ir::parse_value(&name, &raw) {
            Ok(meridian_ir::Value::Map(map)) => map,
            Ok(meridian_ir::Value::Null) => Default::default(),
            Ok(other) => {
                return Err(Failure::Message(format!(
                    "the parameter file {name} must hold a mapping of parameter names to \
                     values, and it holds {}",
                    other.describe()
                )))
            }
            Err(e) => return Err(Failure::Message(e.to_string())),
        };
        for (param, value) in values {
            if !name_ok(&param) {
                return Err(Failure::Message(format!(
                    "the parameter file {name}: {param:?} cannot name a parameter (letters, \
                     digits and _, starting with a letter)"
                )));
            }
            given.sets.push(format!(
                "{reserved}.{FROM_FILE}.{param}={}",
                value.canonical()
            ));
            given
                .names
                .push((format!("the parameter file {name}"), param));
        }
    }
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter_map(|(key, value)| Some((key.strip_prefix("MERIDIAN_PARAM_")?.to_owned(), value)))
        .collect();
    env.sort();
    for (suffix, value) in env {
        if !name_ok(&suffix) {
            return Err(Failure::Message(format!(
                "MERIDIAN_PARAM_{suffix} is set, and {suffix:?} cannot name a parameter \
                 (letters, digits and _, starting with a letter)"
            )));
        }
        given
            .sets
            .push(format!("{reserved}.{FROM_ENV}.{suffix}={}", quoted(&value)));
        given.names.push((env_name(&suffix), suffix));
    }
    for param in params {
        let Some((name, value)) = param.split_once('=') else {
            return Err(Failure::Message(format!(
                "--param {param}: expected NAME=VALUE, as in --param replicas=3"
            )));
        };
        if !name_ok(name) {
            return Err(Failure::Message(format!(
                "--param {param}: {name:?} cannot name a parameter (letters, digits and _, \
                 starting with a letter)"
            )));
        }
        given
            .sets
            .push(format!("{reserved}.{FROM_TEXT}.{name}={}", quoted(value)));
        given.names.push(("--param".to_owned(), name.to_owned()));
    }
    Ok(given)
}

/// Refuses a value given for a parameter no document declares, so a
/// misspelt name is caught, and warns of each deprecated one given.
pub(crate) fn check_parameters(bundle: &Bundle, given: &GivenParams) -> Result<(), Failure> {
    let mut declared: BTreeMap<String, String> = BTreeMap::new();
    let mut deprecated: BTreeMap<String, String> = BTreeMap::new();
    for doc in &bundle.documents {
        for (name, value) in doc.parameters() {
            declared.insert(name.clone(), name.clone());
            declared.insert(name.to_ascii_uppercase(), name.clone());
            if let meridian_ir::Value::Map(fields) = value {
                if let Some(meridian_ir::Value::String(why)) = fields.get("deprecated") {
                    deprecated.insert(name.clone(), why.clone());
                }
            }
        }
    }
    let mut unknown = Vec::new();
    let mut warned = BTreeSet::new();
    for (how, name) in &given.names {
        // The environment names a parameter in capitals.
        let found = if how.starts_with("MERIDIAN_PARAM_") {
            declared.get(name)
        } else {
            declared.get(name).filter(|d| *d == name)
        };
        match found {
            None => unknown.push(format!("{how} gives {name:?}")),
            Some(param) => {
                if let Some(why) = deprecated.get(param) {
                    if warned.insert(param.clone()) {
                        eprintln!("warning: the parameter {param:?} is deprecated: {why}");
                    }
                }
            }
        }
    }
    if unknown.is_empty() {
        return Ok(());
    }
    let mut names: Vec<&String> = declared.values().collect();
    names.dedup();
    let have = if names.is_empty() {
        "no document declares any parameters".to_owned()
    } else {
        let names: BTreeSet<&String> = names.into_iter().collect();
        let names: Vec<&str> = names.into_iter().map(String::as_str).collect();
        format!("the documents declare: {}", names.join(", "))
    };
    Err(Failure::Message(format!(
        "{}, which no document declares as a parameter ({have})",
        unknown.join("; ")
    )))
}

/// Checks what the run's `Definitions` documents and the documents the
/// selector picks require, before anything is resolved, and says everything
/// unmet at once (plan 9.6). Nothing a requirement names is run.
pub(crate) fn check_requirements(
    bundle: &Bundle,
    selector: &Selector,
    data: &meridian_ir::Data,
    registry: &meridian_plugin_host::Registry,
) -> Result<(), Failure> {
    let target = |name: &str| registry.target(name).map(|t| t.info().tool_version.clone());
    let env = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let on_path = |name: &str| on_path(name);
    let run = meridian_ir::requires::Run {
        meridian: env!("CARGO_PKG_VERSION"),
        env: &env,
        data,
        target: &target,
        on_path: &on_path,
    };
    let mut unmet: Vec<String> = Vec::new();
    let mut check = |who: String, fields: &BTreeMap<String, meridian_ir::Value>| {
        // validate has already said what is wrong with how one is written.
        if let Ok(requires) = meridian_ir::requires::read(fields, "spec.requires") {
            unmet.extend(
                requires
                    .unmet(&run)
                    .into_iter()
                    .map(|why| format!("{who}: {why}")),
            );
        }
    };
    for def in &bundle.definitions {
        check(format!("Definitions {:?}", def.name), &def.requires);
    }
    for doc in meridian_orchestrator::selected_documents(bundle, selector, data) {
        check(format!("{} {:?}", doc.kind(), doc.name()), doc.requires());
    }
    if unmet.is_empty() {
        return Ok(());
    }
    let mut seen = BTreeSet::new();
    unmet.retain(|line| seen.insert(line.clone()));
    Err(Failure::Message(format!(
        "what the documents require is not here:\n  {}",
        unmet.join("\n  ")
    )))
}

/// Whether a program of this name is on `PATH`. It is looked for, never run.
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let suffixes: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    std::env::split_paths(&path).any(|dir| {
        suffixes
            .iter()
            .any(|suffix| dir.join(format!("{name}{suffix}")).is_file())
    })
}
