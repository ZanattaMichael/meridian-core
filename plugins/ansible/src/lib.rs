//! Compiles a Meridian resource tree into an Ansible playbook and inventory,
//! and runs it with `ansible-playbook`.
//!
//! The library depends on `meridian-sdk` and on the two crates plugins share
//! for writing YAML and importing, and on nothing of the compiler's. If this
//! target can be written against the public SDK, so can one Meridian's
//! authors never anticipated. The binary that serves it over the
//! plugin protocol is `main.rs`; the library is ordinary code, so the emitter
//! can be tested without a process boundary.
//!
//! The four compile stages run in the order the design plan mandates:
//! transform, sort, validate, emit. Each is a separate module, and emit does
//! no mapping or ordering work of its own.

// A refusal carries its position and resource by value, as the SDK's does.
#![allow(clippy::result_large_err)]

mod emit;
mod import;
mod inspect;
mod inverse;
mod runner;
mod schemas;
mod sort;
mod transform;
mod validate;

use std::collections::BTreeMap;

use meridian_sdk::rules::Rule;
use meridian_sdk::{
    Adoption, Artifact, Capabilities, Category, CompileError, Data, Emitted, Emitter, PlacedEscape,
    Position, Resource, ResourceGraph, Value,
};

pub use emit::{INVENTORY_PATH, PLAYBOOK_PATH};
pub use import::AnsibleImporter;
pub use inverse::DESTROY_PLAYBOOK_PATH;
pub use runner::{AnsibleRunner, DOC_VARIABLE, GALAXY_VARIABLE};
pub use schemas::AnsibleSchemas;
pub use transform::{supported_resource_types, NATIVE_PATTERN};

/// The target name a document selects with `spec.target`.
pub const NAME: &str = "ansible";

/// The module a `mount` compiles to, forward and in the destroy-time inverse.
pub(crate) const MOUNT_MODULE: &str = "ansible.posix.mount";

/// What every variable a secret is handed over as starts with.
pub const SECRET_VARIABLE_PREFIX: &str = "meridian_secret_";

/// The name of the Ansible variable the secret `name` is handed over as:
/// `meridian_secret_<name>`.
pub fn secret_variable(name: &str) -> String {
    format!("{SECRET_VARIABLE_PREFIX}{name}")
}

/// How a secret is written in a playbook: a Jinja reference to its variable.
pub fn secret_reference(name: &str) -> String {
    format!("{{{{ {} }}}}", secret_variable(name))
}

/// How an imported value is written in a playbook: a Jinja reference to the
/// variable of that name. The runner hands it over in the same private
/// extra-vars file the document's secrets arrive in, whose path only the
/// command line names.
pub fn import_reference(name: &str) -> String {
    format!("{{{{ {name} }}}}")
}

/// Ansible's own variables, which an import of the same name would replace:
/// an extra variable outranks every other, so `hostvars` or `omit` would no
/// longer mean what Ansible makes them.
const MAGIC_VARIABLES: &[&str] = &[
    "environment",
    "group_names",
    "groups",
    "hostvars",
    "inventory_dir",
    "inventory_file",
    "inventory_hostname",
    "inventory_hostname_short",
    "item",
    "lookup",
    "omit",
    "play_hosts",
    "playbook_dir",
    "q",
    "query",
    "role_name",
    "role_names",
    "role_path",
    "vars",
];

/// Refuses an import whose name Ansible or this target already uses. It
/// arrives as an extra variable, which outranks every other: `ansible_host`
/// or `ansible_become` would retarget or re-privilege the play, and
/// `meridian_secret_<x>` or `ansible_password` would collide with a value
/// the runner hands over in the same file.
fn check_import_names(graph: &ResourceGraph) -> Result<(), CompileError> {
    for name in &graph.imports {
        let reserved = name.starts_with("ansible_")
            || name.starts_with(SECRET_VARIABLE_PREFIX)
            || MAGIC_VARIABLES.contains(&name.as_str());
        if reserved {
            return Err(CompileError {
                target: NAME.to_owned(),
                ..CompileError::at(
                    "",
                    &meridian_sdk::Position::default(),
                    &meridian_sdk::rules::RESERVED_NAME,
                    format!(
                        "import {name:?} would replace Ansible's own variable of that name, or \
                         one Meridian hands over, because an imported value arrives as an extra \
                         variable, which outranks every other; names starting with `ansible_` \
                         or `{SECRET_VARIABLE_PREFIX}` and Ansible's magic variables are taken"
                    ),
                )
            });
        }
    }
    Ok(())
}

/// The Ansible variable a credential's password is handed over as, in the
/// same private extra-vars file as the document's secrets.
pub const PASSWORD_VARIABLE: &str = "ansible_password";

/// The inventory variable a credential's user is written as.
pub const USER_VARIABLE: &str = "ansible_user";

/// One native Ansible task or handler: the module to run, its arguments, and
/// the structural keys around it. It is the native tree the transform stage
/// produces and the emit stage serialises.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Task {
    /// The task's `name:` key, which is also what handlers are notified by,
    /// so it must be unique within the play.
    pub name: String,
    /// The fully-qualified module name, for example `ansible.builtin.package`.
    pub module: String,
    /// The module's arguments, keyed by native argument name.
    pub args: BTreeMap<String, Value>,
    /// The handler names this task triggers on change.
    pub notify: Vec<String>,
    /// A target-native runtime conditional. It is only ever populated from a
    /// resource's `runtimeWhen`: a compile-time `when` is pruned long before
    /// this stage and must never reach the output.
    pub when: String,
    /// Whether the task calls a module the document named itself, whose
    /// arguments this plugin passes through and does not know.
    pub native: bool,
    /// Provenance, kept so a validation failure can name the resource the
    /// author wrote and not the task it became.
    pub resource_id: String,
    pub pos: Position,
}

/// A whole Ansible play.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Playbook {
    pub name: String,
    pub hosts: String,
    /// Host variables written after the host in the inventory, such as the
    /// `ansible_user` a credential names. Never a secret: a secret field of
    /// the credential reaches the runner, which hands it over privately.
    pub inventory_vars: Vec<(String, String)>,
    pub tasks: Vec<Task>,
    pub handlers: Vec<Task>,
}

/// A refusal of one resource, stamped with this target.
pub(crate) fn refuse(r: &Resource, rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        ..CompileError::for_resource(r, rule, msg)
    }
}

/// The Ansible emitter.
pub struct Ansible;

impl Emitter for Ansible {
    fn name(&self) -> &str {
        NAME
    }

    fn supported_resource_types(&self) -> Vec<String> {
        supported_resource_types()
    }

    fn resource_schemas(&self) -> Vec<meridian_sdk::ResourceSchema> {
        transform::resource_schemas()
    }

    /// `native_notify`: notify and handlers are Ansible's own mechanism, so
    /// nothing is synthesised.
    ///
    /// `runtime_condition`: a task's `when:` is evaluated on the node at apply
    /// time, which is what `runtimeWhen` needs. It is deliberately not used
    /// for ordinary `when`, which Meridian evaluates and prunes long before
    /// this stage.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            native_notify: true,
            synthetic_notify: false,
            runtime_condition: true,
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

    /// Ansible renders every string in a task's arguments through Jinja on
    /// the control machine, so a value placed from data that holds `{{`
    /// would be an expression, and `lookup('pipe', ...)` in it a command.
    /// Each Jinja opening is written as an expression that yields itself,
    /// which Jinja renders back to the text. What the author wrote in the
    /// document is untouched: a Jinja expression written there is passed
    /// through, as the target's page says.
    fn placed_text(&self) -> Vec<PlacedEscape> {
        vec![
            PlacedEscape::anywhere("{{", "{{ '{{' }}"),
            PlacedEscape::anywhere("{%", "{{ '{%' }}"),
            PlacedEscape::anywhere("{#", "{{ '{#' }}"),
        ]
    }

    fn category(&self) -> Category {
        Category::ConfigurationManagement
    }

    /// Runs the four compile stages in order.
    ///
    /// The resolved hierarchy data is not consumed: Meridian bakes resolved
    /// values into the tree as literals before a plugin sees it.
    fn emit(&self, graph: &ResourceGraph, _data: &Data) -> Result<Emitted, CompileError> {
        // A resource here has nothing to read at apply time, so a reference
        // is settled now, from what the document declares, or refused.
        // A secret in a param is written as the variable the runner hands
        // ansible-playbook in a private extra-vars file; never as a value.
        let graph = graph.secrets_written_as(secret_reference);
        // A value imported from another document is written as the variable
        // the runner hands over with `--extra-vars`, so a param reads it as
        // `${user_data}` and the playbook holds no value.
        check_import_names(&graph)?;
        let graph = graph.imports_written_as(import_reference);
        let graph = &meridian_sdk::expr::resolve_declared(&graph, NAME)?;
        let playbook = transform::transform(graph)?;
        let warnings = sort::check_order(graph)?;
        validate::validate(&playbook)?;
        // The tasks arrive in the tree's apply order, which the sort stage
        // just confirmed is a valid linear sequence. Leaving them as they are
        // keeps one ordering decision in the codebase instead of two.
        // A task that reads a sensitive import prints none of it.
        let quiet: Vec<String> = graph
            .sensitive_imports
            .iter()
            .map(|name| import_reference(name))
            .collect();
        let files = emit::serialise(&playbook, &quiet);
        Ok(Emitted {
            artifact: Artifact { files },
            warnings,
        })
    }
}
