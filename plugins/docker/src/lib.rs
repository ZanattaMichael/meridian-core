//! Compiles a Meridian document into a Compose file and brings it up with
//! `docker compose`.
//!
//! # What a document looks like to this target
//!
//! A resource's `type` is one of the things a Compose file declares
//! (`service`, `network`, `volume`, `config`, `secret`) and its `params` are
//! that element's fields, exactly as the Compose specification documents
//! them. The resource's id is the element's name in the file.
//!
//! One resource may have the type `project`. It is not part of the Compose
//! file: it says what the project is called, which Docker daemon it runs on
//! and how it is brought up (`name`, `host`, `context`, `directory`,
//! `profiles`, `wait`, `wait_timeout`). A document that names a target host
//! runs on that host's daemon over SSH.
//!
//! # What is checked before Docker sees it
//!
//! An attribute Compose does not know is refused, with the one that was
//! probably meant. So is a network, volume, config or secret a service uses
//! and the document does not declare, a `depends_on` that names something
//! that is not a service, and services that wait for each other in a circle.
//!
//! # References
//!
//! Inside `params`, `${id}` is the name of another element of the document.
//! An output is read after the project is up: `${web.port.80}` is the host
//! port that port 80 of the service is published on, and any other path, such
//! as `${web.State.Status}`, is read from `docker inspect` of the service's
//! container.
//!
//! # Ordering and notification
//!
//! `dependsOn` between two services is Compose's own `depends_on`, waiting
//! for the other service to be healthy when it declares a healthcheck and to
//! have started when it does not. `notifies`
//! with the action `restart` from one service to another is `depends_on` with
//! `restart: true`, which Compose acts on itself. From anything else (a
//! config, a secret, a network, a volume) it is a checksum of the notifier in
//! a label on the service: when the notifier changes the label does, and
//! Compose recreates the container. That one is a synthetic notify and is
//! declared as one.

// A refusal carries its position and resource by value, as the SDK's does.
#![allow(clippy::result_large_err)]

mod check;
mod emit;
mod import;
mod runner;
mod schemas;
mod sort;
mod transform;
mod validate;

use std::collections::BTreeMap;

use meridian_sdk::rules::{self, Rule};
use meridian_sdk::{
    holds_secret, Adoption, Artifact, Capabilities, Category, CompileError, Data, Emitted, Emitter,
    Position, Resource, ResourceGraph, Value,
};

pub use check::known_keys;
pub use emit::{COMPOSE_PATH, PROJECT_PATH};
pub use import::DockerImporter;
pub use runner::DockerRunner;
pub use schemas::ComposeSchemas;

/// The target name a document selects with `spec.target`.
pub const NAME: &str = "docker";

/// The top-level sections of a Compose file, in the order they are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Service,
    Network,
    Volume,
    Config,
    Secret,
}

impl Section {
    pub const ALL: [Section; 5] = [
        Section::Service,
        Section::Network,
        Section::Volume,
        Section::Config,
        Section::Secret,
    ];

    /// The resource type that selects the section.
    pub fn type_name(self) -> &'static str {
        match self {
            Section::Service => "service",
            Section::Network => "network",
            Section::Volume => "volume",
            Section::Config => "config",
            Section::Secret => "secret",
        }
    }

    /// The section's key in the Compose file.
    pub fn key(self) -> &'static str {
        match self {
            Section::Service => "services",
            Section::Network => "networks",
            Section::Volume => "volumes",
            Section::Config => "configs",
            Section::Secret => "secrets",
        }
    }
}

/// One element of the Compose file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Element {
    /// The resource's id, which is also the element's name in the file.
    pub id: String,
    pub section: Section,
    pub body: BTreeMap<String, Value>,
    pub pos: Position,
    /// The resource carried `adopt: replace`: the runner removes an existing
    /// container of this name before it brings the project up, so the
    /// document takes over what already exists.
    pub adopt: bool,
}

/// What the project is called and where it runs, from the document's
/// `project` resource.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Project {
    pub name: String,
    /// A daemon address such as `ssh://deploy@web01`, or empty for the local
    /// one.
    pub host: String,
    /// A Docker context, or empty.
    pub context: String,
    /// The directory relative paths in the file are resolved against. Empty
    /// means the directory Meridian keeps the compiled file in.
    pub directory: String,
    /// The Compose profiles to bring up with the project.
    pub profiles: Vec<String>,
    /// Wait for every service to be running, or healthy, before an apply
    /// reports success.
    pub wait: bool,
    /// How long to wait, in seconds. Zero leaves it to Compose.
    pub wait_timeout: u64,
}

/// One piece of an output's value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OutputPart {
    Text(String),
    /// The host port a service's port is published on.
    Port {
        service: String,
        port: String,
    },
    /// A path into `docker inspect` of the service's container.
    Inspect {
        service: String,
        path: String,
    },
}

/// A whole Compose project.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Composition {
    pub project: Project,
    pub elements: Vec<Element>,
    pub outputs: Vec<(String, Vec<OutputPart>)>,
}

/// The variable Compose reads a secret from: the runner hands every secret
/// over in a private `.env` file given to each `docker compose` call with
/// `--env-file`, and the file names the variables.
pub fn secret_variable(name: &str) -> String {
    format!("meridian_secret_{name}")
}

/// What a secret in a param is written as in the Compose file: Compose's
/// own interpolation of the variable, resolved when the file is read and
/// never written to disk by Meridian.
pub fn secret_reference(name: &str) -> String {
    format!("${{{}}}", secret_variable(name))
}

/// A secret has one place on this target, as [decision 0022] decides: a
/// service's params, where Compose interpolates the variable the runner's
/// private environment file sets, or a `secret` element's `value`, which is
/// the secret itself. Everywhere else the value would reach a Compose object
/// the Docker daemon holds and prints back — a `config`'s `content`, a
/// `network`'s or a `volume`'s fields, a `secret` element's other params —
/// or the command line `docker` is given, so it is refused at compile.
///
/// [decision 0022]: https://github.com/ZanattaMichael/meridian-core/blob/main/docs/decisions/0022-a-secret-has-one-place-on-each-containers-target.md
fn refuse_secret_outside_its_place(graph: &ResourceGraph) -> Result<(), CompileError> {
    let known = |t: &str| t == "project" || Section::ALL.iter().any(|s| s.type_name() == t);
    for r in graph.resources.iter().filter(|r| known(&r.r#type)) {
        let Some((name, _)) = r.params.iter().find(|(key, value)| {
            holds_secret(value)
                && !(r.r#type == "service" || (r.r#type == "secret" && key.as_str() == "value"))
        }) else {
            continue;
        };
        // The two places a secret may go are named in every message; the
        // reason the place it was written in cannot take one differs.
        let msg = match r.r#type.as_str() {
            "project" => format!(
                "param {name:?} of the project holds a secret, and the project's settings are \
                 the command line docker is given, where a secret cannot go. A secret goes in a \
                 service's params, or as the value of a secret element, which Compose reads from \
                 a private environment file"
            ),
            "secret" => format!(
                "param {name:?} of the secret holds a secret, and a secret element takes one in \
                 `value` only, which Compose reads from a private environment file; file and \
                 environment name a place to read one from. A secret goes in a service's params, \
                 or as the value of a secret element"
            ),
            _ => format!(
                "param {name:?} of the {} holds a secret, and the element is written into the \
                 Compose file as it stands, where Compose hands the value to the Docker daemon, \
                 which keeps it. A secret goes in a service's params, or as the value of a secret \
                 element, which Compose reads from a private environment file",
                r.r#type
            ),
        };
        return Err(refuse(r, &rules::UNSUPPORTED_SECRET_PLACE, msg));
    }
    Ok(())
}

/// A refusal of one resource, stamped with this target.
pub(crate) fn refuse(r: &Resource, rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        ..CompileError::for_resource(r, rule, msg)
    }
}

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

/// The Docker emitter.
pub struct Docker;

impl Emitter for Docker {
    fn name(&self) -> &str {
        NAME
    }

    fn supported_resource_types(&self) -> Vec<String> {
        let mut types: Vec<String> = Section::ALL
            .iter()
            .map(|s| s.type_name())
            .chain(["project"])
            .map(str::to_owned)
            .collect();
        // Sorted, as the SDK asks of every target.
        types.sort();
        types
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            native_notify: true,
            synthetic_notify: true,
            runtime_condition: false,
            secrets: true,
            credentials: false,
            cloud_credentials: false,
            onprem_credentials: false,
            cluster_credentials: false,
            narrow_endpoint: false,
            narrow_resource: false,
            adopt: Adoption::Replace,
        }
    }

    fn category(&self) -> Category {
        Category::Containerization
    }

    fn emit(&self, graph: &ResourceGraph, _data: &Data) -> Result<Emitted, CompileError> {
        refuse_secret_outside_its_place(graph)?;
        let mut composition = transform::transform(graph)?;
        let mut warnings = sort::apply_ordering(graph, &mut composition)?;
        validate::validate(&composition)?;
        if composition.project.directory.is_empty() {
            for element in &composition.elements {
                warnings.extend(check::relative_paths(element));
            }
        }
        Ok(Emitted {
            artifact: Artifact {
                files: emit::serialise(&composition),
            },
            warnings,
        })
    }
}
