//! One run, stage by stage: reading each document, compiling it, asking
//! the policy, handing the artifact to its tool, and recording what came
//! of it. [`run_selected`](crate::run_selected) drives it.

use super::*;

/// The teardown document that runs for `stage` in a destroy: the one stored
/// beside its source and attached to the bundle (decision 0062). The
/// resources the inverse of the source cannot express, and that the stored
/// document does not name either, come with it, to be named in the output.
/// `None` when nothing is stored, or for a target that destroys from its
/// tool's own state: the target's own `destroy` then runs (decisions 0048 and
/// 0061).
fn teardown_for(
    bundle: &Bundle,
    stage: Stage<'_>,
) -> (Option<ResourceSet>, Vec<meridian_ir::TeardownKept>) {
    let Stage::ResourceSet(source) = stage else {
        return (None, Vec::new());
    };
    if !meridian_ir::is_configuration_management(&source.spec.target) {
        return (None, Vec::new());
    }
    let Some(stored) = bundle.teardown(&source.metadata.name) else {
        return (None, Vec::new());
    };
    // A resource the user added to the teardown by hand is no longer left in
    // place, so it is not named.
    let kept = meridian_ir::teardown_document(source)
        .map(|(_, kept)| kept)
        .unwrap_or_default()
        .into_iter()
        .filter(|kept| !stored.spec.resources.iter().any(|r| r.id == kept.resource))
        .collect();
    (Some(stored.clone()), kept)
}

pub(crate) struct Run<'a> {
    pub(crate) bundle: &'a Bundle,
    pub(crate) registry: &'a Registry,
    pub(crate) mode: Mode,
    pub(crate) options: &'a Options,
    /// The outputs of each Infrastructure document, once known.
    pub(crate) outputs: BTreeMap<String, Vec<Output>>,
    /// The Infrastructure documents whose outputs could not be read in this
    /// run, so a hung or failing read is waited on and warned about once,
    /// however many imports name the document.
    pub(crate) unreadable: BTreeSet<String>,
    /// Sensitive values seen so far, masked out of everything shown.
    pub(crate) secrets: Vec<String>,
    /// Every stage's last apply, as read when the run started and as this
    /// run has changed it since.
    pub(crate) state: RunState,
    pub(crate) backend: Arc<dyn Backend>,
    pub(crate) run_id: String,
    /// The run this one continues, when it was asked to.
    pub(crate) resume: Option<Resumed>,
    pub(crate) warnings: Vec<String>,
    /// Every stage this run has handed to a tool to apply, in order, with
    /// what is needed to put it back.
    pub(crate) touched: Vec<rollback::Touched>,
    /// What the policy said about each stage the preflight asked about, and
    /// the artifact it was asked about.
    pub(crate) checked: BTreeMap<StageId, (String, Decisions)>,
    /// What the analyzers said about each stage the preflight put through
    /// them, and the artifact they looked at.
    pub(crate) analyzed: BTreeMap<StageId, (String, Vec<Analysis>)>,
    /// What each document compiled to in this run, for the stages that
    /// import a file from it.
    pub(crate) artifacts: BTreeMap<StageId, Artifact>,
    /// Whether this is an apply's first pass, which asks the policy about
    /// every stage it can and applies nothing.
    pub(crate) preflight: bool,
    /// The filter for the secrets the stage now running fetched, for what is
    /// said about a failure. Empty between stages.
    pub(crate) masker: Masker,
    /// The secrets of the stage now running that could not be locked in
    /// memory, and whether the run has already said so.
    pub(crate) unlocked: Vec<String>,
    pub(crate) warned_unlocked: bool,
    /// The notifies earlier stages of this run handed to each later stage
    /// (issue 262), with what a plan says of each.
    pub(crate) incoming: BTreeMap<StageId, Vec<(meridian_sdk::MeridianRun, ActionStatus)>>,
    /// The stages this run runs.
    pub(crate) in_run: Vec<StageId>,
    /// By document name, the resources a narrowed run acts on in that
    /// document because a kept resource of another one names them across
    /// documents (decision 0068).
    pub(crate) pulled: BTreeMap<String, BTreeSet<String>>,
}

/// A stage, compiled.
pub(crate) struct Compiled {
    /// The tree the target was handed.
    pub(crate) graph: meridian_sdk::ResourceGraph,
    pub(crate) emitted: meridian_sdk::Emitted,
    /// The machine the stage configures; empty when there is none.
    pub(crate) host: String,
    /// The values the stage's tool is handed.
    pub(crate) inputs: Data,
    /// The credential the host is reached with, when the document names
    /// one, with its secret fields as slots.
    pub(crate) credential: Option<meridian_ir::Credential>,
    /// The notifies the target's runner performs after the apply, taken
    /// out of the tree before it was compiled.
    pub(crate) meridian_run: Vec<meridian_sdk::MeridianRun>,
}

/// Why a stage did not compile, or cannot yet.
pub(crate) enum NotCompiled {
    Failed {
        reason: Reason,
        why: String,
        /// The stage's host, when it was worked out before the failure.
        host: String,
    },
    Deferred {
        waiting_on: StageId,
        output: String,
    },
}

/// A stage's document, as this run reads it.
pub(crate) enum Read {
    /// The document, holding only what will be compiled, what its
    /// conditions removed, and the secrets it reads. The secrets must
    /// outlive every use of the document.
    Kept {
        document: Box<Document>,
        removed: Vec<Removed>,
        secrets: Secrets,
    },
    /// The document's own `spec.when` was false.
    LeftOut {
        condition: String,
    },
    Failed(String),
}

/// Why a stage stopped before reaching the tool.
pub(crate) enum Halt {
    Failed(String),
    Deferred { waiting_on: StageId, output: String },
}

/// What a plan line says of a credential that opted in to a password.
const PASSWORD_NOTE: &str = "by password (allowPassword), not best practice";

/// The warning a plan gives for it, with what to use instead.
const PASSWORD_WARNING: &str = "uses a password (allowPassword): not best practice; a key, a \
                                token or a federated login is better";

/// The credential as a plan names it, with how it reaches the tool when
/// that is worth reviewing: a cloud credential goes in the tool's own
/// environment, rank 4 of the plan's channels, because the providers take
/// one no other way. Never any part of a secret.
fn credential_line(
    credential: &meridian_ir::Credential,
    endpoint: Option<&meridian_ir::Endpoint>,
) -> String {
    let mut summary = credential.summary();
    if credential.flag(meridian_secret::ALLOW_PASSWORD) {
        summary.push_str(&format!(", {PASSWORD_NOTE}"));
    }
    match endpoint {
        // An ambient one hands nothing secret, but its plain fields (a
        // profile, a region) still go the same way.
        Some(e)
            if e.r#type == meridian_ir::ENDPOINT_TYPE_CLOUD
                || meridian_ir::endpoint_takes_server(&e.r#type) =>
        {
            format!("{summary}, in the tool's environment")
        }
        // The cloud's sign-in tool reads it there and mints the cluster's
        // token at run time; no token is written down.
        Some(e) if e.from == meridian_ir::ENDPOINT_FROM_INFRASTRUCTURE => format!(
            "{summary}, cluster {} of {}, token minted at run time",
            e.cluster, e.r#ref
        ),
        _ => summary,
    }
}

/// Holds a cluster value an output returned to what it can be: an `https://`
/// address, a base64 certificate authority, a name or a location with no
/// character a kubeconfig or a command line would read as more.
fn check_cluster_value(what: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("it is empty".to_owned());
    }
    match what {
        "endpoint" => {
            let Some(rest) = value.strip_prefix("https://") else {
                return Err(format!("{value:?} is not an https:// address"));
            };
            let host = rest.split(['/', ':']).next().unwrap_or_default();
            if host.is_empty()
                || !rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-._:/[]".contains(c))
            {
                return Err(format!("{value:?} is not an address a kubeconfig can hold"));
            }
            Ok(())
        }
        "ca" => {
            let ok = value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c));
            if ok && value.len().is_multiple_of(4) {
                Ok(())
            } else {
                Err("it is not base64 (a certificate authority is base64-encoded PEM)".to_owned())
            }
        }
        _ => {
            let ok = value.len() <= 253
                && !value.starts_with('-')
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
            if ok {
                Ok(())
            } else {
                Err(format!(
                    "{value:?} holds a character a cluster {what} has no use for"
                ))
            }
        }
    }
}

impl Run<'_> {
    /// `None` when `target` takes the credential, by `takes` of its
    /// capabilities; otherwise the loaded targets that do, as a refusal
    /// lists them.
    fn refusing_credential(
        &self,
        target: &str,
        takes: impl Fn(&meridian_sdk::Capabilities) -> bool,
    ) -> Option<String> {
        if self
            .registry
            .target(target)
            .is_some_and(|t| takes(&t.info().capabilities))
        {
            return None;
        }
        let takers: Vec<&str> = self
            .registry
            .names()
            .into_iter()
            .filter(|name| {
                self.registry
                    .target(name)
                    .is_some_and(|t| takes(&t.info().capabilities))
            })
            .collect();
        Some(if takers.is_empty() {
            "no loaded target does".to_owned()
        } else {
            format!("targets that do: {}", takers.join(", "))
        })
    }

    pub(crate) fn stage(&mut self, stage: Stage<'_>, observer: &mut dyn Observer) -> StageReport {
        let mut report = self.stage_with_secrets(stage, observer);
        // Said once in a run: the reason is the machine's, not the stage's.
        let unlocked = std::mem::take(&mut self.unlocked);
        if !unlocked.is_empty() && !self.warned_unlocked {
            self.warned_unlocked = true;
            report.warnings.push(Warning {
                target: "secrets".to_owned(),
                resource: String::new(),
                msg: format!(
                    "{} could not be locked in memory and may reach swap. {} \
                     --strict-secrets makes this an error",
                    secrets::named(&unlocked),
                    secrets::RAISE_THE_LIMIT
                ),
            });
        }
        // The stage is over: its secrets are wiped now, not at the end of
        // the run, and so is the filter that held their forms.
        self.masker = Masker::new();
        report
    }

    fn stage_with_secrets(&mut self, stage: Stage<'_>, observer: &mut dyn Observer) -> StageReport {
        let id = stage.id();
        let mut report = StageReport {
            id: id.clone(),
            target: stage.target().to_owned(),
            plugin: PluginFacts::default(),
            host: String::new(),
            credential: String::new(),
            artifact: None,
            inputs: String::new(),
            warnings: Vec::new(),
            removed: Vec::new(),
            outcome: Outcome::Compiled,
            reason: None,
            done_before_failing: Vec::new(),
            failures: Vec::new(),
            previous_good: String::new(),
            policy: None,
            analyses: Vec::new(),
            actions: Vec::new(),
        };
        let fail = |mut report: StageReport, reason: Reason, why: String| {
            report.outcome = Outcome::Failed(why);
            report.reason = Some(reason);
            report
        };

        // What the document's conditions and interpolations come to. A
        // document its own `when` leaves out stops here, before a plugin is
        // even looked for.
        //
        // The first pass of an apply with a policy fetches no secret: one is
        // fetched once, at the turn of the stage that reads it. A document
        // that reads secrets cannot be decided without them, so the policy
        // is asked about it at its turn instead.
        if self.preflight && !stage.document().secrets().is_empty() {
            return report;
        }
        let (document, secrets) = match self.read(stage, !self.preflight) {
            Read::Kept {
                document,
                removed,
                secrets,
            } => {
                report.removed = removed;
                report.target = document.target().to_owned();
                self.unlocked = secrets.unlocked();
                (document, secrets)
            }
            Read::LeftOut { condition } => {
                // A plan that previewed this stage promised a change here;
                // leaving it out now would make the plan a lie.
                if let Some(planned) = self.planned(&id) {
                    if planned.status != PlannedStatus::LeftOut {
                        return fail(
                            report,
                            Reason::PlanDiffers,
                            format!(
                                "the plan {} this stage, and its spec.when ({condition}) now \
                                 leaves it out; take a new plan",
                                planned.status.as_str()
                            ),
                        );
                    }
                }
                report.outcome = Outcome::LeftOut { condition };
                return report;
            }
            Read::Failed(why) => return fail(report, Reason::CompileRefused, why),
        };
        let stage = Stage::of(&document);

        // A destroy leaves alone what it cannot remove, and what was never
        // made here.
        if self.destroying() {
            if let Some(target) = self.registry.target(stage.target()) {
                if !target.info().destroys {
                    report.outcome = Outcome::Kept(Kept::CannotDestroy);
                    return report;
                }
            }
            if self.state.get(&id).is_none() {
                report.outcome = Outcome::Kept(Kept::NeverApplied);
                return report;
            }
        }

        // A configuration management target destroys by running the
        // teardown document stored beside the source (decision 0062). A
        // document with none runs the target's own destroy (decisions 0048
        // and 0061).
        let (teardown, unremovable) = if self.destroying() {
            teardown_for(self.bundle, stage)
        } else {
            (None, Vec::new())
        };
        let compile_stage = match &teardown {
            Some(teardown) => Stage::ResourceSet(teardown),
            None => stage,
        };

        let Compiled {
            graph,
            emitted,
            host,
            mut inputs,
            credential,
            meridian_run,
        } = match self.compile(compile_stage, &secrets.names()) {
            Ok(compiled) => compiled,
            Err(NotCompiled::Failed { reason, why, host }) => {
                report.host = host;
                return fail(report, reason, why);
            }
            Err(NotCompiled::Deferred { waiting_on, output }) => {
                report.outcome = Outcome::Deferred { waiting_on, output };
                return report;
            }
        };
        let registry = self.registry;
        let target = registry
            .target(stage.target())
            .expect("the stage was compiled by its target");
        let info = target.info();
        report.plugin = PluginFacts {
            binary: info.path.clone(),
            sdk: info.sdk_version.clone(),
            tool: info.tool_version.clone(),
        };
        report.host = host;
        report.credential = credential
            .as_ref()
            .map(|c| credential_line(c, document.endpoint()))
            .unwrap_or_default();
        report.warnings = emitted.warnings;
        if let Some(c) = credential
            .as_ref()
            .filter(|c| c.flag(meridian_secret::ALLOW_PASSWORD))
        {
            report.warnings.push(Warning {
                target: stage.target().to_owned(),
                resource: String::new(),
                msg: format!("the credential {:?} {PASSWORD_WARNING}", c.name),
            });
        }
        // What the inverse could not express is named, so the user knows what
        // a destroy left in place and can add it to the teardown document.
        for kept in &unremovable {
            report.warnings.push(Warning {
                target: stage.target().to_owned(),
                resource: kept.resource.clone(),
                msg: format!(
                    "{}: {}",
                    meridian_sdk::rules::UNSUPPORTED_DESTROY.name,
                    kept.reason
                ),
            });
        }
        self.artifacts.insert(id.clone(), emitted.artifact.clone());
        report.artifact = Some(emitted.artifact.clone());

        // The analyzers look at what the document compiled to, before any
        // tool does. The first pass of an apply has looked already when the
        // artifact is the same.
        if !self.options.analyzers.is_empty() {
            let hash = artifact_hash(&emitted.artifact);
            let known = self
                .analyzed
                .get(&id)
                .filter(|(looked_at, _)| *looked_at == hash)
                .map(|(_, analyses)| analyses.clone());
            report.analyses = match known {
                Some(analyses) => analyses,
                None => {
                    let analyses = self.analyze(&stage, &report, info.category, &graph);
                    if self.preflight {
                        self.analyzed.insert(id.clone(), (hash, analyses.clone()));
                    }
                    analyses
                }
            };
            if let Some((reason, why)) = self.found_wanting(&report.analyses) {
                return fail(report, reason, why);
            }
        }
        if self.mode == Mode::Compile {
            return report;
        }

        // What the stage is handed from other documents. Compiling needs
        // none of it: the values reach the tool, not the artifact.
        if let Some(document) = stage.in_bundle(self.bundle) {
            match self.imports_of(document) {
                Ok(imports) => inputs.extend(imports),
                Err(NotCompiled::Failed { reason, why, .. }) => return fail(report, reason, why),
                Err(NotCompiled::Deferred { waiting_on, output }) => {
                    report.outcome = Outcome::Deferred { waiting_on, output };
                    return report;
                }
            }
        }

        let operations = target.info().operations;
        let options = self.options;
        let asked = options
            .policy
            .as_ref()
            .filter(|_| matches!(self.mode, Mode::Plan | Mode::Apply) && !self.destroying());
        if self.mode == Mode::Plan && !operations.plan {
            // Compiling is still a result worth having; the target just
            // cannot say what applying it would change. A policy is still
            // asked, about what the document compiled to. Every notify it
            // makes on another document may run.
            if !self.options.destroy {
                self.hand_on(&document, &[], true, &mut report);
            }
            if let Some(policy) = asked {
                let decisions = self.decide(policy, &stage, &report, info.category, &graph, None);
                report.policy = Some(decisions.clone());
                if !decisions.allowed() {
                    return fail(report, Reason::PolicyDenied, denial(&decisions));
                }
            }
            return report;
        }
        let hash = artifact_hash(&emitted.artifact);
        // An apply from a saved plan applies what was planned, or nothing:
        // the document must still compile to the very artifact the plan was
        // taken for. A stage the plan could not preview is applied as any
        // apply would, and the report says it was not checked.
        let mut saved_plan = None;
        if let Some(planned) = self.planned(&id) {
            match planned.status {
                PlannedStatus::Deferred => report.warnings.push(Warning {
                    target: "plan".to_owned(),
                    resource: String::new(),
                    msg: "the plan could not preview this stage, which waited on an output \
                          that did not exist yet, so its artifact was not checked against \
                          the plan"
                        .to_owned(),
                }),
                _ if planned.artifact_hash != hash => {
                    let data = self.changed_data();
                    return fail(
                        report,
                        Reason::PlanDiffers,
                        format!(
                            "the document no longer compiles to what was planned (the plan \
                             has {}, and it now compiles to {hash}){data}; take a new plan",
                            if planned.artifact_hash.is_empty() {
                                "no artifact".to_owned()
                            } else {
                                planned.artifact_hash.clone()
                            }
                        ),
                    );
                }
                _ => {}
            }
            if info.saves_plans {
                saved_plan = planned.saved_for_apply();
            }
        }
        // A tool that saved no plan applies whatever the live system now
        // needs, which may be more than was planned: it is planned again
        // just before the apply, and must show the same changes (decision
        // 0059). One that cannot say what it would change cannot be checked.
        let guard = match self.planned(&id) {
            Some(planned)
                if self.mode == Mode::Apply
                    && !self.destroying()
                    && saved_plan.is_none()
                    && matches!(
                        planned.status,
                        PlannedStatus::Planned | PlannedStatus::Compiled
                    ) =>
            {
                Some((
                    planned.unknown || planned.status == PlannedStatus::Compiled,
                    planned.changes.clone(),
                ))
            }
            _ => None,
        };
        // What was last applied here, if anything was.
        let last = self.state.get(&id).cloned();
        if self.mode == Mode::Drift {
            if last.is_none() {
                report.outcome = Outcome::Drift(Drift::NeverApplied);
                return report;
            }
            if !operations.plan {
                report.outcome = Outcome::Drift(Drift::Unknown);
                return report;
            }
        }
        // An inspection reads one resource of a target that can, on the
        // step's own machine.
        let mut inspecting = None;
        if self.mode == Mode::Inspect {
            let ask = options
                .inspect
                .as_ref()
                .expect("an inspection runs only the step it names");
            if !info.inspects {
                return fail(
                    report,
                    Reason::NotSupported,
                    format!(
                        "target {:?} cannot read one resource ({}); {}",
                        stage.target(),
                        meridian_sdk::rules::UNSUPPORTED_INSPECT.name,
                        meridian_sdk::rules::UNSUPPORTED_INSPECT.hint
                    ),
                );
            }
            let Some(declared) = graph.resources.iter().find(|r| r.id == ask.resource) else {
                return fail(
                    report,
                    Reason::CompileRefused,
                    format!(
                        "{} declares {:?}, and its `when` leaves it out of this run, so there \
                         is nothing to read",
                        id.name, ask.resource
                    ),
                );
            };
            if !ask.endpoint.is_empty() && ask.endpoint != report.host {
                let configures = if report.host.is_empty() {
                    "no machine".to_owned()
                } else {
                    report.host.clone()
                };
                return fail(
                    report,
                    Reason::CompileRefused,
                    format!("{} configures {configures}, not {}", id.name, ask.endpoint),
                );
            }
            inspecting = Some((declared.clone(), ask.resource.clone()));
        }
        if self.mode == Mode::Apply && !operations.apply {
            return fail(
                report,
                Reason::NotSupported,
                format!(
                    "target {:?} only compiles, so Meridian cannot apply this document; \
                     use `meridian compile` and apply the result with the tool itself",
                    stage.target()
                ),
            );
        }

        // The value of each secret a param holds, for the tool. The target
        // declared it takes them, or the read would have stopped.
        let handed = match secrets::handed(&graph, secrets.table()) {
            Ok(handed) => handed,
            Err(why) => return fail(report, Reason::CompileRefused, why),
        };
        let held = match secrets::handed_credential(credential.as_ref(), secrets.table()) {
            Ok(held) => held,
            Err(why) => return fail(report, Reason::CompileRefused, why),
        };
        // A narrowed run acts on only part of the artifact: the resources it
        // names, and unless `--exact`, the ones they depend on in this
        // document. A tool that pulls a dependency in itself does so in its
        // own way; these are the ones Meridian knows, so a tool that does
        // not (Chef `-o`, Salt `state.sls_id`, a single DSC instance) is
        // handed them too.
        // The values the tool is handed, hashed: the record keeps no value,
        // and `diagnose --against` only needs to know whether they changed.
        // A sensitive value is left out: an unkeyed digest of one in a record
        // that is shared would let anyone confirm a guess of it offline.
        let sensitive = self.sensitive_inputs(stage, compile_stage);
        report.inputs = inputs_hash(
            &inputs
                .iter()
                .filter(|(name, _)| !sensitive.contains(name.as_str()))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        );
        let mut context =
            match self.context(&id, stage.target(), &report.host, inputs, handed, held) {
                Ok(context) => context,
                Err(why) => return fail(report, Reason::StateFailed, why),
            };
        let narrow = stage_narrowing(self.options.narrow.as_ref(), &self.pulled, &stage);
        context.narrow = narrowing_for(&graph, narrow.as_ref());
        context.saved_plan = saved_plan;
        // More of the tool's own output, when asked for this stage. Its lines
        // are masked as every tool line is.
        if options.tool_debug > 0 && options.debugs(&id) {
            if info.debug_levels.is_empty() {
                report.warnings.push(Warning {
                    target: stage.target().to_owned(),
                    resource: String::new(),
                    msg: format!(
                        "target {:?} has no debug output, so --tool-debug changes nothing for {}",
                        stage.target(),
                        id.name
                    ),
                });
            } else {
                context.debug_level = options.tool_debug;
            }
        }
        // A plan that will be written asks each tool that can for the plan
        // it saved, so the apply can carry out exactly that. A narrowed plan
        // is not written: it covers part of the step, and an apply from it
        // would be taken for the whole.
        context.save_plan = self.mode == Mode::Plan
            && options.save_plan
            && info.saves_plans
            && self.options.narrow.is_none();

        // A narrowed run acts on only part of the artifact. Its tool includes
        // what it must (a resource's own dependencies), but Meridian does not:
        // a narrowed apply is not the whole step, so it is not recorded as
        // applied and is kept out of rollback, which would otherwise put back
        // more than the run touched.
        let narrowed = context.narrow.as_ref().is_some_and(|n| n.is_narrowed());
        if narrowed && self.mode == Mode::Apply {
            let what = match &context.narrow {
                Some(n) if !n.endpoints.is_empty() && !n.resources.is_empty() => {
                    "endpoints and resources".to_owned()
                }
                Some(n) if !n.endpoints.is_empty() => "endpoints".to_owned(),
                _ => "resources".to_owned(),
            };
            report.warnings.push(Warning {
                target: stage.target().to_owned(),
                resource: String::new(),
                msg: format!(
                    "this apply was narrowed to {what}, so it is part of the step and is not \
                     recorded as applied: a full apply still has work to do"
                ),
            });
        }
        if let Some(n) = context.narrow.as_ref().filter(|n| n.exact) {
            report.warnings.push(Warning {
                target: stage.target().to_owned(),
                resource: String::new(),
                msg: format!(
                    "--exact runs only the named resource(s) {}; the tool still includes \
                     whatever it must for them to exist",
                    n.resources.join(", ")
                ),
            });
        }

        // A resumed run leaves alone what the run it continues already
        // applied, as long as the document still compiles to the same thing.
        if let Some(applied_in) = self.already_applied(&id, &hash, operations.outputs) {
            report.outcome = Outcome::Skipped { applied_in };
            return report;
        }
        // What the tool prints is searched for every sensitive output of
        // earlier stages and for every secret this stage fetched, however
        // the tool came to print it.
        let sensitive = self.secrets.clone();
        let masker = secrets.masker();
        self.masker = secrets.masker();
        let mut log = |mut line: LogLine| {
            line.text = masker.mask(&mask(&line.text, &sensitive));
            observer.log(&id, &line);
        };

        // Ask the policy, unless the first pass already asked about this
        // very artifact.
        let mut planned: Option<Plan> = None;
        if let Some(policy) = asked {
            let known = self
                .checked
                .get(&id)
                .filter(|(checked, _)| *checked == hash)
                .map(|(_, decisions)| decisions.clone());
            let decisions = match known {
                Some(decisions) => decisions,
                None => {
                    if operations.plan {
                        match target.plan_with(
                            &context,
                            &emitted.artifact,
                            &mut log,
                            &self.options.stop,
                        ) {
                            Ok(plan) => planned = Some(plan),
                            // What cannot be previewed yet, because an
                            // earlier stage has to be applied first, is
                            // asked about at its turn.
                            Err(_) if self.preflight => return report,
                            Err(e) => return fail(report, reason_of(&e), self.describe(e)),
                        }
                    }
                    self.decide(
                        policy,
                        &stage,
                        &report,
                        info.category,
                        &graph,
                        planned.as_ref(),
                    )
                }
            };
            report.policy = Some(decisions.clone());
            if !decisions.allowed() {
                return fail(report, Reason::PolicyDenied, denial(&decisions));
            }
            if self.preflight {
                self.checked.insert(id.clone(), (hash.clone(), decisions));
            }
        }
        if self.preflight {
            return report;
        }

        // An interrupt that arrived while the stage was compiling stops it
        // here, before a tool is started that would only be stopped again.
        if self.interrupted() && self.mode != Mode::Compile {
            return fail(
                report,
                Reason::Interrupted,
                "interrupted: the run was stopped before the tool was started".to_owned(),
            );
        }
        let stop = &self.options.stop;

        let plan_now = match planned.take() {
            Some(plan) if self.mode == Mode::Plan => Some(Ok(plan)),
            _ => None,
        };
        match self.mode {
            Mode::Plan if self.options.destroy => {
                // The stored document's own plan: what running it removes.
                let planned = if teardown.is_some() {
                    target.plan_with(&context, &emitted.artifact, &mut log, stop)
                } else {
                    target.plan_destroy_with(&context, &emitted.artifact, &mut log, stop)
                };
                match planned {
                    Ok(plan) => report.outcome = Outcome::Planned(plan),
                    Err(e) => return fail(report, reason_of(&e), self.describe(e)),
                }
            }
            Mode::Plan => match plan_now
                .unwrap_or_else(|| target.plan_with(&context, &emitted.artifact, &mut log, stop))
            {
                Ok(plan) => {
                    let pending = self.pending(&id);
                    report.actions = act::planned(&meridian_run, &plan, &pending, &order(&graph));
                    for action in &mut report.actions {
                        let may = self.handed(&id).iter().any(|(run, status)| {
                            *status == ActionStatus::May
                                && run.resource == action.resource
                                && run.action == action.action
                        });
                        if may {
                            action.status = ActionStatus::May;
                        }
                    }
                    self.hand_on(&document, &plan.changes, plan.unknown, &mut report);
                    report.outcome = Outcome::Planned(plan);
                }
                Err(e) => {
                    report.failures = self.failures(&e, &document);
                    return fail(report, reason_of(&e), self.describe(e));
                }
            },
            Mode::Destroy => {
                // Running the stored document removes what the source made;
                // its own artifact is the inverse. A document with none runs
                // the tool's own destroy, as decision 0048 says.
                let outcome = if teardown.is_some() {
                    target
                        .apply_with(&context, &emitted.artifact, &mut log, stop)
                        .map(|applied| applied.changes)
                } else {
                    target.destroy_with(&context, &emitted.artifact, &mut log, stop)
                };
                match outcome {
                    Ok(changes) => {
                        self.forget(&id);
                        report.outcome = Outcome::Destroyed { changes };
                    }
                    Err(e) => {
                        match &e {
                            RunFailure::Tool(tool) => {
                                report.done_before_failing = tool.changes.clone();
                            }
                            RunFailure::Stopped(stopped) => {
                                report.done_before_failing = stopped.changes.clone();
                            }
                            RunFailure::Plugin(_) => {}
                        }
                        report.failures = self.failures(&e, &document);
                        return fail(report, reason_of(&e), self.describe(e));
                    }
                }
            }
            Mode::Drift => match target.plan_with(&context, &emitted.artifact, &mut log, stop) {
                Ok(plan) => {
                    let last = last.unwrap_or_default();
                    // A narrowed apply ran part of the step against this
                    // artifact: the rest is waiting, not drift, so `partial`
                    // means the world is not yet the artifact's.
                    let same = last.applied && !last.partial && last.artifact_hash == hash;
                    report.outcome = Outcome::Drift(if plan.unknown {
                        Drift::Unknown
                    } else if !same {
                        Drift::Pending {
                            changes: plan.changes,
                            last_apply_failed: !last.applied,
                        }
                    } else if plan.changes.is_empty() {
                        Drift::InSync
                    } else {
                        Drift::Drifted(plan.changes)
                    });
                }
                Err(e) => {
                    report.failures = self.failures(&e, &document);
                    return fail(report, reason_of(&e), self.describe(e));
                }
            },
            Mode::Apply => {
                if let Some((unknown_then, changes_then)) = guard {
                    let mut unknown = unknown_then || !operations.plan;
                    if !unknown {
                        let now = match planned.take() {
                            Some(plan) => plan,
                            None => {
                                match target.plan_with(&context, &emitted.artifact, &mut log, stop)
                                {
                                    Ok(plan) => plan,
                                    Err(e) => {
                                        report.failures = self.failures(&e, &document);
                                        return fail(report, reason_of(&e), self.describe(e));
                                    }
                                }
                            }
                        };
                        unknown = now.unknown;
                        let differs = plan::differences(&changes_then, &now.changes);
                        if !unknown && !differs.is_empty() {
                            return fail(
                                report,
                                Reason::PlanDiffers,
                                format!(
                                    "the tool would not do what was planned: {}; take a new \
                                     plan",
                                    differs.join("; ")
                                ),
                            );
                        }
                    }
                    if unknown && !self.options.accept_unknown {
                        return fail(
                            report,
                            Reason::PlanUnchecked,
                            format!(
                                "target {:?} cannot say what an apply would change, so it \
                                 cannot be checked against the plan; --accept-unknown \
                                 applies it unchecked",
                                stage.target()
                            ),
                        );
                    }
                    if unknown {
                        report.warnings.push(Warning {
                            target: "plan".to_owned(),
                            resource: String::new(),
                            msg: "the tool cannot say what it would change, so this stage \
                                  was applied without being checked against the plan \
                                  (--accept-unknown)"
                                .to_owned(),
                        });
                    }
                }
                report.previous_good = last.map(|l| l.last_good).unwrap_or_default();
                // Kept without the stage's secrets, which are wiped when the
                // stage ends; a rollback fetches them again at its turn.
                if !narrowed {
                    self.touched.push(rollback::Touched {
                        id: id.clone(),
                        target: stage.target().to_owned(),
                        context: RunContext {
                            secrets: meridian_sdk::Secrets::none(),
                            credential: None,
                            ..context.clone()
                        },
                        previous: report.previous_good.clone(),
                        attempted: hash.clone(),
                        masker: Masker::new(),
                    });
                }
                let outcome = target.apply_with(&context, &emitted.artifact, &mut log, stop);
                let pending = self.pending(&id);
                match outcome {
                    Ok(mut applied) => {
                        // A tool that hands a sensitive value straight back
                        // as an output has not made it any less sensitive.
                        for output in &mut applied.outputs {
                            if let Value::String(text) = &output.value {
                                if self.secrets.iter().any(|secret| secret == text) {
                                    output.sensitive = true;
                                }
                            }
                        }
                        self.record(&id, stage.target(), &hash, !narrowed, narrowed);
                        if !narrowed {
                            self.snapshot(&id, &emitted.artifact, &report.previous_good);
                        }
                        // A narrowed run returned the outputs of what it
                        // touched, not the step's: later stages and a resume
                        // keep reading the ones the step last produced.
                        if !narrowed {
                            self.learn(&id, &applied.outputs);
                        }
                        // The triggered actions are recorded before any
                        // runs, so a run that dies between leaves them for
                        // the next apply.
                        let runs = act::triggered(
                            &meridian_run,
                            &applied.changes,
                            &pending,
                            &order(&graph),
                        );
                        self.set_pending(&id, runs.clone());
                        let (actions, failures, why) = self.act(
                            target,
                            &context,
                            &emitted.artifact,
                            &id,
                            &document,
                            runs,
                            &mut log,
                        );
                        report.actions = actions;
                        self.hand_on(&document, &applied.changes, false, &mut report);
                        if let Some((reason, why)) = why {
                            report.done_before_failing = applied.changes;
                            report.failures = failures;
                            return fail(report, reason, why);
                        }
                        report.outcome = Outcome::Applied {
                            changes: applied.changes,
                            outputs: applied.outputs,
                            partial: narrowed,
                        };
                    }
                    Err(e) => {
                        self.record(&id, stage.target(), &hash, false, false);
                        // The artifact the failed tool was handed is kept, so
                        // that `diagnose --against` can compare it with the
                        // last good run file by file rather than by hash. It
                        // is kept beside the one a rollback goes back to, not
                        // in place of it.
                        self.snapshot(&id, &emitted.artifact, &report.previous_good);
                        match &e {
                            RunFailure::Tool(tool) => {
                                report.done_before_failing = tool.changes.clone();
                            }
                            RunFailure::Stopped(stopped) => {
                                report.done_before_failing = stopped.changes.clone();
                            }
                            RunFailure::Plugin(_) => {}
                        }
                        // What the failed apply did still triggers; it runs
                        // at the next apply.
                        let runs = act::triggered(
                            &meridian_run,
                            &report.done_before_failing,
                            &pending,
                            &order(&graph),
                        );
                        self.set_pending(&id, runs.clone());
                        report.actions = runs
                            .iter()
                            .map(|r| ActionReport {
                                notifier: r.notifier.clone(),
                                resource: r.resource.clone(),
                                action: r.action.clone(),
                                status: ActionStatus::Pending,
                                command: String::new(),
                            })
                            .collect();
                        let done = report.done_before_failing.clone();
                        self.hand_on(&document, &done, false, &mut report);
                        report.failures = self.failures(&e, &document);
                        return fail(report, reason_of(&e), self.describe(e));
                    }
                }
            }
            Mode::Inspect => {
                let (declared, resource) =
                    inspecting.expect("an inspection found its resource above");
                let endpoint = report.host.clone();
                match target.inspect(&context, &emitted.artifact, &resource, &endpoint) {
                    Ok(read) => {
                        let masked = |text: &str| masker.mask(&mask(text, &sensitive));
                        report.outcome = Outcome::Inspected(Box::new(inspect::compare(
                            &declared, &endpoint, read, masked,
                        )));
                    }
                    Err(e) => {
                        report.failures = self.failures(&e, &document);
                        return fail(report, reason_of(&e), self.describe(e));
                    }
                }
            }
            Mode::Compile | Mode::Rollback => {}
        }
        report
    }

    /// Compiles a stage: settles what is the core's to settle, works out
    /// the host, builds the tree and hands it to the target. No tool is
    /// asked to change anything.
    /// Decides everything the core decides about a document: its conditions
    /// and its interpolations, the target among them.
    ///
    /// With `fetch`, the document's secrets are fetched: that is for a stage
    /// at its own turn, exactly once, and only in a run that drives a tool.
    /// A document its own `when` leaves out without reading a secret fetches
    /// nothing. Without `fetch` the document is read as `compile` reads it:
    /// a secret in a param is written as what stands for it, and a
    /// condition that reads one cannot be decided.
    fn read(&self, stage: Stage<'_>, fetch: bool) -> Read {
        let document = stage.document();
        let mut secrets = Secrets::declared(&document);
        // What the target's plugin declares of its tool's own expression
        // syntax, so that a value placed from data is literal to the tool
        // as well as to Meridian. A target no plugin provides gets only
        // Meridian's own escape, and is refused for want of a plugin later.
        let registry = self.registry;
        let escapes_for = |target: &str| {
            registry
                .target(target)
                .map(|t| t.info().placed_text.clone())
                .unwrap_or_default()
        };
        let mut resolution =
            meridian_ir::resolve_for(&document, &self.options.data, &secrets, &escapes_for);
        let fetches = fetch
            && self.mode != Mode::Compile
            && !document.secrets().is_empty()
            && !matches!(resolution, Ok(Resolution::Skipped { .. }));
        if fetches {
            let fetched = secrets::fetch(&document, &mut secrets).and_then(|()| {
                let unlocked = secrets.unlocked();
                if self.options.strict_secrets && !unlocked.is_empty() {
                    return Err(format!(
                        "{} could not be locked in memory and may reach swap, and \
                         --strict-secrets is set. {}",
                        secrets::named(&unlocked),
                        secrets::RAISE_THE_LIMIT
                    ));
                }
                Ok(())
            });
            resolution = match fetched {
                Ok(()) => {
                    meridian_ir::resolve_for(&document, &self.options.data, &secrets, &escapes_for)
                }
                Err(why) => Err(meridian_ir::Error {
                    pos: document.position().clone(),
                    path: "spec.secrets".to_owned(),
                    msg: why,
                }),
            };
        }
        let (mut document, removed) = match resolution {
            Ok(Resolution::Kept { document, removed }) => (*document, removed),
            Ok(Resolution::Skipped { condition }) => return Read::LeftOut { condition },
            Err(e) => return Read::Failed(e.to_string()),
        };

        // A secret in a param. A target that declares it takes one is handed
        // the secret as such: its emitter writes a reference to it into the
        // artifact, and `plan` and `apply` hand its runner the value by a
        // channel that is not the compiled files. For any other target, a
        // read that fetched nothing writes what stands for the secret, and a
        // read that fetched it stops here instead of writing a secret into
        // a file or dropping it silently.
        if let Some((resource, param)) = secrets::first_in_params(&document) {
            let takes_secrets = self
                .registry
                .target(document.target())
                .is_some_and(|target| target.info().capabilities.secrets);
            if takes_secrets {
                // Kept as it is: `Value::Secret`, which the plugin names.
            } else if !fetches {
                secrets::describe_in_params(&mut document, secrets.table());
            } else {
                let takers: Vec<&str> = self
                    .registry
                    .names()
                    .into_iter()
                    .filter(|name| {
                        self.registry
                            .target(name)
                            .is_some_and(|t| t.info().capabilities.secrets)
                    })
                    .collect();
                let takers = if takers.is_empty() {
                    "no loaded target does".to_owned()
                } else {
                    format!("targets that do: {}", takers.join(", "))
                };
                return Read::Failed(format!(
                    "resource {resource:?}: {param} holds a secret, and target {:?} does not \
                     take one: it has no private channel to hand a secret to its tool, so the \
                     value would be written into a file or dropped. A secret can still decide \
                     a when for it; {takers}",
                    document.target()
                ));
            }
        }
        // A credential named for the host. Only a target that declares it
        // takes one is handed it, in every mode: the artifact of any other
        // target would be run as whoever the tool is configured to be, which
        // is not what the document says.
        if let Some(name) = document
            .as_resource_set()
            .and_then(|d| d.spec.target_host.as_ref())
            .map(|th| th.credential.as_str())
            .filter(|name| !name.is_empty())
        {
            let takes = |capabilities: &meridian_sdk::Capabilities| capabilities.credentials;
            if let Some(takers) = self.refusing_credential(document.target(), takes) {
                return Read::Failed(format!(
                    "spec.targetHost names the credential {name:?}, and target {:?} does not \
                     take one: it has no way to reach its host as that identity, so the \
                     document would be applied as whoever the tool is configured to be. \
                     Leave the credential out to use the tool's own; {takers}",
                    document.target()
                ));
            }
        }
        // A credential named for the endpoint, the same way: a provider that
        // is not handed it would use whatever login it finds on this machine.
        if let Some(endpoint) = document.endpoint() {
            let takes = |capabilities: &meridian_sdk::Capabilities| {
                (endpoint.r#type == meridian_ir::ENDPOINT_TYPE_CLOUD
                    && capabilities.cloud_credentials)
                    || (meridian_ir::endpoint_takes_server(&endpoint.r#type)
                        && capabilities.onprem_credentials)
                    || (endpoint.r#type == meridian_ir::ENDPOINT_TYPE_CLUSTER
                        && endpoint.from == meridian_ir::ENDPOINT_FROM_INFRASTRUCTURE
                        && capabilities.cluster_credentials)
            };
            if let Some(takers) = self.refusing_credential(document.target(), takes) {
                return Read::Failed(format!(
                    "spec.endpoint names the credential {:?} for a {}, and target {:?} does \
                     not take one: it has no way to hand its tool that identity, so the \
                     document would be applied as whatever login the tool finds on this \
                     machine. Leave the endpoint out to use the tool's own; {takers}",
                    endpoint.credential,
                    endpoint.r#type,
                    document.target()
                ));
            }
        }
        // An adoption. A target that cannot adopt, which is every plugin
        // built before `adopt` existed, would ignore the field and create a
        // second thing beside the one the document says exists.
        if let Some(r) = document.resources().iter().find(|r| !r.adopt.is_empty()) {
            let adopts = |name: &str| {
                self.registry
                    .target(name)
                    .is_some_and(|t| t.info().capabilities.adopt != meridian_sdk::Adoption::None)
            };
            if !adopts(document.target()) {
                let takers: Vec<&str> = self
                    .registry
                    .names()
                    .into_iter()
                    .filter(|name| adopts(name))
                    .collect();
                let takers = if takers.is_empty() {
                    "no loaded target does".to_owned()
                } else {
                    format!("targets that do: {}", takers.join(", "))
                };
                return Read::Failed(format!(
                    "resource {:?} adopts {:?}, and target {:?} cannot take a thing that \
                     already exists under management, so it would create another beside \
                     it. Remove adopt; {takers}",
                    r.id,
                    r.adopt,
                    document.target()
                ));
            }
        }
        // A narrowed run: the tool must be able to act on only part of the
        // artifact, or it would run against everything the document says. A
        // target says so in its capabilities; every plugin built before the
        // field reports false, so a narrowed run of it is refused here rather
        // than silently running against every endpoint or resource. Only a
        // name this document has can narrow it: one it does not have is left
        // out of the run, or kept only for the host it makes, and runs whole.
        let narrow = stage_narrowing(self.options.narrow.as_ref(), &self.pulled, &stage);
        if let Some(narrow) = narrow.as_ref() {
            let caps = self
                .registry
                .target(document.target())
                .map(|t| t.info().capabilities)
                .unwrap_or_default();
            if !narrow.endpoints.is_empty() && !caps.narrow_endpoint {
                return Read::Failed(format!(
                    "the run is narrowed to the endpoint(s) {} and target {:?} cannot narrow \
                     its tool to them (unsupported-narrow-endpoint), so the tool would run \
                     against every endpoint. Run the whole step, or use a target that maps \
                     --endpoint onto its tool",
                    narrow.endpoints.join(", "),
                    document.target()
                ));
            }
            let named = named_resources(&stage, narrow);
            if !named.is_empty() && !caps.narrow_resource {
                return Read::Failed(format!(
                    "the run is narrowed to the resource(s) {} and target {:?} cannot narrow \
                     its tool to them (unsupported-narrow-resource), so the tool would run \
                     against every resource. Run the whole step, or use a target that maps \
                     --resource onto its tool",
                    named.join(", "),
                    document.target()
                ));
            }
        }
        Read::Kept {
            document: Box::new(document),
            removed,
            secrets,
        }
    }

    /// Compiles a document that has been [read](Run::read).
    fn compile(
        &mut self,
        stage: Stage<'_>,
        declared_secrets: &[(String, SecretRef)],
    ) -> Result<Compiled, NotCompiled> {
        let id = stage.id();
        let refuse = |reason: Reason, why: String| NotCompiled::Failed {
            reason,
            why,
            host: String::new(),
        };
        let registry = self.registry;
        let options = self.options;
        let Some(target) = registry.target(stage.target()) else {
            let known = registry.names().join(", ");
            let known = if known.is_empty() {
                "no plugins are loaded".to_owned()
            } else {
                format!("loaded targets: {known}")
            };
            return Err(refuse(
                Reason::NoPlugin,
                format!("no plugin provides target {:?} ({known})", stage.target()),
            ));
        };

        let info = target.info();
        if let Err(why) = kind_fits(id.kind, info.category) {
            return Err(refuse(Reason::CompileRefused, why));
        }
        let asked = stage.target_version();
        if !asked.is_empty() {
            if info.target_versions.is_empty() {
                return Err(refuse(
                    Reason::CompileRefused,
                    format!(
                        "the document asks for targetVersion {asked:?}, but target {:?} does \
                         not say which versions of its tool it compiles for, so the request \
                         cannot be honoured; remove targetVersion",
                        stage.target()
                    ),
                ));
            }
            if !version_fits(asked, &info.target_versions) {
                return Err(refuse(
                    Reason::CompileRefused,
                    format!(
                        "the document asks for targetVersion {asked:?}, and target {:?} \
                         compiles for: {}",
                        stage.target(),
                        info.target_versions.join(", ")
                    ),
                ));
            }
        }
        // A setting the target does not read would be dropped on the floor,
        // and a plugin built before settings existed reads none.
        if let Some(key) = stage
            .settings()
            .keys()
            .find(|k| !info.settings_keys.contains(k))
        {
            let why = if info.settings_keys.is_empty() {
                format!(
                    "the document sets spec.settings.{key}, and target {:?} takes no settings; \
                     remove spec.settings, or use a plugin that takes them",
                    stage.target()
                )
            } else {
                format!(
                    "the document sets spec.settings.{key}, and target {:?} takes only: {}",
                    stage.target(),
                    info.settings_keys.join(", ")
                )
            };
            return Err(refuse(Reason::CompileRefused, why));
        }
        // A setting reaches the plugin as plain text with a secret masked, so
        // the tool would get "(sensitive)" where the document meant the value.
        if let Some(key) = stage
            .settings()
            .iter()
            .find(|(_, v)| meridian_sdk::holds_secret(v))
            .map(|(k, _)| k)
        {
            return Err(refuse(
                Reason::CompileRefused,
                format!(
                    "spec.settings.{key} holds a secret, and a setting is not kept secret: it \
                     reaches target {:?} as plain text; put the secret in a param the \
                     target's page says stays secret",
                    stage.target()
                ),
            ));
        }
        if let Some(import) = stage.imports().first() {
            if !info.accepts_inputs {
                // Dropping the value without a word would compile into
                // something that means less than the document says.
                return Err(refuse(
                    Reason::CompileRefused,
                    format!(
                        "the document imports {:?}, and target {:?} has no way to hand a value \
                         from another document to its tool; remove spec.imports, or use a \
                         target that takes inputs",
                        import.name,
                        stage.target()
                    ),
                ));
            }
        }

        // Resolve what the stage needs from earlier ones, then build its tree.
        let (mut graph, host, inputs) = match stage {
            Stage::Infrastructure(doc) => match ResourceGraph::build_infrastructure(doc) {
                Ok(mut graph) => {
                    graph.add_cluster_outputs(self.bundle);
                    (graph, String::new(), Data::new())
                }
                Err(e) => return Err(refuse(Reason::CompileRefused, e.to_string())),
            },
            Stage::ResourceSet(doc) => {
                let (host, inputs) = match self.host_of(doc) {
                    Ok(found) => found,
                    Err(Halt::Failed(why)) => return Err(refuse(Reason::CompileRefused, why)),
                    Err(Halt::Deferred { waiting_on, output }) => {
                        return Err(NotCompiled::Deferred { waiting_on, output })
                    }
                };
                match ResourceGraph::build(doc, &host) {
                    Ok(graph) => (graph, host, inputs),
                    Err(e) => {
                        return Err(NotCompiled::Failed {
                            reason: Reason::CompileRefused,
                            why: e.to_string(),
                            host,
                        })
                    }
                }
            }
        };

        // A cluster another document makes: its address and certificate
        // authority are that document's outputs, read as a targetHost is.
        if let Some(endpoint) = stage
            .endpoint()
            .filter(|e| e.from == meridian_ir::ENDPOINT_FROM_INFRASTRUCTURE)
        {
            match self.cluster_of(endpoint) {
                Ok(cluster) => graph.cluster = Some(cluster),
                Err(Halt::Failed(why)) => return Err(refuse(Reason::CompileRefused, why)),
                Err(Halt::Deferred { waiting_on, output }) => {
                    return Err(NotCompiled::Deferred { waiting_on, output })
                }
            }
        }

        let credential = graph.credential.clone();
        let mut graph = to_sdk(&graph);
        // A secret in a param reaches the plugin by name, so the plugin can
        // write a reference the operator recognises. Only a target that
        // takes secrets is read with any (see `read`).
        name_secrets(&mut graph, declared_secrets);
        // An imported value reaches the plugin by name, so the target can
        // write its own tool's reference for it inside a param (`{{ user_data }}`
        // on ansible) and its runner can hand the value over at run time. A
        // target that takes no inputs was already refused above.
        // Which of them is sensitive goes too, so the target can keep its tool
        // from printing what reads one.
        if info.accepts_inputs {
            graph.imports = stage.imports().iter().map(|i| i.name.clone()).collect();
            let sensitive = self.sensitive_inputs(stage, stage);
            graph.sensitive_imports = graph
                .imports
                .iter()
                .filter(|name| sensitive.contains(name.as_str()))
                .cloned()
                .collect();
        }
        // A lab cell's tags go on everything it makes that takes tags, so
        // what it made can be told apart, and found, by run and cell.
        crate::lab_tags::apply(
            &mut graph,
            &info.resource_schemas,
            &crate::lab_tags::of(&options.data),
        );
        // A notify the tool cannot express and the runner performs itself
        // never reaches the emitter.
        let (mut meridian_run, mut acted_warnings) =
            meridian_sdk::notify::take_meridian_run(&mut graph, &info.acts);
        // A notify from another document is run by this stage's target,
        // after this stage applies (issue 262).
        for run in act::incoming(self.bundle, &stage.id().name) {
            let Some(ty) = graph.resource(&run.resource).map(|r| r.r#type.clone()) else {
                acted_warnings.push(Warning {
                    target: "notify".to_owned(),
                    resource: run.resource.clone(),
                    msg: format!(
                        "{} notifies {}, which a `when` removed from this run, so {} is not run",
                        run.notifier, run.resource, run.action
                    ),
                });
                continue;
            };
            if !meridian_sdk::notify::performs(&info.acts, &ty, &run.action) {
                let runs: Vec<String> = info
                    .acts
                    .iter()
                    .map(|a| format!("{} on {}", a.actions.join(", "), a.r#type))
                    .collect();
                let runs = if runs.is_empty() {
                    "it runs none".to_owned()
                } else {
                    format!("it runs: {}", runs.join("; "))
                };
                return Err(refuse(
                    Reason::CompileRefused,
                    format!(
                        "{} notifies {} ({ty}) with {:?} from another document, and target \
                         {:?} cannot run that action itself; a notify across documents is \
                         run by the notified document's target ({runs})",
                        run.notifier,
                        run.resource,
                        run.action,
                        stage.target()
                    ),
                ));
            }
            if !meridian_run.contains(&run) {
                meridian_run.push(run);
            }
        }
        let failed =
            |reason: Reason, why: String, host: String| NotCompiled::Failed { reason, why, host };
        // The run id reached every value through the resolve; the plugin is
        // handed the person's data only.
        let mut data = options.data.clone();
        data.remove(meridian_ir::RESERVED_DATA_KEY);
        match target.emit(&graph, &data) {
            Ok(mut emitted) => {
                emitted.warnings.extend(acted_warnings);
                Ok(Compiled {
                    graph,
                    emitted,
                    host,
                    inputs,
                    credential,
                    meridian_run,
                })
            }
            Err(EmitError::Refused(e)) => Err(failed(Reason::CompileRefused, e.to_string(), host)),
            Err(EmitError::Plugin(e)) => Err(failed(Reason::PluginFailed, e.to_string(), host)),
        }
    }

    /// What a document compiles to: what this run already compiled it to,
    /// or, for a document the run does not include, a compile made now.
    fn artifact_of(&mut self, source: &Document) -> Result<Artifact, NotCompiled> {
        let stage = match source {
            Document::Infrastructure(doc) => Stage::Infrastructure(doc),
            Document::ResourceSet(doc) => Stage::ResourceSet(doc),
        };
        let id = stage.id();
        if let Some(artifact) = self.artifacts.get(&id) {
            return Ok(artifact.clone());
        }
        // Nothing of this document runs here, so nothing of it is read from
        // a provider.
        let (document, secrets) = match self.read(stage, false) {
            Read::Kept {
                document, secrets, ..
            } => (document, secrets),
            Read::LeftOut { condition } => {
                return Err(NotCompiled::Failed {
                    reason: Reason::CompileRefused,
                    why: format!("its when ({condition}) is false, so it compiles to nothing"),
                    host: String::new(),
                })
            }
            Read::Failed(why) => {
                return Err(NotCompiled::Failed {
                    reason: Reason::CompileRefused,
                    why,
                    host: String::new(),
                })
            }
        };
        let compiled = self.compile(Stage::of(&document), &secrets.names())?;
        self.artifacts.insert(id, compiled.emitted.artifact.clone());
        Ok(compiled.emitted.artifact)
    }

    /// The values a document's `spec.imports` hand it, by the names they
    /// arrive under.
    ///
    /// A file another document compiles to is known as soon as that document
    /// compiles. An output is known once its document has been applied, in
    /// this run or before; until then the stage waits, as a ResourceSet
    /// waits on a host.
    pub(crate) fn imports_of(&mut self, document: &Document) -> Result<Data, NotCompiled> {
        let bundle = self.bundle;
        let refuse = |why: String| NotCompiled::Failed {
            reason: Reason::CompileRefused,
            why,
            host: String::new(),
        };
        let mut values = Data::new();
        for import in document.imports() {
            let Some(source) = bundle.import_source(import) else {
                return Err(refuse(format!(
                    "import {:?} names the document {:?}, which is not loaded",
                    import.name, import.r#ref
                )));
            };
            let mut sensitive = import.sensitive;
            let value = if import.from == meridian_ir::IMPORT_FROM_ARTIFACT {
                let artifact = match self.artifact_of(source) {
                    Ok(artifact) => artifact,
                    Err(NotCompiled::Failed { why, .. }) => {
                        return Err(refuse(format!(
                            "import {:?} is a file {} {:?} compiles to, and that document did \
                             not compile: {why}",
                            import.name,
                            source.kind(),
                            source.name()
                        )))
                    }
                    Err(deferred) => return Err(deferred),
                };
                let Some(content) = artifact.files.get(&import.file) else {
                    let have: Vec<&str> = artifact.files.keys().map(String::as_str).collect();
                    return Err(refuse(format!(
                        "import {:?} is the file {:?} of {} {:?}, which compiles to no file of \
                         that name (it compiles to: {})",
                        import.name,
                        import.file,
                        source.kind(),
                        source.name(),
                        have.join(", ")
                    )));
                };
                Value::from(content.as_str())
            } else {
                let from = StageId {
                    kind: StageKind::Infrastructure,
                    name: import.r#ref.clone(),
                };
                if !self.outputs.contains_key(&from.name) {
                    self.read_outputs(&from);
                }
                let Some(outputs) = self.outputs.get(&from.name) else {
                    return Err(NotCompiled::Deferred {
                        waiting_on: from,
                        output: import.output.clone(),
                    });
                };
                let Some(output) = outputs.iter().find(|o| o.name == import.output) else {
                    let have: Vec<&str> = outputs.iter().map(|o| o.name.as_str()).collect();
                    return Err(refuse(format!(
                        "{from} did not produce the output {:?} that import {:?} needs (it \
                         produced: {})",
                        import.output,
                        import.name,
                        if have.is_empty() {
                            "nothing".to_owned()
                        } else {
                            have.join(", ")
                        }
                    )));
                };
                sensitive |= output.sensitive;
                output.value.clone()
            };
            if sensitive {
                if let Value::String(text) = &value {
                    self.keep_secret(text);
                }
            }
            values.insert(import.name.clone(), value);
        }
        Ok(values)
    }

    /// The names of the inputs a stage is handed whose value is sensitive: an
    /// import marked `sensitive`, or one of an output its tool marked so, and
    /// a sensitive output of the Infrastructure document a ResourceSet's
    /// `targetHost` names. Only what has been read already is known, which
    /// is everything [`Self::imports_of`] and [`Self::host_of`] handed on.
    fn sensitive_inputs(&self, stage: Stage<'_>, compiled: Stage<'_>) -> BTreeSet<String> {
        let output_is_sensitive = |document: &str, output: &str| {
            self.outputs
                .get(document)
                .and_then(|outputs| outputs.iter().find(|o| o.name == output))
                .is_some_and(|o| o.sensitive)
        };
        let mut names = BTreeSet::new();
        if let Some(document) = stage.in_bundle(self.bundle) {
            for import in document.imports() {
                if import.sensitive
                    || (import.from != meridian_ir::IMPORT_FROM_ARTIFACT
                        && output_is_sensitive(&import.r#ref, &import.output))
                {
                    names.insert(import.name.clone());
                }
            }
        }
        if let Stage::ResourceSet(doc) = compiled {
            if let Some(target_host) = doc
                .spec
                .target_host
                .as_ref()
                .filter(|t| t.from == TARGET_HOST_FROM_INFRASTRUCTURE)
            {
                if let Some(outputs) = self.outputs.get(&target_host.r#ref) {
                    names.extend(
                        outputs
                            .iter()
                            .filter(|o| o.sensitive)
                            .map(|o| o.name.clone()),
                    );
                }
            }
        }
        names
    }

    /// Puts a stage that has compiled through every analyzer of the run.
    fn analyze(
        &self,
        stage: &Stage<'_>,
        report: &StageReport,
        category: Category,
        graph: &meridian_sdk::ResourceGraph,
    ) -> Vec<Analysis> {
        let empty = Artifact::default();
        let subject = analyze::Subject {
            mode: self.mode.as_str(),
            run: &self.run_id,
            kind: report.id.kind.as_str(),
            name: &report.id.name,
            target: &report.target,
            category: category.as_str(),
            host: &report.host,
            labels: stage.labels(),
            graph,
            artifact: report.artifact.as_ref().unwrap_or(&empty),
        };
        let scratch = std::env::temp_dir();
        let mut analyses: Vec<Analysis> = self
            .options
            .analyzers
            .iter()
            .map(|analyzer| analyzer.analyze(&scratch, &subject))
            .collect();
        for analysis in &mut analyses {
            analysis.error = mask(&analysis.error, &self.secrets);
            for finding in &mut analysis.findings {
                finding.message = mask(&finding.message, &self.secrets);
            }
        }
        self.options
            .baseline
            .apply(&mut analyses, &report.id.name, &report.target);
        analyses
    }

    /// Why the analyses fail the stage, if they do: an analyzer that could
    /// not look comes first, then a finding at the run's threshold.
    fn found_wanting(&self, analyses: &[Analysis]) -> Option<(Reason, String)> {
        if let Some(failed) = analyses.iter().find(|a| !a.asked) {
            return Some((Reason::AnalyzerFailed, failed.error.clone()));
        }
        let threshold = self.options.fail_on.threshold()?;
        let failing: Vec<String> = analyses
            .iter()
            .flat_map(|analysis| analysis.failing(Some(threshold)))
            .map(|finding| {
                let place = finding.place();
                let at = if place.is_empty() {
                    String::new()
                } else {
                    format!(" at {place}")
                };
                format!(
                    "{} {} ({}){at}: {}",
                    finding.severity, finding.rule, finding.analyzer, finding.message
                )
            })
            .collect();
        if failing.is_empty() {
            return None;
        }
        Some((
            Reason::AnalysisFailed,
            format!(
                "an analyzer found something at severity {} or above, which this run fails on \
                 (--fail-on {}):\n  - {}",
                threshold,
                self.options.fail_on.as_str(),
                failing.join("\n  - ")
            ),
        ))
    }

    /// Asks the run's policy about a stage that has compiled.
    fn decide(
        &self,
        policy: &Policy,
        stage: &Stage<'_>,
        report: &StageReport,
        category: Category,
        graph: &meridian_sdk::ResourceGraph,
        plan: Option<&Plan>,
    ) -> Decisions {
        let empty = Artifact::default();
        let input = policy::input(&policy::Subject {
            mode: self.mode.as_str(),
            run: &self.run_id,
            kind: report.id.kind.as_str(),
            name: &report.id.name,
            target: &report.target,
            category: category.as_str(),
            host: &report.host,
            labels: stage.labels(),
            graph,
            artifact: report.artifact.as_ref().unwrap_or(&empty),
            plan,
        });
        let mut decisions = policy.check(&input);
        for message in decisions.deny.iter_mut().chain(decisions.warn.iter_mut()) {
            *message = mask(message, &self.secrets);
        }
        decisions
    }

    /// Keeps the artifact a stage was just applied from, and lets go of the
    /// ones a rollback could no longer want: all but this one and the last
    /// good one before it.
    fn snapshot(&mut self, id: &StageId, artifact: &Artifact, previous: &str) {
        let hash = artifact_hash(artifact);
        if hash == previous {
            return;
        }
        let kept = history::save(&self.options.state_dir, id, artifact)
            .and_then(|()| history::prune(&self.options.state_dir, id, &[&hash, previous]));
        if let Err(why) = kept {
            self.warnings.push(format!(
                "the artifact of {id} could not be kept, so this apply cannot be rolled back \
                 to later: {why}"
            ));
        }
    }

    /// The context a stage is handed. It carries no narrowing: a run that is
    /// narrowed sets [`RunContext::narrow`] on the context it built.
    ///
    /// The host a ResourceSet configures, and the values it receives from the
    /// Infrastructure document it names.
    pub(crate) fn host_of(&mut self, doc: &ResourceSet) -> Result<(String, Data), Halt> {
        let Some(target_host) = &doc.spec.target_host else {
            return Err(Halt::Failed(format!(
                "document {:?} declares no targetHost",
                doc.metadata.name
            )));
        };
        if target_host.from != TARGET_HOST_FROM_INFRASTRUCTURE {
            return Ok((target_host.host.clone(), Data::new()));
        }

        let source = StageId {
            kind: StageKind::Infrastructure,
            name: target_host.r#ref.clone(),
        };
        let wanted = target_host.output.clone();
        if !self.outputs.contains_key(&source.name) {
            self.read_outputs(&source);
        }
        let Some(outputs) = self.outputs.get(&source.name) else {
            return Err(Halt::Deferred {
                waiting_on: source,
                output: wanted,
            });
        };
        let Some(output) = outputs.iter().find(|o| o.name == wanted) else {
            let have: Vec<&str> = outputs.iter().map(|o| o.name.as_str()).collect();
            return Err(Halt::Failed(format!(
                "{source} did not produce the output {wanted:?} that this document's \
                 targetHost needs (it produced: {})",
                if have.is_empty() {
                    "nothing".to_owned()
                } else {
                    have.join(", ")
                }
            )));
        };
        let Value::String(host) = &output.value else {
            return Err(Halt::Failed(format!(
                "output {wanted:?} of {source} is {}, and a target host has to be a string",
                output.value.describe()
            )));
        };
        // The output is whatever the tool or the cloud returned. It is
        // about to be handed to ssh, an inventory or a manifest, so it is
        // held to what a host name can be before any tool sees it.
        if let Err(why) = meridian_sdk::check_host(host) {
            return Err(Halt::Failed(format!(
                "output {wanted:?} of {source} cannot be this document's target host: {why}"
            )));
        }
        let inputs = outputs
            .iter()
            .map(|o| (o.name.clone(), o.value.clone()))
            .collect();
        Ok((host.clone(), inputs))
    }

    /// The cluster a `cluster` endpoint with `from: infrastructure` names,
    /// from the outputs Meridian added to the document that makes it
    /// (decision 0091). Each value is what the cloud returned, about to be
    /// written into a kubeconfig, so each is held to what it can be first.
    pub(crate) fn cluster_of(
        &mut self,
        endpoint: &meridian_ir::Endpoint,
    ) -> Result<meridian_ast::Cluster, Halt> {
        let source = StageId {
            kind: StageKind::Infrastructure,
            name: endpoint.r#ref.clone(),
        };
        let names = meridian_ir::cluster_outputs(&endpoint.cluster);
        if !self.outputs.contains_key(&source.name) {
            self.read_outputs(&source);
        }
        let Some(outputs) = self.outputs.get(&source.name) else {
            return Err(Halt::Deferred {
                waiting_on: source,
                output: names[0].1.clone(),
            });
        };
        let mut values = Vec::with_capacity(names.len());
        for (what, name) in &names {
            let Some(output) = outputs.iter().find(|o| &o.name == name) else {
                return Err(Halt::Failed(format!(
                    "{source} did not produce the {what} of the cluster {:?} (output {name:?}), \
                     which this document's endpoint needs; its target may not read it (see \
                     the kubernetesCluster outputs for the target), or the document has not \
                     been applied since the endpoint was added",
                    endpoint.cluster
                )));
            };
            let Value::String(value) = &output.value else {
                return Err(Halt::Failed(format!(
                    "output {name:?} of {source} is {}, and a cluster's {what} has to be a string",
                    output.value.describe()
                )));
            };
            if let Err(why) = check_cluster_value(what, value) {
                return Err(Halt::Failed(format!(
                    "output {name:?} of {source} cannot be the {what} of the cluster this \
                     document is applied to: {why}"
                )));
            }
            values.push(value.clone());
        }
        let [server, ca, name, location]: [String; 4] = values
            .try_into()
            .map_err(|_| Halt::Failed("a cluster has four outputs".to_owned()))?;
        Ok(meridian_ast::Cluster {
            server,
            ca,
            name,
            location,
        })
    }

    /// Asks an Infrastructure document's tool what its last apply produced.
    /// This is how a plan, or an apply of a later run, sees infrastructure
    /// that already exists. Anything short of an answer leaves the outputs
    /// unknown, which defers whoever needs them.
    fn read_outputs(&mut self, source: &StageId) {
        if self.unreadable.contains(&source.name) {
            return;
        }
        let Some(doc) = self.bundle.infrastructure(&source.name) else {
            return;
        };
        let Some(target) = self.registry.target(&doc.spec.target) else {
            return;
        };
        if !target.info().operations.outputs {
            return;
        }
        let Ok(context) = self.context(
            source,
            &doc.spec.target,
            "",
            Data::new(),
            meridian_sdk::Secrets::none(),
            None,
        ) else {
            return;
        };
        match target.outputs(&context) {
            Ok(outputs) => self.learn(source, &outputs),
            // The tool's own answer (nothing applied yet, say) is what
            // "unknown" already means. A plugin that failed, or ran past
            // its deadline, is said out loud: the outputs stay unknown
            // either way, but the operator should know why. Either way the
            // document is not asked again in this run.
            Err(failure) => {
                self.unreadable.insert(source.name.clone());
                if let meridian_plugin_host::RunFailure::Plugin(why) = failure {
                    self.warnings
                        .push(format!("the outputs of {source} are unknown: {why}"));
                }
            }
        }
    }

    /// Remembers a sensitive value, so that it is masked wherever it is
    /// shown. A tool as often prints a value the way JSON writes it, with
    /// its line breaks and quotes escaped, so that form is masked too.
    fn keep_secret(&mut self, text: &str) {
        // Too short to search for without mangling unrelated text.
        if text.len() < 4 {
            return;
        }
        let quoted = Value::from(text).canonical();
        let escaped = quoted
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or(text);
        for form in [text, escaped] {
            if !self.secrets.iter().any(|known| known == form) {
                self.secrets.push(form.to_owned());
            }
        }
    }

    pub(crate) fn learn(&mut self, id: &StageId, outputs: &[Output]) {
        for output in outputs.iter().filter(|o| o.sensitive) {
            // Only strings are masked: a sensitive number or flag is too
            // short to search for without mangling unrelated text.
            if let Value::String(s) = &output.value {
                self.keep_secret(s);
            }
        }
        if id.kind == StageKind::Infrastructure {
            self.outputs.insert(id.name.clone(), outputs.to_vec());
        }
    }

    pub(crate) fn context(
        &self,
        id: &StageId,
        target: &str,
        host: &str,
        inputs: Data,
        secrets: meridian_sdk::Secrets,
        credential: Option<meridian_sdk::HeldCredential>,
    ) -> Result<RunContext, String> {
        // The bundle was validated, which refuses a name that is not one
        // path segment; this keeps a caller that skipped it inside the
        // state directory all the same.
        if !meridian_ir::is_run_name(&id.name) {
            return Err(format!(
                "{:?} is not a safe directory name; run `meridian validate`",
                id.name
            ));
        }
        let work_dir = work_dir(&self.options.state_dir, id, target);
        std::fs::create_dir_all(&work_dir)
            .map_err(|e| format!("creating the work directory {}: {e}", work_dir.display()))?;
        // A plugin is a separate process with its own working directory, so
        // it is always given an absolute path, in the form a tool can take.
        let work_dir = meridian_sdk::tool::absolute_path(&work_dir);
        Ok(RunContext {
            document: id.name.clone(),
            host: host.to_owned(),
            work_dir,
            inputs,
            secrets,
            credential,
            save_plan: false,
            saved_plan: None,
            debug_level: 0,
            narrow: None,
        })
    }

    /// What the saved plan this apply carries out says about a stage, when
    /// it carries one out.
    pub(crate) fn planned(&self, id: &StageId) -> Option<&PlannedStage> {
        self.options
            .from_plan
            .as_ref()
            .and_then(|plan| plan.stage(id))
    }

    /// The data files that changed since the plan was taken, as words to
    /// put after a `plan-differs` failure; empty when none did.
    fn changed_data(&self) -> String {
        let changed = self
            .options
            .from_plan
            .as_ref()
            .map(|plan| plan.changed_data.as_slice())
            .unwrap_or_default();
        match changed {
            [] => String::new(),
            [one] => format!(", and the data file {one} has changed since the plan"),
            many => format!(
                ", and the data files {} have changed since the plan",
                many.join(", ")
            ),
        }
    }

    /// Records what became of a stage. `partial` says the apply was narrowed
    /// to part of the document: the step keeps the state it was in -- whether
    /// it is applied, and the last artifact that was good -- records the
    /// artifact this run was applied with, and is marked as part done, which
    /// `resume`, `drift` and `status` read.
    pub(crate) fn record(
        &mut self,
        id: &StageId,
        target: &str,
        hash: &str,
        applied: bool,
        partial: bool,
    ) {
        let previous = self.state.get(id).cloned();
        let (applied, last_good) = if partial {
            let previous = previous.unwrap_or_default();
            (previous.applied, previous.last_good)
        } else if applied {
            (true, hash.to_owned())
        } else {
            (
                false,
                previous.map(|record| record.last_good).unwrap_or_default(),
            )
        };
        self.state.set(
            id,
            StageRecord {
                target: target.to_owned(),
                artifact_hash: hash.to_owned(),
                applied,
                run: self.run_id.clone(),
                last_good,
                partial,
                pending: self.pending(id),
            },
        );
        self.write_state();
    }

    /// The tool has done its work whether or not the run-state is written,
    /// so a failure to write it is said out loud and does not fail the
    /// stage.
    pub(crate) fn write_state(&mut self) {
        if let Err(why) = self.state.write(self.backend.as_ref()) {
            let warning = format!("the run-state could not be written: {why}");
            if !self.warnings.contains(&warning) {
                self.warnings.push(warning);
            }
        }
    }

    /// The stage's Meridian-run actions an earlier apply left pending.
    /// With them, the notifies earlier stages of this run handed it.
    pub(crate) fn pending(&self, id: &StageId) -> Vec<meridian_sdk::MeridianRun> {
        let mut pending = self
            .state
            .get(id)
            .map(|r| r.pending.clone())
            .unwrap_or_default();
        for (run, _) in self.handed(id) {
            if !pending.contains(run) {
                pending.push(run.clone());
            }
        }
        pending
    }

    /// Whether a resumed run can leave this stage alone, and if so which run
    /// applied it.
    ///
    /// It can when the run being continued applied the stage, the run-state
    /// agrees, and the document still compiles to the artifact that was
    /// applied. A stage whose outputs later stages may need must also be
    /// able to report them: if its tool cannot, the stage is applied again,
    /// because an apply is idempotent and a guess is not.
    fn already_applied(&mut self, id: &StageId, hash: &str, has_outputs: bool) -> Option<String> {
        let resumed = self.resume.as_ref()?;
        if resumed.done.get(id).map(String::as_str) != Some(hash) {
            return None;
        }
        let record = self.state.get(id)?;
        // Actions left pending are run by applying the stage again, and so is
        // a step whose last apply was narrowed: part of it ran since the
        // whole of it did.
        if !record.applied
            || record.partial
            || record.artifact_hash != hash
            || !record.pending.is_empty()
        {
            return None;
        }
        let applied_in = if record.run.is_empty() {
            resumed.run.clone()
        } else {
            record.run.clone()
        };
        if id.kind == StageKind::Infrastructure && has_outputs {
            self.read_outputs(id);
            if !self.outputs.contains_key(&id.name) {
                return None;
            }
        }
        Some(applied_in)
    }

    /// Each resource the tool said it failed on, masked as its error text
    /// is, with where the document declares it.
    pub(crate) fn failures(
        &self,
        failure: &RunFailure,
        document: &Document,
    ) -> Vec<ResourceFailure> {
        let RunFailure::Tool(error) = failure else {
            return Vec::new();
        };
        let hide = |text: &str| self.masker.mask(&mask(text, &self.secrets));
        error
            .failures
            .iter()
            .map(|f| {
                let at = document
                    .resources()
                    .iter()
                    .find(|r| !f.resource.is_empty() && r.id == f.resource)
                    .map(|r| format!("{}:{}", r.pos.file, r.pos.line))
                    .unwrap_or_default();
                ResourceFailure {
                    failure: meridian_sdk::failure::Failure {
                        resource: f.resource.clone(),
                        endpoint: f.endpoint.clone(),
                        cause: f.cause,
                        tool_code: hide(&f.tool_code),
                        summary: hide(&f.summary),
                        detail: hide(&f.detail),
                    },
                    at,
                }
            })
            .collect()
    }

    pub(crate) fn describe(&self, failure: RunFailure) -> String {
        self.masker.mask(&mask(&failure.to_string(), &self.secrets))
    }

    /// Whether this run takes things down: a destroy, or its preview.
    pub(crate) fn destroying(&self) -> bool {
        self.mode == Mode::Destroy || (self.mode == Mode::Plan && self.options.destroy)
    }

    /// Forgets a destroyed stage, so that it reads as never applied.
    fn forget(&mut self, id: &StageId) {
        self.state.remove(id);
        self.outputs.remove(&id.name);
        if let Err(why) = self.state.write(self.backend.as_ref()) {
            self.warnings
                .push(format!("the run-state could not be written: {why}"));
        }
    }

    /// Whether the operator has asked for the run to stop.
    pub(crate) fn interrupted(&self) -> bool {
        self.options
            .stop
            .when
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
    }
}

/// The resources of a compiled tree, in the order they are declared.
fn order(graph: &meridian_sdk::ResourceGraph) -> Vec<String> {
    graph.resources.iter().map(|r| r.id.clone()).collect()
}

/// The narrowing a stage is handed: the resources `--resource` names, and
/// unless `--exact`, every resource of this document they depend on,
/// directly or through others. They are sent in the document's declaration
/// order, the same order the tool is given. A name this document does not
/// have is not passed on: the run has already refused a name no document
/// has, and a document that has none of them runs whole, which is what a
/// stage kept for the host it makes does.
fn narrowing_for(
    graph: &meridian_sdk::ResourceGraph,
    narrow: Option<&meridian_sdk::Narrowing>,
) -> Option<meridian_sdk::Narrowing> {
    let narrow = narrow.filter(|n| n.is_narrowed())?;
    let mut wanted: std::collections::BTreeSet<&str> =
        narrow.resources.iter().map(String::as_str).collect();
    if !narrow.exact {
        let mut queue: Vec<&str> = wanted.iter().copied().collect();
        while let Some(id) = queue.pop() {
            for edge in graph
                .edges
                .iter()
                .filter(|edge| edge.kind == meridian_sdk::EdgeKind::HardOrder && edge.to == id)
            {
                if wanted.insert(edge.from.as_str()) {
                    queue.push(edge.from.as_str());
                }
            }
        }
    }
    let resources: Vec<String> = graph
        .resources
        .iter()
        .filter(|r| wanted.contains(r.id.as_str()))
        .map(|r| r.id.clone())
        .collect();
    if resources.is_empty() && narrow.endpoints.is_empty() {
        return None;
    }
    Some(meridian_sdk::Narrowing {
        resources,
        ..narrow.clone()
    })
}

/// What a denied stage says.
pub(crate) fn denial(decisions: &Decisions) -> String {
    if !decisions.asked {
        return decisions.deny.join("; ");
    }
    format!(
        "the policy does not allow this change:\n  - {}",
        decisions.deny.join("\n  - ")
    )
}

/// Why a run of a tool produced no result.
pub(crate) fn reason_of(failure: &RunFailure) -> Reason {
    match failure {
        RunFailure::Tool(_) => Reason::ToolFailed,
        RunFailure::Plugin(_) => Reason::PluginFailed,
        RunFailure::Stopped(stopped) => match stopped.cause {
            StopCause::Interrupted => Reason::Interrupted,
            StopCause::TimedOut(_) => Reason::TimedOut,
        },
    }
}

/// Where a stage's tool keeps its state: one directory per document and
/// target, so changing a document's target never points a new tool at the
/// old one's files.
pub fn work_dir(state_dir: &Path, id: &StageId, target: &str) -> PathBuf {
    let kind = match id.kind {
        StageKind::Infrastructure => "infrastructure",
        StageKind::ResourceSet => "resourceset",
    };
    state_dir.join(kind).join(&id.name).join(target)
}

#[cfg(test)]
mod teardown_tests {
    use super::*;

    /// A configuration management `ResourceSet`, parsed from text so its
    /// defaults and positions are real.
    fn source(target: &str) -> ResourceSet {
        let text = format!(
            "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: {target}
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: nginx_pkg
      type: package
      params:
        name: nginx
"
        );
        meridian_ir::parse("web.yaml", text.as_bytes())
            .expect("the source parses")
            .into_iter()
            .find_map(|document| document.as_resource_set().cloned())
            .expect("a ResourceSet")
    }

    #[test]
    fn with_no_stored_teardown_the_targets_own_destroy_runs() {
        let set = source("ansible");
        let (teardown, kept) = teardown_for(&Bundle::new(Vec::new()), Stage::ResourceSet(&set));
        assert!(teardown.is_none());
        assert!(kept.is_empty());
    }

    #[test]
    fn a_target_that_destroys_from_its_own_state_has_no_teardown_document() {
        let set = source("terraform");
        let (teardown, kept) = teardown_for(&Bundle::new(Vec::new()), Stage::ResourceSet(&set));
        assert!(teardown.is_none());
        assert!(kept.is_empty());
    }

    #[test]
    fn a_stored_teardown_document_is_what_runs() {
        let set = source("ansible");
        // A user's adjustment: keep nothing.
        let mut stored = source("ansible");
        stored.spec.resources.clear();
        let mut bundle = Bundle::new(Vec::new());
        bundle.set_teardown("web", stored);
        let (teardown, _) = teardown_for(&bundle, Stage::ResourceSet(&set));
        let teardown = teardown.expect("the stored document");
        assert!(teardown.spec.resources.is_empty());
    }

    #[test]
    fn a_resource_the_inverse_cannot_express_is_named_unless_the_teardown_has_it() {
        let mut set = source("ansible");
        let mut exec = set.spec.resources[0].clone();
        exec.id = "migrate".to_owned();
        exec.r#type = "exec".to_owned();
        set.spec.resources.push(exec.clone());
        let mut bundle = Bundle::new(Vec::new());
        bundle.set_teardown("web", source("ansible"));
        let (_, kept) = teardown_for(&bundle, Stage::ResourceSet(&set));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].resource, "migrate");
        // A user who added it by hand removes it, so it is not named.
        let mut stored = source("ansible");
        stored.spec.resources.push(exec);
        bundle.set_teardown("web", stored);
        let (_, kept) = teardown_for(&bundle, Stage::ResourceSet(&set));
        assert!(kept.is_empty());
    }
}

#[cfg(test)]
mod cluster_tests {
    use super::check_cluster_value;

    #[test]
    fn a_cluster_value_is_held_to_what_a_kubeconfig_can_carry() {
        for (what, value) in [
            ("endpoint", "https://ABC.gr7.eu-west-1.eks.amazonaws.com"),
            (
                "endpoint",
                "https://web-dns-1a2b.hcp.westeurope.azmk8s.io:443",
            ),
            ("endpoint", "https://34.1.2.3"),
            ("ca", "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0t"),
            ("name", "web-cluster_1"),
            ("location", "europe-west1-b"),
        ] {
            assert_eq!(check_cluster_value(what, value), Ok(()), "{what} {value}");
        }
        for (what, value, why) in [
            (
                "endpoint",
                "http://k8s.example.com",
                "not an https:// address",
            ),
            ("endpoint", "https://", "not an address"),
            (
                "endpoint",
                "https://k8s.example.com\nuser: x",
                "not an address",
            ),
            ("ca", "-----BEGIN CERTIFICATE-----", "not base64"),
            ("ca", "abc", "not base64"),
            ("name", "web --kubeconfig=/tmp/x", "a character"),
            ("name", "--profile", "a character"),
            ("location", "-x", "a character"),
            ("location", "", "empty"),
        ] {
            let found = check_cluster_value(what, value).unwrap_err();
            assert!(found.contains(why), "{what} {value:?}: {found}");
        }
    }
}
