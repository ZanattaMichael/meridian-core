//! Compiles a Meridian document into Nomad job specifications and runs them
//! with the `nomad` command line.
//!
//! # What a document looks like to this target
//!
//! Every resource has the type `job`. Its `params` are the job's fields in
//! Nomad's JSON job specification, spelled exactly as Nomad's API documents
//! them: `Datacenters`, `Type`, `TaskGroups`, and inside a group `Tasks`,
//! `Count`, `Networks`. Groups and tasks are nested params, as they are in
//! Nomad's own document. A job with no `ID` is given the resource's id.
//!
//! Every field name is checked against the job specification of the Nomad
//! release in [`fields`], because Nomad itself ignores a field it does not
//! know, and a misspelt field would otherwise be dropped without a word. A
//! driver's `Config`, `Meta` and `Env` are passed through as they are.
//!
//! # Running
//!
//! Each job is its own file, `jobs/<id>.json`. A plan runs
//! `nomad job validate` and `nomad job plan` on each; an apply plans each job
//! again, then runs `nomad job run -check-index` with the index that plan
//! returned, one job at a time in `dependsOn` order, waiting for each.
//!
//! # Notifies
//!
//! Nomad restarts a task when a template it renders changes, but no resource
//! can name a template, so this target has no native notify. A `notifies`
//! with the action `restart` on a job is performed by Meridian after the
//! stage applies, as `nomad job restart`; any other action is refused.

// A refusal carries its position and resource by value, as the SDK's does.
#![allow(clippy::result_large_err)]

mod emit;
mod fields;
mod runner;
mod sort;
mod transform;
mod validate;

use std::collections::BTreeMap;

use meridian_sdk::rules::Rule;
use meridian_sdk::{
    Adoption, Artifact, Capabilities, Category, CompileError, Data, Emitted, Emitter, ParamKind,
    ParamSchema, Position, Resource, ResourceGraph, ResourceSchema, Value,
};

pub use emit::{job_path, INDEX_PATH};
pub use runner::{NomadRunner, ARGS_VARIABLE, PROGRAM_VARIABLE, WAIT_TIMEOUT_VARIABLE};

/// The target name a document selects with `spec.target`.
pub const NAME: &str = "nomad";

/// The release whose job specification [`fields`] was generated from.
pub const SPEC_VERSION: &str = "2.1.1";

/// One job to register.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Job {
    /// The resource's id in the document.
    pub id: String,
    /// The job's `ID` in Nomad.
    pub job_id: String,
    /// Empty when the job leaves it to the agent (`default`).
    pub namespace: String,
    /// Empty when the job leaves it to the agent.
    pub region: String,
    /// Every field of the job, `ID` included.
    pub body: BTreeMap<String, Value>,
    pub pos: Position,
}

/// One piece of an output's value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OutputPart {
    Text(String),
    /// A path into `nomad job status -json` of the job at this index.
    Read {
        job: usize,
        path: String,
    },
}

/// Every job of a document, in apply order, and its outputs.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Jobs {
    pub jobs: Vec<Job>,
    pub outputs: Vec<(String, Vec<OutputPart>)>,
}

/// A refusal of one resource, stamped with this target.
pub(crate) fn refuse(r: &Resource, rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        ..CompileError::for_resource(r, rule, msg)
    }
}

/// A refusal of something that is not a resource, or of a resource that has
/// already been transformed.
pub(crate) fn refuse_at(resource: &str, pos: &Position, rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        resource: resource.to_owned(),
        rule: rule.name.to_owned(),
        hint: rule.hint.to_owned(),
        msg,
        pos: pos.clone(),
    }
}

/// The Nomad emitter.
pub struct Nomad;

impl Emitter for Nomad {
    fn name(&self) -> &str {
        NAME
    }

    fn supported_resource_types(&self) -> Vec<String> {
        vec!["job".to_owned()]
    }

    /// The job's own fields, from the same table the transform stage checks
    /// against, so the editor and the compiler cannot disagree.
    fn resource_schemas(&self) -> Vec<ResourceSchema> {
        let mut job = ResourceSchema::closed(
            "job",
            "A Nomad job, its fields as Nomad's JSON job specification spells them.",
        )
        .states(&["present"], "present")
        .actions(&["restart"]);
        for (name, shape) in transform::job_fields() {
            let kind = match shape {
                transform::Shape::List(_) => ParamKind::List,
                transform::Shape::Struct(_) | transform::Shape::Map(_) => ParamKind::Map,
                transform::Shape::Free => ParamKind::Any,
            };
            let mut param = ParamSchema::new(name, kind, &format!("The job's `{name}`."));
            if *name == "TaskGroups" {
                param = param.required();
            }
            job = job.param(param);
        }
        vec![job]
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            native_notify: false,
            synthetic_notify: false,
            runtime_condition: false,
            secrets: false,
            credentials: false,
            onprem_credentials: false,
            cluster_credentials: false,
            cloud_credentials: false,
            narrow_endpoint: false,
            narrow_resource: false,
            adopt: Adoption::Converge,
        }
    }

    /// A task's `Templates[].EmbeddedTmpl` is a consul-template, which can
    /// read Nomad Variables, Vault and Consul as the task and write what it
    /// reads into the rendered file. A `{{` placed from data is written as
    /// `{{ "{{" }}`, which the template renders back to the text; outside a
    /// template the transform writes it back as `{{` (see
    /// [`transform::PLACED_BRACES`]).
    fn placed_text(&self) -> Vec<meridian_sdk::PlacedEscape> {
        vec![meridian_sdk::PlacedEscape::anywhere(
            "{{",
            transform::PLACED_BRACES,
        )]
    }

    fn category(&self) -> Category {
        Category::ContainerOrchestration
    }

    fn emit(&self, graph: &ResourceGraph, _data: &Data) -> Result<Emitted, CompileError> {
        // A job's `ID` defaults to its resource id, and is set before
        // references are settled so `${web.ID}` reads it either way.
        let graph = &transform::with_ids(graph);
        let graph = &meridian_sdk::expr::resolve_declared(graph, NAME)?;
        let mut jobs = transform::transform(graph)?;
        let warnings = sort::apply_ordering(graph, &mut jobs)?;
        validate::validate(&jobs)?;
        Ok(Emitted {
            artifact: Artifact {
                files: emit::serialise(&jobs),
            },
            warnings,
        })
    }
}
