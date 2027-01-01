//! The half that runs the `nomad` command line. It sits outside the compile
//! chain: nothing here is reached by a compile.
//!
//! The agent, the token and the TLS files are Nomad's own environment
//! (`NOMAD_ADDR`, `NOMAD_TOKEN`, `NOMAD_CACERT` and the rest), which the
//! runner passes on untouched; Meridian stores none of them.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use meridian_sdk::failure::{Cause, Failure};
use meridian_sdk::tool::{write_artifact, Finished, Tool};
use meridian_sdk::{
    decode_value, ActSchema, Acted, Applied, Artifact, Change, ChangeAction, Log, Operations,
    Output, Plan, RunContext, RunError, Runner, Value,
};
use meridian_sdk::{settings, Setting};

use crate::transform::{steps, Step};
use crate::INDEX_PATH;

/// Names the program to run, when it is not `nomad` on `PATH`.
pub const PROGRAM_VARIABLE: &str = "MERIDIAN_NOMAD";
/// Extra arguments for every call, split like a shell command line.
pub const ARGS_VARIABLE: &str = "MERIDIAN_NOMAD_ARGS";
/// How many seconds an apply waits for one job, or a restart for its job.
pub const WAIT_TIMEOUT_VARIABLE: &str = "MERIDIAN_NOMAD_WAIT_TIMEOUT";

/// What an operator can configure about this runner.
pub fn settings() -> Vec<Setting> {
    vec![
        Setting::new(
            "program",
            PROGRAM_VARIABLE,
            "nomad",
            "The `nomad` program to run, when it is not on `PATH`.",
        ).runs_program(),
        Setting::new(
            "args",
            ARGS_VARIABLE,
            "",
            "Extra arguments for every `nomad` call, after the subcommand, split like a shell command line: `-address=https://nomad.example:4646`.",
        ).takes_arguments(),
        Setting::new(
            "wait-timeout",
            WAIT_TIMEOUT_VARIABLE,
            "300",
            "How many seconds an apply waits for each job's `nomad job run` (its scheduling, and for a service job its deployment), and a restart for `nomad job restart`, before it fails with `timed-out`.",
        ),
    ]
}

/// Registers compiled jobs with `nomad`.
pub struct NomadRunner {
    pub program: String,
    /// Arguments added to every call, after the subcommand.
    pub extra_args: Vec<String>,
    /// How long one `nomad job run` or `nomad job restart` may take.
    pub wait_timeout: Duration,
}

/// One job, as `jobs.json` records it.
#[derive(Clone, Debug, Default)]
struct Entry {
    file: String,
    id: String,
    job: String,
    namespace: String,
    region: String,
}

/// One piece of an output, as `jobs.json` records it.
enum Part {
    Text(String),
    Read { job: String, path: String },
}

/// What `jobs.json` says.
struct Index {
    jobs: Vec<Entry>,
    outputs: Vec<(String, Vec<Part>)>,
}

impl Index {
    fn read(text: &str) -> Result<Index, RunError> {
        let bad = || RunError::new(format!("{INDEX_PATH} is not one this plugin compiled"));
        let value = decode_value(text.as_bytes()).map_err(|_| bad())?;
        let map = value.as_map().ok_or_else(bad)?;
        let string = |map: &std::collections::BTreeMap<String, Value>, key: &str| {
            map.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let mut jobs = Vec::new();
        for job in map.get("jobs").and_then(Value::as_list).ok_or_else(bad)? {
            let job = job.as_map().ok_or_else(bad)?;
            jobs.push(Entry {
                file: string(job, "file"),
                id: string(job, "id"),
                job: string(job, "job"),
                namespace: string(job, "namespace"),
                region: string(job, "region"),
            });
        }
        let mut outputs = Vec::new();
        for output in map.get("outputs").and_then(Value::as_list).unwrap_or(&[]) {
            let output = output.as_map().ok_or_else(bad)?;
            let mut parts = Vec::new();
            for part in output.get("parts").and_then(Value::as_list).unwrap_or(&[]) {
                let part = part.as_map().ok_or_else(bad)?;
                parts.push(match part.get("text").and_then(Value::as_str) {
                    Some(text) => Part::Text(text.to_owned()),
                    None => Part::Read {
                        job: string(part, "job"),
                        path: string(part, "path"),
                    },
                });
            }
            outputs.push((string(output, "name"), parts));
        }
        Ok(Index { jobs, outputs })
    }

    fn from_artifact(artifact: &Artifact) -> Result<Index, RunError> {
        let text = artifact.files.get(INDEX_PATH).ok_or_else(|| {
            RunError::new(format!(
                "the artifact has no {INDEX_PATH}; it was not compiled by this plugin"
            ))
        })?;
        Index::read(text)
    }

    fn from_work_dir(dir: &Path) -> Result<Index, RunError> {
        let text = std::fs::read_to_string(dir.join(INDEX_PATH)).map_err(|e| {
            RunError::new(format!(
                "cannot read {INDEX_PATH} in the work directory ({e}); apply the document first"
            ))
        })?;
        Index::read(&text)
    }

    fn job(&self, id: &str) -> Result<&Entry, RunError> {
        self.jobs
            .iter()
            .find(|j| j.id == id)
            .ok_or_else(|| RunError::new(format!("{id} is not a job of this document")))
    }
}

/// What `nomad job plan` says about one job.
struct Planned {
    change: Option<Change>,
    /// The job's modify index, for `nomad job run -check-index`; 0 for a
    /// job that does not exist yet.
    modify_index: u64,
}

impl NomadRunner {
    /// The runner as the environment configures it.
    pub fn from_env() -> Self {
        let declared = settings();
        let setting = |name: &str| settings::find(&declared, name);
        NomadRunner {
            program: settings::text(setting("program")),
            extra_args: settings::args(setting("args")),
            wait_timeout: Duration::from_secs(
                settings::text(setting("wait-timeout"))
                    .parse()
                    .unwrap_or(300),
            ),
        }
    }

    /// `nomad <subcommand>` with the operator's arguments and the job's
    /// region, run in the work directory.
    fn nomad(&self, context: &RunContext, subcommand: &[&str], job: &Entry) -> Tool {
        let mut tool = Tool::new(&self.program)
            .args(subcommand.iter().copied())
            .args(self.extra_args.iter().cloned())
            .dir(&context.work_dir);
        if !job.region.is_empty() {
            tool = tool.arg(format!("-region={}", job.region));
        }
        tool
    }

    /// `nomad job validate`, then `nomad job plan`, for one job.
    fn plan_job(
        &self,
        context: &RunContext,
        job: &Entry,
        log: &dyn Log,
    ) -> Result<Planned, RunError> {
        self.nomad(context, &["job", "validate", "-json"], job)
            .arg("--")
            .arg(&job.file)
            .run_ok(&format!("nomad job validate refused {}", job.id), log)
            .map_err(|e| {
                with_failure(e, Cause::ResourceFailed, &job.id, "Nomad refused the job")
            })?;
        let finished = self
            .nomad(context, &["job", "plan", "-json", "-json-output"], job)
            .arg("--")
            .arg(&job.file)
            .capture_stdout()
            .run(log)?;
        // 0: nothing is placed or stopped; 1: something is. Anything else is
        // a plan that could not be made.
        if !matches!(finished.code, Some(0 | 1)) {
            let err = finished.into_error(format!("nomad job plan failed for {}", job.id));
            return Err(with_failure(
                err,
                Cause::ResourceFailed,
                &job.id,
                "Nomad could not plan the job",
            ));
        }
        read_plan(&finished, job)
    }

    /// Plans every job, in order.
    fn plan_all(
        &self,
        context: &RunContext,
        index: &Index,
        log: &dyn Log,
    ) -> Result<Vec<Change>, RunError> {
        let mut changes = Vec::new();
        for job in &index.jobs {
            changes.extend(self.plan_job(context, job, log)?.change);
        }
        Ok(changes)
    }

    /// `nomad job run` for one job, which waits for its scheduling and, for
    /// a job with a deployment, for the deployment.
    fn run_job(
        &self,
        context: &RunContext,
        job: &Entry,
        modify_index: u64,
        log: &dyn Log,
    ) -> Result<(), RunError> {
        let tool = self
            .nomad(context, &["job", "run", "-json"], job)
            .arg(format!("-check-index={modify_index}"))
            .arg("--")
            .arg(&job.file)
            .timeout(self.wait_timeout);
        let finished = match tool.run(log) {
            Ok(finished) => finished,
            Err(mut err) => {
                if err.failures.iter().any(|f| f.cause == Cause::TimedOut) {
                    err.msg = format!(
                        "{} did not finish within {} s (setting wait-timeout); Nomad keeps the \
                         job registered and goes on deploying it",
                        job.id,
                        self.wait_timeout.as_secs()
                    );
                    err.failures = vec![Failure::new(
                        Cause::TimedOut,
                        &job.id,
                        format!(
                            "nomad job run did not finish within {} s",
                            self.wait_timeout.as_secs()
                        ),
                    )];
                }
                return Err(err);
            }
        };
        if finished.success() {
            return Ok(());
        }
        let (cause, said) = match finished.code {
            Some(2) => (
                Cause::ResourceFailed,
                "Nomad could not place the job's allocations",
            ),
            _ if finished.tail().contains("Enforcing job modify index") => (
                Cause::ResourceFailed,
                "the job changed on the cluster between the plan and the run",
            ),
            _ => (Cause::ResourceFailed, "the job's deployment failed"),
        };
        let err = finished.into_error(format!("nomad job run failed for {}", job.id));
        Err(with_failure(err, cause, &job.id, said))
    }

    /// Reads every output from `nomad job status -json`.
    fn read_outputs(
        &self,
        context: &RunContext,
        index: &Index,
        log: &dyn Log,
    ) -> Result<Vec<Output>, RunError> {
        let mut outputs = Vec::new();
        let mut statuses: BTreeMap<&str, Value> = BTreeMap::new();
        for (name, parts) in &index.outputs {
            let mut value = String::new();
            for part in parts {
                match part {
                    Part::Text(text) => value.push_str(text),
                    Part::Read { job, path } => {
                        let entry = index.job(job)?;
                        let status = match statuses.entry(job.as_str()) {
                            std::collections::btree_map::Entry::Occupied(found) => found.into_mut(),
                            std::collections::btree_map::Entry::Vacant(slot) => {
                                slot.insert(self.status(context, entry, log)?)
                            }
                        };
                        value.push_str(&read_path(status, path).ok_or_else(|| {
                            RunError::new(format!(
                                "output {name:?}: the status of job {} has no value at {path}",
                                entry.job
                            ))
                        })?);
                    }
                }
            }
            outputs.push(Output {
                name: name.clone(),
                value: Value::String(value),
                sensitive: false,
            });
        }
        Ok(outputs)
    }

    /// The first entry of `nomad job status -json`, the job's own.
    fn status(&self, context: &RunContext, job: &Entry, log: &dyn Log) -> Result<Value, RunError> {
        let finished = self
            .nomad(context, &["job", "status", "-json"], job)
            .args(namespace(job))
            .arg("--")
            .arg(&job.job)
            .capture_stdout()
            .run_ok(
                &format!("nomad could not read the status of {}", job.job),
                log,
            )?;
        let value = decode_value(finished.stdout.as_bytes()).map_err(|e| {
            RunError::new(format!("nomad job status printed what is not JSON: {e}"))
        })?;
        match value {
            Value::List(mut items) if !items.is_empty() => Ok(items.swap_remove(0)),
            Value::Map(_) => Ok(value),
            _ => Err(RunError::new(format!(
                "nomad job status printed no status for {}",
                job.job
            ))),
        }
    }
}

/// `-namespace=<ns>` for a call that names a job by its ID, when the job
/// has a namespace of its own.
fn namespace(job: &Entry) -> Vec<String> {
    if job.namespace.is_empty() {
        Vec::new()
    } else {
        vec![format!("-namespace={}", job.namespace)]
    }
}

fn with_failure(mut err: RunError, cause: Cause, resource: &str, said: &str) -> RunError {
    if err.failures.is_empty() {
        err.failures.push(Failure::new(cause, resource, said));
    }
    err
}

/// Reads `nomad job plan -json-output`: the diff's type says what the run
/// would do to the job, and the group annotations say what to its
/// allocations.
fn read_plan(finished: &Finished, job: &Entry) -> Result<Planned, RunError> {
    let unreadable = |what: &str| {
        RunError::new(format!(
            "nomad job plan printed a plan for {} this plugin cannot read: {what}",
            job.id
        ))
    };
    let plan = decode_value(finished.stdout.as_bytes()).map_err(|e| unreadable(&e))?;
    let plan = plan.as_map().ok_or_else(|| unreadable("not an object"))?;
    let diff = plan
        .get("Diff")
        .and_then(Value::as_map)
        .ok_or_else(|| unreadable("no Diff"))?;
    let kind = diff.get("Type").and_then(Value::as_str).unwrap_or_default();
    let action = match kind {
        "None" => None,
        "Added" => Some(ChangeAction::Create),
        "Edited" => Some(ChangeAction::Update),
        "Deleted" => Some(ChangeAction::Delete),
        other => return Err(unreadable(&format!("the diff type {other:?}"))),
    };
    let modify_index = match plan.get("JobModifyIndex") {
        Some(Value::Int(i)) => u64::try_from(*i).unwrap_or(0),
        Some(Value::Uint(u)) => *u,
        _ => 0,
    };
    let change = action.map(|action| Change {
        resource: job.id.clone(),
        action,
        summary: summary(plan),
    });
    Ok(Planned {
        change,
        modify_index,
    })
}

/// What the plan does to each group's allocations, such as
/// `web: place 2, destructive update 1`, and any group that cannot be
/// placed.
fn summary(plan: &std::collections::BTreeMap<String, Value>) -> String {
    const COUNTS: &[(&str, &str)] = &[
        ("Place", "place"),
        ("InPlaceUpdate", "in-place update"),
        ("DestructiveUpdate", "destructive update"),
        ("Canary", "canary"),
        ("Migrate", "migrate"),
        ("Stop", "stop"),
    ];
    let mut groups = Vec::new();
    let updates = plan
        .get("Annotations")
        .and_then(Value::as_map)
        .and_then(|a| a.get("DesiredTGUpdates"))
        .and_then(Value::as_map);
    for (group, counts) in updates.into_iter().flatten() {
        let Some(counts) = counts.as_map() else {
            continue;
        };
        let said: Vec<String> = COUNTS
            .iter()
            .filter_map(|(key, word)| match counts.get(*key) {
                Some(Value::Int(n)) if *n > 0 => Some(format!("{word} {n}")),
                _ => None,
            })
            .collect();
        if !said.is_empty() {
            groups.push(format!("{group}: {}", said.join(", ")));
        }
    }
    if let Some(failed) = plan.get("FailedTGAllocs").and_then(Value::as_map) {
        for group in failed.keys() {
            groups.push(format!("{group}: cannot be placed"));
        }
    }
    groups.join("; ")
}

/// The text at `path` in a status, or `None` when there is none. A value
/// that is not text is written as JSON.
fn read_path(status: &Value, path: &str) -> Option<String> {
    let mut at = status;
    for step in steps(path)? {
        at = match step {
            Step::Field(name) => at.as_map()?.get(name)?,
            Step::Index(i) => at.as_list()?.get(i)?,
        };
    }
    match at {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.canonical()),
    }
}

impl Runner for NomadRunner {
    fn settings(&self) -> Vec<Setting> {
        settings()
    }

    fn operations(&self) -> Operations {
        Operations {
            plan: true,
            apply: true,
            outputs: true,
        }
    }

    /// `nomad job validate` and `nomad job plan` for each job, which change
    /// nothing.
    fn plan(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Plan, RunError> {
        let index = Index::from_artifact(artifact)?;
        write_artifact(&context.work_dir, artifact)?;
        Ok(Plan {
            changes: self.plan_all(context, &index, log)?,
            unknown: false,
            saved: None,
        })
    }

    /// Each job in `dependsOn` order: planned again, and if anything would
    /// change, run with the plan's check index and waited for. The first
    /// failure stops the apply, with what was already registered in the
    /// error.
    fn apply(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Applied, RunError> {
        let index = Index::from_artifact(artifact)?;
        write_artifact(&context.work_dir, artifact)?;
        let mut changes = Vec::new();
        for job in &index.jobs {
            let planned = self.plan_job(context, job, log).map_err(|mut e| {
                e.changes = changes.clone();
                e
            })?;
            let Some(change) = planned.change else {
                continue;
            };
            log.out(&format!("registering {} and waiting for it", job.id));
            self.run_job(context, job, planned.modify_index, log)
                .map_err(|mut e| {
                    e.changes = changes.clone();
                    // Nomad keeps a job that timed out registered.
                    if e.failures.iter().any(|f| f.cause == Cause::TimedOut) {
                        e.changes.push(change.clone());
                    }
                    e
                })?;
            changes.push(change);
        }
        let outputs = self.read_outputs(context, &index, log).map_err(|mut e| {
            e.changes = changes.clone();
            e
        })?;
        Ok(Applied { changes, outputs })
    }

    fn outputs(&self, context: &RunContext) -> Result<Vec<Output>, RunError> {
        let index = Index::from_work_dir(&context.work_dir)?;
        self.read_outputs(context, &index, &meridian_sdk::NoLog)
    }

    fn acts(&self) -> Vec<ActSchema> {
        vec![ActSchema::new("job", &["restart"])]
    }

    /// `nomad job restart`, which restarts the job's allocations in place
    /// and fails on the first one that does not come back.
    fn act(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        resource: &str,
        action: &str,
        log: &dyn Log,
    ) -> Result<Acted, RunError> {
        if action != "restart" {
            return Err(RunError::new(format!(
                "Meridian cannot {action} a Nomad job; it can only restart one"
            )));
        }
        let index = Index::from_artifact(artifact)?;
        let job = index.job(resource)?;
        std::fs::create_dir_all(&context.work_dir)
            .map_err(|e| RunError::new(format!("cannot create the work directory: {e}")))?;
        let tool = self
            .nomad(context, &["job", "restart", "-yes", "-on-error=fail"], job)
            .args(namespace(job))
            .arg("--")
            .arg(&job.job)
            .timeout(self.wait_timeout);
        let command = tool.command_line();
        tool.run_ok(&format!("nomad could not restart {}", job.id), log)
            .map_err(|e| with_failure(e, Cause::ResourceFailed, &job.id, "the restart failed"))?;
        Ok(Acted { command })
    }
}
