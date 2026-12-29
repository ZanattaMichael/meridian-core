//! Compiles a Meridian resource tree into a Puppet manifest and the node
//! statement that binds it to a host, and applies it.
//!
//! The library depends on `meridian-sdk` and nothing else of Meridian's. The
//! four compile stages run in the order the design plan mandates: transform,
//! sort, validate, emit.
//!
//! # How this target differs from Ansible
//!
//! Puppet compiles a catalog instead of running a task list, and the
//! difference shows up in three places worth reading before the mapping table.
//!
//! Ordering is declared, not implied. A manifest's file order means nothing,
//! so every dependency edge becomes an explicit `require` metaparameter and
//! the dependency graph survives into the output intact. The Ansible target
//! has to flatten that graph into one sequence and warn that it discarded
//! parallelism; this target has nothing to warn about.
//!
//! Notification is a refresh, not a named handler. Puppet's `notify` tells a
//! resource that something it depends on changed, and the resource decides
//! what to do about it. There is no way to say which of several actions to
//! take, so this target accepts the actions Puppet can perform and refuses the
//! rest instead of quietly upgrading a reload into a restart.
//!
//! There is no apply-time conditional at all. A catalog is compiled before it
//! reaches the node, so `runtimeWhen` has nowhere to go and the capabilities
//! say so. A document that needs one fails here with an explanation instead of
//! compiling to a manifest that silently ignores it.

// A refusal carries its position and resource by value, as the SDK's does.
#![allow(clippy::result_large_err)]

mod emit;
pub mod inspect;
mod inverse;
mod runner;
mod schemas;
mod sort;
mod transform;
mod validate;

use std::collections::BTreeMap;

use meridian_sdk::rules::{self, Rule};
use meridian_sdk::{
    Adoption, Artifact, Capabilities, Category, CompileError, Data, Emitted, Emitter, Position,
    Resource, ResourceGraph, SshTakes, Value,
};

/// What `bolt` can take of the credential a document reaches its host as:
/// the user and a password in an inventory file, which the runner writes
/// where only the user can read it, and a key through an agent Meridian
/// starts for the run. Nothing of the credential is in the manifest.
pub(crate) const SSH_TAKES: SshTakes = SshTakes {
    tool: "bolt",
    password: Ok(()),
};

fn check_credential(graph: &ResourceGraph) -> Result<(), CompileError> {
    let Some(credential) = &graph.credential else {
        return Ok(());
    };
    meridian_sdk::check_ssh_credential(credential, &SSH_TAKES).map_err(|msg| CompileError {
        target: NAME.to_owned(),
        resource: String::new(),
        rule: rules::UNSUPPORTED_CREDENTIAL.name.to_owned(),
        hint: rules::UNSUPPORTED_CREDENTIAL.hint.to_owned(),
        msg: format!("the credential {:?}: {msg}", credential.name),
        pos: Position::default(),
    })
}

pub use emit::{MANIFEST_PATH, SITE_PATH};
pub use runner::{PuppetRunner, Transport};
pub use schemas::PuppetSchemas;
pub use transform::{supported_resource_types, NATIVE_PATTERNS};

/// The target name a document selects with `spec.target`.
pub const NAME: &str = "puppet";

/// One attribute value. `Bare` is a value Puppet expects unquoted: an ensure
/// value, or a provider name. Quoting one would still parse, but it is not
/// what a Puppet author would have written.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Attr {
    Bare(&'static str),
    Value(Value),
    /// Puppet source written as it is: a secret's `Sensitive(lookup(...))`.
    Source(String),
}

/// The Hiera key the secret `name` is handed over under:
/// `meridian_secret_<name>`.
pub fn secret_key(name: &str) -> String {
    format!("meridian_secret_{name}")
}

/// How a secret is written in the manifest: a lookup of its key, wrapped
/// in `Sensitive` so Puppet redacts it from its own report and diff.
pub fn secret_reference(name: &str) -> String {
    format!("Sensitive(lookup('{}'))", secret_key(name))
}

/// A Puppet resource reference, written `Type['title']` with each segment of
/// the type capitalised (`Mysql::Db['x']`). It is a type and not a
/// preformatted string so the emit stage stays the only place that decides
/// how one is written.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Reference {
    pub r#type: String,
    pub title: String,
}

impl std::fmt::Display for Reference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, segment) in self.r#type.split("::").enumerate() {
            if i > 0 {
                f.write_str("::")?;
            }
            let mut chars = segment.chars();
            if let Some(first) = chars.next() {
                write!(f, "{}{}", first.to_ascii_uppercase(), chars.as_str())?;
            }
        }
        write!(f, "['{}']", self.title)
    }
}

/// One native Puppet resource declaration: a type, a title, its attributes,
/// and the metaparameters that place it in the catalog's graph.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Declaration {
    /// The native type, lower-case as it is written in a declaration.
    pub r#type: String,
    /// The title. Puppet requires it to be unique for its type across the
    /// whole catalog, a stricter rule than any other target has.
    pub title: String,
    /// The attributes, keyed by native name. `ensure` lives here too.
    pub attrs: BTreeMap<String, Attr>,
    /// References this resource is applied after.
    pub require: Vec<Reference>,
    /// References this resource refreshes when it changes.
    pub notify: Vec<Reference>,
    /// Whether the type is Puppet's own rather than one of the shared six,
    /// so its attributes are the document's as written.
    pub native: bool,
    /// Provenance, so a validation failure names the resource the author
    /// wrote.
    pub resource_id: String,
    pub pos: Position,
}

/// A whole compiled document: one class holding every resource, and the host
/// the node statement assigns it to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Manifest {
    pub class: String,
    pub host: String,
    pub resources: Vec<Declaration>,
}

/// The refusal rules only this target has. Everything else it refuses carries
/// a general rule from `meridian_sdk::rules`.
pub(crate) mod own {
    use meridian_sdk::rules::Rule;

    pub(crate) const UNNAMED_SECRET: Rule = Rule::new(
        "unnamed-secret",
        "a param holds a secret the resource tree does not name, so the manifest cannot refer to it",
        "this is a defect in the host that sent the tree, not in the document: report it",
    );

    /// Every rule here, for `Emitter::rules` and the reference page.
    pub(crate) const ALL: &[Rule] = &[UNNAMED_SECRET];
}

/// A refusal of one resource, stamped with this target.
pub(crate) fn refuse(r: &Resource, rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        ..CompileError::for_resource(r, rule, msg)
    }
}

/// A refusal raised against a declaration.
pub(crate) fn refuse_declaration(d: &Declaration, rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        resource: d.resource_id.clone(),
        rule: rule.name.to_owned(),
        hint: rule.hint.to_owned(),
        msg,
        pos: d.pos.clone(),
    }
}

/// The Puppet emitter.
pub struct Puppet;

impl Emitter for Puppet {
    fn name(&self) -> &str {
        NAME
    }

    fn supported_resource_types(&self) -> Vec<String> {
        supported_resource_types()
    }

    fn resource_schemas(&self) -> Vec<meridian_sdk::ResourceSchema> {
        transform::resource_schemas()
    }

    /// `native_notify`: the `notify` metaparameter is Puppet's own mechanism.
    /// That it is narrower than Ansible's is a matter for the mapping table.
    ///
    /// `runtime_condition` is false. A catalog is compiled and then shipped
    /// to the node, so by the time resources are applied there is no
    /// expression left to evaluate.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            native_notify: true,
            synthetic_notify: false,
            runtime_condition: false,
            secrets: true,
            credentials: true,
            cloud_credentials: false,
            onprem_credentials: false,
            cluster_credentials: false,
            narrow_endpoint: false,
            narrow_resource: false,
            adopt: Adoption::Converge,
        }
    }
    fn rules(&self) -> Vec<Rule> {
        own::ALL.to_vec()
    }

    fn category(&self) -> Category {
        Category::ConfigurationManagement
    }

    fn emit(&self, graph: &ResourceGraph, _data: &Data) -> Result<Emitted, CompileError> {
        check_credential(graph)?;
        // A resource here has nothing to read at apply time, so a reference
        // is settled now, from what the document declares, or refused.
        let graph = &meridian_sdk::expr::resolve_declared(graph, NAME)?;
        let mut manifest = transform::transform(graph)?;
        sort::apply_ordering(graph, &mut manifest)?;
        validate::validate(&manifest)?;
        let files = emit::serialise(&manifest)?;
        Ok(Emitted {
            artifact: Artifact { files },
            warnings: Vec::new(),
        })
    }
}
