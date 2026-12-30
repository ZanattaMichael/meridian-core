//! The half that runs the script on the Hyper-V host. Nothing here is reached
//! by a compile.
//!
//! Every call is `pwsh -NoProfile -NonInteractive -File meridian-hyperv.ps1
//! -Action <read|apply> -Path <file>`, with `-ComputerName <host>` when the
//! `host` setting names one: the script then runs there through PowerShell
//! remoting, as the identity this process runs as. No credential is handed
//! over; one is refused before a run begins.

use std::fs;
use std::time::{Duration, Instant};

use meridian_sdk::failure::{Cause, Failure};
use meridian_sdk::tool::{write_artifact, Tool};
use meridian_sdk::{settings, Setting, Value};
use meridian_sdk::{
    Applied, Artifact, Change, Log, Operations, Output, Plan, RunContext, RunError, Runner,
};

use crate::emit::{parse, DESIRED_PATH, SCRIPT_PATH};
use crate::plan::{destroy_steps, reading, steps, usable_address, Reading, Step};
use crate::{Host, Kind, OutputPart};

/// Names the PowerShell program, when it is not `pwsh` on `PATH`.
pub const PROGRAM_VARIABLE: &str = "MERIDIAN_HYPERV";
/// Extra arguments for PowerShell, before `-File`.
pub const ARGS_VARIABLE: &str = "MERIDIAN_HYPERV_ARGS";
/// The Hyper-V host to reach through PowerShell remoting; empty for this
/// machine.
pub const HOST_VARIABLE: &str = "MERIDIAN_HYPERV_HOST";
/// How many seconds an apply waits for a machine's address.
pub const ADDRESS_WAIT_VARIABLE: &str = "MERIDIAN_HYPERV_ADDRESS_WAIT";

/// The file the steps of an apply are written to, beside the artifact.
const STEPS_PATH: &str = "steps.json";

pub fn settings() -> Vec<Setting> {
    vec![
        Setting::new(
            "program",
            PROGRAM_VARIABLE,
            "pwsh",
            "The PowerShell 7 program to run, when it is not `pwsh` on `PATH`.",
        )
        .runs_program(),
        Setting::new(
            "args",
            ARGS_VARIABLE,
            "",
            "Extra arguments for PowerShell, before `-File`, split like a shell command line.",
        )
        .takes_arguments(),
        Setting::new(
            "host",
            HOST_VARIABLE,
            "",
            "The Hyper-V host to reach through PowerShell remoting (`-ComputerName`), as the \
             identity Meridian runs as. Empty: this machine.",
        ),
        Setting::new(
            "address-wait",
            ADDRESS_WAIT_VARIABLE,
            "300",
            "How many seconds an apply waits for a running machine to report an address \
             before failing it as `timed-out`.",
        ),
    ]
}

/// Runs a compiled document's script with PowerShell.
pub struct HypervRunner {
    pub program: String,
    pub args: Vec<String>,
    /// The host to reach, or empty for this machine.
    pub host: String,
    pub address_wait: Duration,
    /// How long to leave between looks at a machine that has no address yet.
    pub address_poll: Duration,
}

impl HypervRunner {
    pub fn from_env() -> Self {
        let declared = settings();
        let setting = |name: &str| settings::find(&declared, name);
        let wait = settings::text(setting("address-wait"))
            .trim()
            .parse::<u64>()
            .unwrap_or(300);
        HypervRunner {
            program: settings::text(setting("program")),
            args: settings::args(setting("args")),
            host: settings::text(setting("host")).trim().to_owned(),
            address_wait: Duration::from_secs(wait),
            address_poll: Duration::from_secs(5),
        }
    }

    fn script(&self, context: &RunContext, action: &str, path: &str) -> Result<Tool, RunError> {
        let mut tool = Tool::new(&self.program)
            .args(&self.args)
            .args(["-NoProfile", "-NonInteractive", "-File", SCRIPT_PATH])
            .args(["-Action", action, "-Path", path])
            .dir(&context.work_dir);
        if !self.host.is_empty() {
            meridian_sdk::check_host(&self.host)
                .map_err(|e| RunError::new(format!("setting host ({HOST_VARIABLE}): {e}")))?;
            tool = tool.args(["-ComputerName", &self.host]);
        }
        Ok(tool)
    }

    fn where_(&self) -> &str {
        if self.host.is_empty() {
            "this machine"
        } else {
            &self.host
        }
    }

    /// Writes the artifact and reads the model back from it.
    fn prepare(&self, context: &RunContext, artifact: &Artifact) -> Result<Host, RunError> {
        write_artifact(&context.work_dir, artifact)?;
        let json = artifact
            .files
            .get(DESIRED_PATH)
            .ok_or_else(|| RunError::new(format!("the artifact has no {DESIRED_PATH}")))?;
        parse(json).map_err(RunError::new)
    }

    /// Asks the script what the host has of each object.
    fn read(&self, context: &RunContext, log: &dyn Log) -> Result<Reading, RunError> {
        let finished = self
            .script(context, "read", DESIRED_PATH)?
            .capture_stdout()
            .run(log)?;
        if !finished.success() {
            let message = last_failure(&finished.stdout);
            let mut error =
                finished.into_error(format!("reading Hyper-V on {} failed", self.where_()));
            if let Some((resource, message)) = message {
                error
                    .failures
                    .push(failure(&resource, &message, self.where_()));
            }
            return Err(error);
        }
        reading(&finished.stdout).map_err(RunError::new)
    }

    /// Hands the script the steps and reports what it did.
    fn carry_out(
        &self,
        context: &RunContext,
        steps: &[Step],
        log: &dyn Log,
    ) -> Result<Vec<Change>, RunError> {
        if steps.is_empty() {
            return Ok(Vec::new());
        }
        let encoded = Value::List(steps.iter().map(Step::encode).collect()).pretty();
        fs::write(context.work_dir.join(STEPS_PATH), encoded).map_err(|e| {
            RunError::new(format!(
                "writing {STEPS_PATH} in {}: {e}",
                context.work_dir.display()
            ))
        })?;
        let finished = self
            .script(context, "apply", STEPS_PATH)?
            .show_stdout_as(show_line)
            .run(log)?;
        let done = done_ids(&finished.stdout);
        let changes: Vec<Change> = steps
            .iter()
            .filter(|s| done.contains(&s.object.id))
            .map(Step::change)
            .collect();
        if finished.success() && changes.len() == steps.len() {
            return Ok(changes);
        }
        let failed = last_failure(&finished.stdout);
        let mut error =
            finished.into_error(format!("changing Hyper-V on {} failed", self.where_()));
        error.changes = changes;
        if let Some((resource, message)) = failed {
            error
                .failures
                .push(failure(&resource, &message, self.where_()));
        }
        Err(error)
    }

    /// Looks at every machine apply should wait for until each reports an
    /// address, or the wait is over.
    fn wait_for_addresses(
        &self,
        context: &RunContext,
        host: &Host,
        mut seen: Reading,
        changes: &[Change],
        log: &dyn Log,
    ) -> Result<Reading, RunError> {
        let waiting = |seen: &Reading| -> Vec<String> {
            host.objects
                .iter()
                .filter(|o| o.waits_for_address())
                .filter(|o| {
                    seen.get(&o.id)
                        .and_then(|a| usable_address(&a.addresses))
                        .is_none()
                })
                .map(|o| o.id.clone())
                .collect()
        };
        let started = Instant::now();
        let mut said = false;
        loop {
            let left = waiting(&seen);
            if left.is_empty() {
                return Ok(seen);
            }
            if log.cancelled() {
                return Err(RunError {
                    msg: "stopped while waiting for a machine's address".into(),
                    changes: changes.to_vec(),
                    ..RunError::default()
                });
            }
            if started.elapsed() >= self.address_wait {
                let mut error = RunError::new(format!(
                    "{} reported no address within {} s",
                    left.join(", "),
                    self.address_wait.as_secs()
                ));
                error.changes = changes.to_vec();
                for id in &left {
                    error.failures.push(
                        Failure::new(
                            Cause::TimedOut,
                            id,
                            format!(
                                "the machine reported no address within {} s; check that its \
                                 guest runs Hyper-V's data exchange service (hv_kvp_daemon on \
                                 Linux) and that its switch hands out addresses, or set \
                                 waitForAddress to false",
                                self.address_wait.as_secs()
                            ),
                        )
                        .endpoint(self.where_()),
                    );
                }
                return Err(error);
            }
            if !said {
                log.out(&format!("waiting for an address from {}", left.join(", ")));
                said = true;
            }
            std::thread::sleep(self.address_poll);
            seen = self.read(context, log)?;
        }
    }
}

/// The value of each output, from what the host reported.
fn outputs(host: &Host, seen: &Reading) -> Result<Vec<Output>, RunError> {
    let mut outputs = Vec::new();
    for (name, parts) in &host.outputs {
        let mut value = String::new();
        for part in parts {
            match part {
                OutputPart::Text(text) => value.push_str(text),
                OutputPart::Read { id, field } => {
                    let object = host.objects.iter().find(|o| &o.id == id);
                    let actual = seen.get(id).filter(|a| a.exists);
                    let read = match (field.as_str(), object, actual) {
                        ("path", Some(o), _) if o.kind == Kind::Vhd => Some(o.name.clone()),
                        ("id", _, Some(a)) if !a.host_id.is_empty() => Some(a.host_id.clone()),
                        ("privateAddress", _, Some(a)) => usable_address(&a.addresses),
                        _ => None,
                    };
                    let Some(read) = read else {
                        return Err(RunError::new(format!(
                            "output {name:?}: {id} has no {field} on the host; apply the \
                             document first"
                        )));
                    };
                    value.push_str(&read);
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

/// The ids the script says it finished: its `{"done": "<id>"}` lines.
fn done_ids(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| meridian_sdk::decode_value(line.trim().as_bytes()).ok())
        .filter_map(|v| v.as_map()?.get("done")?.as_str().map(str::to_owned))
        .collect()
}

/// The script's `{"failed": "<id>", "message": "..."}` line, if it wrote
/// one.
fn last_failure(stdout: &str) -> Option<(String, String)> {
    stdout
        .lines()
        .rev()
        .filter_map(|line| meridian_sdk::decode_value(line.trim().as_bytes()).ok())
        .find_map(|v| {
            let map = v.as_map()?;
            let id = map.get("failed")?.as_str()?.to_owned();
            let message = map
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some((id, message.to_owned()))
        })
}

fn failure(resource: &str, message: &str, endpoint: &str) -> Failure {
    let cause = Cause::from_message(message).unwrap_or(if resource.is_empty() {
        Cause::Unknown
    } else {
        Cause::ResourceFailed
    });
    let summary = message.lines().next().unwrap_or_default();
    Failure::new(cause, resource, summary)
        .endpoint(endpoint)
        .detail(message)
}

/// Each line of an apply, as a person reads it.
fn show_line(line: &str) -> Option<String> {
    let value = meridian_sdk::decode_value(line.trim().as_bytes()).ok()?;
    let map = value.as_map()?;
    if let Some(id) = map.get("done").and_then(Value::as_str) {
        let what = map.get("did").and_then(Value::as_str).unwrap_or_default();
        return Some(format!("{id}: {what}"));
    }
    if let Some(id) = map.get("failed").and_then(Value::as_str) {
        let message = map
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return Some(format!("{id}: failed: {message}"));
    }
    None
}

impl Runner for HypervRunner {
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

    fn plan(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Plan, RunError> {
        let host = self.prepare(context, artifact)?;
        let seen = self.read(context, log)?;
        Ok(Plan {
            changes: steps(&host, &seen)?.iter().map(Step::change).collect(),
            unknown: false,
            saved: None,
        })
    }

    fn apply(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Applied, RunError> {
        let host = self.prepare(context, artifact)?;
        let seen = self.read(context, log)?;
        let steps = steps(&host, &seen)?;
        let changes = self.carry_out(context, &steps, log)?;
        let seen = if steps.is_empty() {
            seen
        } else {
            self.read(context, log)?
        };
        let seen = self.wait_for_addresses(context, &host, seen, &changes, log)?;
        let outputs = outputs(&host, &seen).map_err(|mut e| {
            e.changes = changes.clone();
            e
        })?;
        Ok(Applied { changes, outputs })
    }

    fn outputs(&self, context: &RunContext) -> Result<Vec<Output>, RunError> {
        let json = fs::read_to_string(context.work_dir.join(DESIRED_PATH)).map_err(|e| {
            RunError::new(format!("{DESIRED_PATH} is not in the work directory: {e}"))
        })?;
        let host = parse(&json).map_err(RunError::new)?;
        let seen = self.read(context, &meridian_sdk::NoLog)?;
        outputs(&host, &seen)
    }

    fn destroys(&self) -> bool {
        true
    }

    fn plan_destroy(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Plan, RunError> {
        let host = self.prepare(context, artifact)?;
        let seen = self.read(context, log)?;
        Ok(Plan {
            changes: destroy_steps(&host, &seen)
                .iter()
                .map(Step::change)
                .collect(),
            unknown: false,
            saved: None,
        })
    }

    fn destroy(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Vec<Change>, RunError> {
        let host = self.prepare(context, artifact)?;
        let seen = self.read(context, log)?;
        self.carry_out(context, &destroy_steps(&host, &seen), log)
    }
}
