//! The half that deploys a template with the `aws` command line. It sits
//! outside the compile chain: nothing here is reached by a compile.
//!
//! Both a plan and an apply go through a change set, CloudFormation's own
//! preview. A plan creates one, reads it and deletes it. An apply creates
//! one, reads it and executes it, so what is applied is what was shown.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use meridian_sdk::failure::{Cause, Failure};
use meridian_sdk::tool::{write_artifact, Finished, Tool};
use meridian_sdk::{
    canonical_map, cloud_for, decode_map, decode_value, Applied, Artifact, Change, ChangeAction,
    CloudHandover, Log, NoLog, Operations, Output, Plan, RunContext, RunError, Runner, SavedPlan,
    SecretFile, Value,
};
use meridian_sdk::{settings, Setting};

use crate::{STACK_PATH, TEMPLATE_PATH};

/// What `--tool-debug` adds to the tool, level 1 first. A flag of Meridian's own `aws` calls; CloudFormation has no log to raise.
pub const DEBUG: &[meridian_sdk::debug::DebugLevel] =
    &[meridian_sdk::debug::DebugLevel::args(&["--debug"])];

/// Names the program to run, when it is not `aws` on `PATH`.
pub const PROGRAM_VARIABLE: &str = "MERIDIAN_AWS";
/// Extra arguments for every call, split like a shell command line:
/// `--profile prod`.
pub const ARGS_VARIABLE: &str = "MERIDIAN_AWS_ARGS";

/// What an operator can configure about this runner, in the order the
/// settings are documented.
pub fn settings() -> Vec<Setting> {
    vec![
        Setting::new(
            "program",
            PROGRAM_VARIABLE,
            "aws",
            "The AWS CLI program to run, when it is not `aws` on `PATH`.",
        ).runs_program(),
        Setting::new(
            "args",
            ARGS_VARIABLE,
            "",
            "Extra arguments for every `aws` call, split like a shell command line: `--profile prod --region eu-west-1`.",
        ).takes_arguments(),
    ]
}

/// Deploys a compiled template as a stack.
pub struct CloudFormationRunner {
    pub program: String,
    /// Arguments added to every call, after Meridian's own.
    pub extra_args: Vec<String>,
}

/// The types a document writes that Meridian acts on, by CloudFormation
/// type.
const AWS_TYPES: &[(&str, &str)] = &[
    ("AWS::EC2::Instance", "AWS::EC2::Instance"),
    ("AWS::ECS::Service", "AWS::ECS::Service"),
    ("AWS::Lambda::Function", "AWS::Lambda::Function"),
    ("vm", "AWS::EC2::Instance"),
];

/// Where `aws lambda invoke` writes the function's result, in the work
/// directory.
const LAMBDA_RESULT: &str = "lambda-result.json";

/// What `stack.json` says about the deployment.
struct Stack {
    name: String,
    region: String,
    capabilities: Vec<String>,
    /// Logical id to the id the author wrote.
    resources: BTreeMap<String, String>,
    outputs: BTreeMap<String, String>,
}

impl Stack {
    fn read(text: &str) -> Result<Stack, RunError> {
        let bad = || RunError::new(format!("{STACK_PATH} is not one this plugin compiled"));
        let value = decode_value(text.as_bytes()).map_err(|_| bad())?;
        let map = value.as_map().ok_or_else(bad)?;
        let string = |key: &str| {
            map.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let names = |key: &str| -> BTreeMap<String, String> {
            map.get(key)
                .and_then(Value::as_map)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                        .collect()
                })
                .unwrap_or_default()
        };
        let stack = Stack {
            name: string("name"),
            region: string("region"),
            capabilities: map
                .get("capabilities")
                .and_then(Value::as_list)
                .unwrap_or(&[])
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            resources: names("resources"),
            outputs: names("outputs"),
        };
        if stack.name.is_empty() {
            return Err(bad());
        }
        Ok(stack)
    }
}

/// A change set that has been created and read.
struct Preview {
    change_set: String,
    /// The stack did not exist before the change set was created.
    new_stack: bool,
    changes: Vec<Change>,
}

impl Preview {
    /// The change set's name and kind, as a saved plan keeps them. The
    /// changes are not kept here: the host hands them back with the plan.
    fn to_json(&self) -> String {
        let mut map: BTreeMap<String, Value> = BTreeMap::new();
        map.insert(
            "changeSet".to_owned(),
            Value::from(self.change_set.as_str()),
        );
        map.insert("newStack".to_owned(), Value::Bool(self.new_stack));
        canonical_map(&map)
    }

    fn from_saved(saved: &SavedPlan) -> Result<Preview, RunError> {
        let map = decode_map(&saved.data).map_err(|e| {
            RunError::new(format!("the saved plan is not one this plugin saved: {e}"))
        })?;
        let change_set = map
            .get("changeSet")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| RunError::new("the saved plan names no change set"))?
            .to_owned();
        Ok(Preview {
            change_set,
            new_stack: matches!(map.get("newStack"), Some(Value::Bool(true))),
            changes: saved.changes.clone(),
        })
    }
}

impl CloudFormationRunner {
    /// The runner as the environment configures it.
    pub fn from_env() -> Self {
        let declared = settings();
        let setting = |name: &str| settings::find(&declared, name);
        CloudFormationRunner {
            program: settings::text(setting("program")),
            extra_args: settings::args(setting("args")),
        }
    }

    /// One `aws cloudformation` call against the stack. A waiter's name is
    /// part of the operation: `wait stack-create-complete`.
    fn aws(
        &self,
        context: &RunContext,
        cloud: Option<&CloudHandover>,
        stack: &Stack,
        operation: &str,
    ) -> Tool {
        let mut tool = Tool::new(&self.program)
            .arg("cloudformation")
            .args(operation.split(' '))
            .args(["--stack-name", &stack.name])
            .debug(meridian_sdk::debug::pick(DEBUG, context.debug_level))
            .dir(&context.work_dir)
            .env("AWS_PAGER", "")
            .capture_stdout();
        if !stack.region.is_empty() {
            tool = tool.args(["--region", &stack.region]);
        }
        CloudHandover::tell_if_any(cloud, tool.args(self.extra_args.iter().cloned()))
    }

    /// The error with the resources the stack's events say failed in its
    /// last operation. Events that cannot be read add nothing.
    fn with_failures(
        &self,
        mut error: RunError,
        context: &RunContext,
        cloud: Option<&CloudHandover>,
        stack: &Stack,
    ) -> RunError {
        if let Ok(finished) = self
            .aws(context, cloud, stack, "describe-stack-events")
            .args(["--output", "json"])
            .run(&NoLog)
        {
            if finished.success() {
                error.failures = read_failed_events(&finished.stdout, &stack.resources);
            }
        }
        error
    }

    /// The stack's status, or `None` when there is no such stack.
    fn status(
        &self,
        context: &RunContext,
        cloud: Option<&CloudHandover>,
        stack: &Stack,
    ) -> Result<Option<Value>, RunError> {
        let finished = self
            .aws(context, cloud, stack, "describe-stacks")
            .args(["--output", "json"])
            .run(&NoLog)?;
        if !finished.success() {
            if finished.stderr.contains("does not exist") {
                return Ok(None);
            }
            return Err(finished.into_error("aws could not describe the stack"));
        }
        let described = parse(&finished, "the stack's description")?;
        Ok(described
            .as_map()
            .and_then(|m| m.get("Stacks"))
            .and_then(Value::as_list)
            .and_then(|stacks| stacks.first())
            .cloned())
    }

    /// Whether the stack exists only as the shell a change set leaves.
    fn in_review(
        &self,
        context: &RunContext,
        cloud: Option<&CloudHandover>,
        stack: &Stack,
    ) -> bool {
        self.status(context, cloud, stack)
            .ok()
            .flatten()
            .is_some_and(|s| {
                s.as_map()
                    .and_then(|s| s.get("StackStatus"))
                    .and_then(Value::as_str)
                    == Some("REVIEW_IN_PROGRESS")
            })
    }

    fn preview(
        &self,
        context: &RunContext,
        cloud: Option<&CloudHandover>,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<(Stack, Preview), RunError> {
        let (Some(_), Some(settings)) = (
            artifact.files.get(TEMPLATE_PATH),
            artifact.files.get(STACK_PATH),
        ) else {
            return Err(RunError::new(format!(
                "the artifact has no {TEMPLATE_PATH} and {STACK_PATH}; it was not compiled by this plugin"
            )));
        };
        let stack = Stack::read(settings)?;
        write_artifact(&context.work_dir, artifact)?;
        // Secrets reach CloudFormation as the values of NoEcho parameters,
        // read from a file only the user can read and named on the command
        // line by its path alone. The file lives until the change set has
        // been created; the change set keeps the values, as CloudFormation
        // keeps every parameter, and shows `****` for them.
        let secrets = secrets_file(context)?;

        let existing = self.status(context, cloud, &stack)?;
        let status = existing
            .as_ref()
            .and_then(Value::as_map)
            .and_then(|s| s.get("StackStatus"))
            .and_then(Value::as_str)
            .unwrap_or("");
        // A stack left in review by an earlier preview has never been
        // created, so the change set that creates it is still a CREATE.
        let new_stack = existing.is_none() || status == "REVIEW_IN_PROGRESS";
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let change_set = format!("meridian-{seconds}");

        log.out(&format!(
            "stack {}: asking CloudFormation what would change",
            stack.name
        ));
        let mut create = self
            .aws(context, cloud, &stack, "create-change-set")
            .args(["--change-set-name", &change_set])
            .args([
                "--change-set-type",
                if new_stack { "CREATE" } else { "UPDATE" },
            ])
            .args(["--template-body", &format!("file://{TEMPLATE_PATH}")]);
        if let Some(file) = &secrets {
            create = create.args(["--parameters", &format!("file://{}", file.path().display())]);
        }
        if !stack.capabilities.is_empty() {
            create = create
                .arg("--capabilities")
                .args(stack.capabilities.iter().cloned());
        }
        let created = create.run_ok("aws could not create a change set", log);
        drop(secrets);
        if let Err(refused) = created {
            // A refusal can still leave the shell of a stack that was never
            // created. One that exists only in review is ours to remove.
            if new_stack && self.in_review(context, cloud, &stack) {
                let _ = self.aws(context, cloud, &stack, "delete-stack").run(&NoLog);
            }
            return Err(refused);
        }

        // The wait fails when the change set does; the description says why.
        let _ = self
            .aws(context, cloud, &stack, "wait change-set-create-complete")
            .args(["--change-set-name", &change_set])
            .run(&NoLog)?;
        let described = self
            .aws(context, cloud, &stack, "describe-change-set")
            .args(["--change-set-name", &change_set])
            .args(["--output", "json"])
            .run_ok("aws could not describe the change set", log)?;
        let description = parse(&described, "the change set")?;
        let field = |key: &str| {
            description
                .as_map()
                .and_then(|m| m.get(key))
                .and_then(Value::as_str)
                .unwrap_or("")
        };

        let preview = Preview {
            change_set,
            new_stack,
            changes: read_changes(&description, &stack.resources),
        };
        if field("Status") == "FAILED" {
            let reason = field("StatusReason");
            let nothing_to_do = reason.contains("didn't contain changes")
                || reason.contains("No updates are to be performed");
            if !nothing_to_do {
                let reason = reason.to_owned();
                self.discard(context, cloud, &stack, &preview);
                return Err(RunError::new(format!(
                    "CloudFormation rejected the change set: {reason}"
                )));
            }
        }
        Ok((stack, preview))
    }

    /// Removes a change set that will not be executed, and the empty shell of
    /// a stack that creating it left behind.
    fn discard(
        &self,
        context: &RunContext,
        cloud: Option<&CloudHandover>,
        stack: &Stack,
        preview: &Preview,
    ) {
        let _ = self
            .aws(context, cloud, stack, "delete-change-set")
            .args(["--change-set-name", &preview.change_set])
            .run(&NoLog);
        if preview.new_stack {
            let _ = self.aws(context, cloud, stack, "delete-stack").run(&NoLog);
        }
    }

    /// The stack an artifact deploys, with the artifact written out.
    fn stack_of(context: &RunContext, artifact: &Artifact) -> Result<Stack, RunError> {
        let Some(settings) = artifact.files.get(STACK_PATH) else {
            return Err(RunError::new(format!(
                "the artifact has no {STACK_PATH}; it was not compiled by this plugin"
            )));
        };
        let stack = Stack::read(settings)?;
        write_artifact(&context.work_dir, artifact)?;
        Ok(stack)
    }

    /// What deleting the stack would remove: each of its resources, by the
    /// id the author wrote. Nothing when there is no such stack.
    fn removals(
        &self,
        context: &RunContext,
        cloud: Option<&CloudHandover>,
        stack: &Stack,
        log: &dyn Log,
    ) -> Result<Option<Vec<Change>>, RunError> {
        if self.status(context, cloud, stack)?.is_none() {
            return Ok(None);
        }
        let listed = self
            .aws(context, cloud, stack, "list-stack-resources")
            .args(["--output", "json"])
            .run_ok("aws could not list the stack's resources", log)?;
        let listed = parse(&listed, "the stack's resources")?;
        let summaries = listed
            .as_map()
            .and_then(|m| m.get("StackResourceSummaries"))
            .and_then(Value::as_list)
            .unwrap_or(&[]);
        Ok(Some(
            summaries
                .iter()
                .filter_map(|summary| {
                    let summary = summary.as_map()?;
                    let text = |key: &str| summary.get(key).and_then(Value::as_str).unwrap_or("");
                    if text("ResourceStatus") == "DELETE_COMPLETE" {
                        return None;
                    }
                    let logical = text("LogicalResourceId");
                    Some(Change {
                        resource: stack
                            .resources
                            .get(logical)
                            .cloned()
                            .unwrap_or(logical.to_owned()),
                        action: ChangeAction::Delete,
                        summary: text("ResourceType").to_owned(),
                    })
                })
                .collect(),
        ))
    }

    fn read_outputs(
        &self,
        context: &RunContext,
        cloud: Option<&CloudHandover>,
        stack: &Stack,
    ) -> Result<Vec<Output>, RunError> {
        let Some(described) = self.status(context, cloud, stack)? else {
            return Err(RunError::new(format!(
                "there is no stack named {}, so it has no outputs",
                stack.name
            )));
        };
        let outputs = described
            .as_map()
            .and_then(|s| s.get("Outputs"))
            .and_then(Value::as_list)
            .unwrap_or(&[]);
        Ok(outputs
            .iter()
            .filter_map(|output| {
                let output = output.as_map()?;
                let key = output.get("OutputKey")?.as_str()?;
                Some(Output {
                    name: stack.outputs.get(key).cloned().unwrap_or(key.to_owned()),
                    value: output.get("OutputValue").cloned().unwrap_or(Value::Null),
                    sensitive: false,
                })
            })
            .collect())
    }
}

/// The run's secrets as a CloudFormation parameters file, `[{"ParameterKey":
/// ..., "ParameterValue": ...}]`, in a private file; nothing when the run
/// has none.
fn secrets_file(context: &RunContext) -> Result<Option<SecretFile>, RunError> {
    if context.secrets.is_empty() {
        return Ok(None);
    }
    context
        .secrets
        .json_file_shaped("[", ",", "]\n", "parameters.json", |name| {
            (
                format!(
                    "{{\"ParameterKey\":{},\"ParameterValue\":\"",
                    Value::String(crate::secret_parameter(name).unwrap_or_default()).canonical()
                ),
                "\"}".to_owned(),
            )
        })
        .map(Some)
        .map_err(|e| RunError::new(format!("writing the parameters file: {e}")))
}

/// The resources that failed in the stack's last operation, from
/// `describe-stack-events`: newest first, back to the stack's own
/// `User Initiated` event. A resource CloudFormation cancelled because
/// another failed is `dependency-failed`.
fn read_failed_events(json: &str, resources: &BTreeMap<String, String>) -> Vec<Failure> {
    let Ok(value) = decode_value(json.trim().as_bytes()) else {
        return Vec::new();
    };
    let events = value
        .as_map()
        .and_then(|m| m.get("StackEvents"))
        .and_then(Value::as_list)
        .unwrap_or(&[]);
    let mut failures: Vec<Failure> = Vec::new();
    for event in events {
        let Some(event) = event.as_map() else {
            continue;
        };
        let text = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or("");
        let status = text("ResourceStatus");
        let reason = text("ResourceStatusReason");
        if text("ResourceType") == "AWS::CloudFormation::Stack" {
            if status.ends_with("_IN_PROGRESS") && reason == "User Initiated" {
                break;
            }
            continue;
        }
        if !status.ends_with("_FAILED") {
            continue;
        }
        let logical = text("LogicalResourceId");
        let resource = resources
            .get(logical)
            .cloned()
            .unwrap_or(logical.to_owned());
        if failures.iter().any(|f| f.resource == resource) {
            continue;
        }
        let lower = reason.to_ascii_lowercase();
        let cause = if lower.contains("cancelled") {
            Cause::DependencyFailed
        } else if lower.contains("not authorized") || lower.contains("accessdenied") {
            Cause::AuthFailed
        } else {
            Cause::from_message(reason).unwrap_or(Cause::ResourceFailed)
        };
        failures.push(
            Failure::new(cause, resource, reason.lines().next().unwrap_or_default()).code(status),
        );
    }
    // Oldest first: the failure that started it leads.
    failures.reverse();
    failures
}

/// Reads `detect-stack-resource-drift` into whether the resource exists and
/// its actual properties.
fn read_drift(drift: &Value) -> Result<(bool, meridian_sdk::Data), RunError> {
    let detail = drift
        .as_map()
        .and_then(|m| m.get("StackResourceDrift"))
        .and_then(Value::as_map)
        .ok_or_else(|| {
            RunError::new("the resource's drift could not be read: no StackResourceDrift")
        })?;
    let text = |key: &str| detail.get(key).and_then(Value::as_str).unwrap_or("");
    if text("StackResourceDriftStatus") == "DELETED" {
        return Ok((false, meridian_sdk::Data::new()));
    }
    let actual = match text("ActualProperties") {
        "" => meridian_sdk::Data::new(),
        json => decode_map(json.as_bytes()).map_err(|e| {
            RunError::new(format!("the resource's properties could not be read: {e}"))
        })?,
    };
    Ok((true, actual))
}

fn parse(finished: &Finished, what: &str) -> Result<Value, RunError> {
    decode_value(finished.stdout.trim().as_bytes())
        .map_err(|e| RunError::new(format!("{what} could not be read: {e}")))
}

/// Reads the changes of a described change set.
fn read_changes(description: &Value, resources: &BTreeMap<String, String>) -> Vec<Change> {
    let changes = description
        .as_map()
        .and_then(|m| m.get("Changes"))
        .and_then(Value::as_list)
        .unwrap_or(&[]);
    changes
        .iter()
        .filter_map(|change| {
            let change = change.as_map()?.get("ResourceChange")?.as_map()?;
            let text = |key: &str| change.get(key).and_then(Value::as_str).unwrap_or("");
            let mut summary = text("ResourceType").to_owned();
            let action = match (text("Action"), text("Replacement")) {
                ("Add", _) => ChangeAction::Create,
                ("Import", _) => {
                    summary.push_str(", imported");
                    ChangeAction::Create
                }
                ("Remove", _) => ChangeAction::Delete,
                ("Modify", "True") => ChangeAction::Replace,
                ("Modify", "Conditional") => {
                    summary.push_str(", may be replaced");
                    ChangeAction::Update
                }
                ("Modify", _) => ChangeAction::Update,
                _ => return None,
            };
            let logical = text("LogicalResourceId");
            Some(Change {
                resource: resources
                    .get(logical)
                    .cloned()
                    .unwrap_or(logical.to_owned()),
                action,
                summary,
            })
        })
        .collect()
}

impl Runner for CloudFormationRunner {
    fn debug_levels(&self) -> &'static [meridian_sdk::debug::DebugLevel] {
        DEBUG
    }

    fn settings(&self) -> Vec<Setting> {
        settings()
    }

    fn operations(&self) -> Operations {
        Operations::ALL
    }

    fn saves_plans(&self) -> bool {
        true
    }

    fn plan(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Plan, RunError> {
        // A cloud credential reaches the tool in the environment of every
        // call of the stage; the files a provider reads live to the end of it.
        let cloud = cloud_for(context.credential.as_ref(), &crate::CLOUD_TAKES)?;
        let cloud = cloud.as_ref();
        let (stack, preview) = self.preview(context, cloud, artifact, log)?;
        // The change set is CloudFormation's own saved plan: it stays, and
        // its name is what `meridian plan --out` keeps. The values it holds
        // stay with CloudFormation, so the name can be kept anywhere.
        let saved = if context.save_plan {
            log.out(&format!(
                "stack {}: keeping the change set {} for `meridian apply --plan`",
                stack.name, preview.change_set
            ));
            Some(SavedPlan::new(preview.to_json()))
        } else {
            self.discard(context, cloud, &stack, &preview);
            None
        };
        Ok(Plan {
            changes: preview.changes,
            unknown: false,
            saved,
        })
    }

    fn apply(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Applied, RunError> {
        // A cloud credential reaches the tool in the environment of every
        // call of the stage; the files a provider reads live to the end of it.
        let cloud = cloud_for(context.credential.as_ref(), &crate::CLOUD_TAKES)?;
        let cloud = cloud.as_ref();
        let (stack, preview) = match &context.saved_plan {
            // The change set a plan kept is executed as it is. CloudFormation
            // refuses one whose stack has been changed since.
            Some(saved) => {
                let Some(settings) = artifact.files.get(STACK_PATH) else {
                    return Err(RunError::new(format!(
                        "the artifact has no {STACK_PATH}; it was not compiled by this plugin"
                    )));
                };
                let stack = Stack::read(settings)?;
                write_artifact(&context.work_dir, artifact)?;
                let preview = Preview::from_saved(saved)?;
                log.out(&format!(
                    "stack {}: executing the change set {} that `meridian plan --out` kept",
                    stack.name, preview.change_set
                ));
                (stack, preview)
            }
            None => self.preview(context, cloud, artifact, log)?,
        };
        if preview.changes.is_empty() {
            self.discard(context, cloud, &stack, &preview);
            log.out(&format!("stack {}: nothing to change", stack.name));
        } else {
            log.out(&format!(
                "stack {}: applying {} changes",
                stack.name,
                preview.changes.len()
            ));
            self.aws(context, cloud, &stack, "execute-change-set")
                .args(["--change-set-name", &preview.change_set])
                .run_ok("aws could not execute the change set", log)?;
            let wait = if preview.new_stack {
                "wait stack-create-complete"
            } else {
                "wait stack-update-complete"
            };
            self.aws(context, cloud, &stack, wait)
                .run_ok(
                    "the stack did not reach a complete state; CloudFormation rolls a failed \
                     deployment back, and the stack's events say which resource failed",
                    log,
                )
                .map_err(|e| self.with_failures(e, context, cloud, &stack))?;
        }
        Ok(Applied {
            changes: preview.changes,
            outputs: self.read_outputs(context, cloud, &stack)?,
        })
    }

    fn outputs(&self, context: &RunContext) -> Result<Vec<Output>, RunError> {
        // A cloud credential reaches the tool in the environment of every
        // call of the stage; the files a provider reads live to the end of it.
        let cloud = cloud_for(context.credential.as_ref(), &crate::CLOUD_TAKES)?;
        let cloud = cloud.as_ref();
        let settings =
            std::fs::read_to_string(context.work_dir.join(STACK_PATH)).map_err(|_| {
                RunError::new(
                    "nothing has been applied for this document yet, so it has no outputs",
                )
            })?;
        self.read_outputs(context, cloud, &Stack::read(&settings)?)
    }

    fn inspects(&self) -> bool {
        true
    }

    /// The resource's properties as the cloud has them now, from
    /// `detect-stack-resource-drift`, which reads and changes nothing. Drift
    /// is measured against the stack's last template, not this document,
    /// so whether it is as declared is left to the comparison.
    fn inspect(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        resource: &str,
        _endpoint: &str,
    ) -> Result<meridian_sdk::Inspection, RunError> {
        let Some(settings) = artifact.files.get(STACK_PATH) else {
            return Err(RunError::new(format!(
                "the artifact has no {STACK_PATH}; it was not compiled by this plugin"
            )));
        };
        let stack = Stack::read(settings)?;
        let Some(logical) = stack
            .resources
            .iter()
            .find(|(_, id)| *id == resource)
            .map(|(logical, _)| logical.clone())
        else {
            return Err(RunError::new(format!(
                "{resource} compiles to no resource of its own in the stack ({})",
                meridian_sdk::rules::UNSUPPORTED_INSPECT.name
            )));
        };
        let cloud = cloud_for(context.credential.as_ref(), &crate::CLOUD_TAKES)?;
        let command = format!(
            "aws cloudformation detect-stack-resource-drift --stack-name {} --logical-resource-id {logical}",
            stack.name
        );
        let finished = self
            .aws(
                context,
                cloud.as_ref(),
                &stack,
                "detect-stack-resource-drift",
            )
            .args(["--logical-resource-id", &logical, "--output", "json"])
            .run(&NoLog)?;
        if !finished.success() {
            if finished.stderr.contains("does not exist") {
                return Ok(meridian_sdk::Inspection {
                    found: false,
                    in_desired_state: Some(false),
                    command,
                    ..Default::default()
                });
            }
            return Err(finished.into_error("aws could not read the resource"));
        }
        let drift = parse(&finished, "the resource's drift")?;
        let (found, actual) = read_drift(&drift)?;
        Ok(meridian_sdk::Inspection {
            found,
            actual,
            in_desired_state: if found { None } else { Some(false) },
            command,
        })
    }

    fn acts(&self) -> Vec<meridian_sdk::ActSchema> {
        meridian_sdk::notify::aws::acts(AWS_TYPES)
    }

    /// The resource's physical id from `describe-stack-resource`, then the
    /// action's own `aws` call, with the stack's region and credential.
    fn act(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        resource: &str,
        action: &str,
        log: &dyn Log,
    ) -> Result<meridian_sdk::Acted, RunError> {
        use meridian_sdk::notify::aws;
        let Some(settings) = artifact.files.get(STACK_PATH) else {
            return Err(RunError::new(format!(
                "the artifact has no {STACK_PATH}; it was not compiled by this plugin"
            )));
        };
        let stack = Stack::read(settings)?;
        let Some(logical) = stack
            .resources
            .iter()
            .find(|(_, id)| *id == resource)
            .map(|(logical, _)| logical.clone())
        else {
            return Err(RunError::new(format!(
                "{resource} compiles to no resource of its own in the stack, so Meridian \
                 cannot {action} it"
            )));
        };
        let cloud = cloud_for(context.credential.as_ref(), &crate::CLOUD_TAKES)?;
        let described = self
            .aws(context, cloud.as_ref(), &stack, "describe-stack-resource")
            .args(["--logical-resource-id", &logical, "--output", "json"])
            .run_ok("aws could not read the resource", log)?;
        let detail = parse(&described, "the stack's resource")?;
        let field = |name: &str| {
            detail
                .as_map()
                .and_then(|m| m.get("StackResourceDetail"))
                .and_then(Value::as_map)
                .and_then(|d| d.get(name))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let (kind, physical) = (field("ResourceType"), field("PhysicalResourceId"));
        let args = aws::args(&kind, &physical, action, LAMBDA_RESULT).ok_or_else(|| {
            RunError::new(format!(
                "Meridian cannot {action} {resource} ({kind} {physical:?})"
            ))
        })?;
        let mut tool = Tool::new(&self.program)
            .args(args.iter().cloned())
            .dir(&context.work_dir)
            .env("AWS_PAGER", "")
            .capture_stdout();
        if !stack.region.is_empty() {
            tool = tool.args(["--region", &stack.region]);
        }
        let command = format!("aws {}", args.join(" "));
        let tool =
            CloudHandover::tell_if_any(cloud.as_ref(), tool.args(self.extra_args.iter().cloned()));
        let finished = tool
            .run_ok(&format!("aws could not {action} {resource}"), log)
            .map_err(|mut e| {
                e.command = command.clone();
                e
            })?;
        if let Some(why) = aws::failed(&kind, &finished.stdout) {
            let mut e = RunError::new(format!("{action} {resource}: {why}"));
            e.command = command;
            return Err(e);
        }
        Ok(meridian_sdk::Acted { command })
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
        let cloud = cloud_for(context.credential.as_ref(), &crate::CLOUD_TAKES)?;
        let stack = Self::stack_of(context, artifact)?;
        Ok(Plan {
            changes: self
                .removals(context, cloud.as_ref(), &stack, log)?
                .unwrap_or_default(),
            unknown: false,
            saved: None,
        })
    }

    /// Deletes the stack and waits until CloudFormation has removed it.
    fn destroy(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Vec<Change>, RunError> {
        let cloud = cloud_for(context.credential.as_ref(), &crate::CLOUD_TAKES)?;
        let cloud = cloud.as_ref();
        let stack = Self::stack_of(context, artifact)?;
        let Some(removals) = self.removals(context, cloud, &stack, log)? else {
            log.out(&format!("stack {}: there is no such stack", stack.name));
            return Ok(Vec::new());
        };
        log.out(&format!("stack {}: deleting the stack", stack.name));
        self.aws(context, cloud, &stack, "delete-stack")
            .run_ok("aws could not delete the stack", log)?;
        self.aws(context, cloud, &stack, "wait stack-delete-complete")
            .run_ok(
                "the stack was not deleted; its events say which resource CloudFormation \
                 could not remove",
                log,
            )
            .map_err(|e| self.with_failures(e, context, cloud, &stack))?;
        Ok(removals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drift_is_read_into_the_actual_properties() {
        let drift = decode_value(
            br#"{"StackResourceDrift":{"LogicalResourceId":"Logs","StackResourceDriftStatus":"MODIFIED",
              "ActualProperties":"{\"BucketName\":\"logs-1\",\"VersioningConfiguration\":{\"Status\":\"Suspended\"}}"}}"#,
        )
        .unwrap();
        let (found, actual) = read_drift(&drift).unwrap();
        assert!(found);
        assert_eq!(actual.get("BucketName"), Some(&Value::from("logs-1")));
        let deleted =
            decode_value(br#"{"StackResourceDrift":{"StackResourceDriftStatus":"DELETED"}}"#)
                .unwrap();
        assert_eq!(read_drift(&deleted).unwrap(), (false, Default::default()));
    }

    #[test]
    fn the_last_operations_failed_resources_are_read_from_the_stacks_events() {
        let events = r#"{"StackEvents": [
            {"LogicalResourceId": "shop", "ResourceType": "AWS::CloudFormation::Stack", "ResourceStatus": "UPDATE_ROLLBACK_IN_PROGRESS", "ResourceStatusReason": "The following resource(s) failed to create: [LogsBucket]."},
            {"LogicalResourceId": "Queue", "ResourceType": "AWS::SQS::Queue", "ResourceStatus": "CREATE_FAILED", "ResourceStatusReason": "Resource creation cancelled"},
            {"LogicalResourceId": "LogsBucket", "ResourceType": "AWS::S3::Bucket", "ResourceStatus": "CREATE_FAILED", "ResourceStatusReason": "shop-logs already exists"},
            {"LogicalResourceId": "shop", "ResourceType": "AWS::CloudFormation::Stack", "ResourceStatus": "UPDATE_IN_PROGRESS", "ResourceStatusReason": "User Initiated"},
            {"LogicalResourceId": "Old", "ResourceType": "AWS::S3::Bucket", "ResourceStatus": "CREATE_FAILED", "ResourceStatusReason": "an earlier run"}
        ]}"#;
        let resources = BTreeMap::from([("LogsBucket".to_owned(), "logs".to_owned())]);
        let failures = read_failed_events(events, &resources);
        let got: Vec<(&str, Cause, &str)> = failures
            .iter()
            .map(|f| (f.resource.as_str(), f.cause, f.tool_code.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("logs", Cause::ResourceFailed, "CREATE_FAILED"),
                ("Queue", Cause::DependencyFailed, "CREATE_FAILED"),
            ]
        );
        assert_eq!(failures[0].summary, "shop-logs already exists");
        assert!(read_failed_events("not json", &resources).is_empty());
    }
}
