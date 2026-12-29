//! Compiles a Meridian infrastructure document into a Terraform configuration
//! and runs it with `terraform`.
//!
//! # What a document looks like to this target
//!
//! Terraform's vocabulary is its providers', and there are thousands of
//! resource types. This target does not hide them behind a smaller one: a
//! resource's `type` is the Terraform type and its `params` are that type's
//! arguments, exactly as the provider documents them.
//!
//! | `type` | Becomes |
//! |---|---|
//! | `aws_instance`, `azurerm_resource_group`, any `<provider>_<type>` | a `resource` block named by the resource's id |
//! | `data.<type>` | a `data` block |
//! | `module` | a `module` block |
//! | `variable` | a `variable` block; a stage's inputs arrive through these |
//! | `local` | one entry of `locals`, from the param `value` |
//! | `provider` | a `provider` block; `source` and `version` go to `required_providers` |
//! | `backend` | the `backend` block, whose type is the resource's id |
//!
//! What Meridian adds is the wiring. `${web_vm.public_ip}` in a param or an
//! output refers to another resource of the document by its id, and is
//! rewritten to Terraform's own address for it. `dependsOn` becomes
//! `depends_on` unless such a reference already implies the order. A document's
//! outputs become `output` blocks, which is how a later stage learns the
//! address of the machine this one creates.
//!
//! # Why the output is JSON
//!
//! The configuration is written in Terraform's JSON syntax (`main.tf.json`),
//! not HCL. In HCL a nested block and a map-valued argument are written
//! differently, and only the provider's schema says which one a param is. In
//! the JSON syntax Terraform makes that decision itself, so a document needs
//! no schema to compile correctly.

// A refusal carries its position and resource by value, as the SDK's does.
#![allow(clippy::result_large_err)]

mod common;
mod emit;
mod import;
pub mod inspect;
pub mod machine;
mod runner;
mod schemas;
mod sort;
mod transform;
mod validate;

use std::collections::{BTreeMap, BTreeSet};

use meridian_sdk::rules::Rule;
use meridian_sdk::{
    Adoption, Artifact, Capabilities, Category, CloudTakes, CompileError, Data, Emitted, Emitter,
    Position, Resource, ResourceGraph, Value,
};

pub use common::{CLOUDS, SETTINGS_KEYS as COMMON_SETTINGS_KEYS};
pub use emit::CONFIG_PATH;

/// Replaces the common infrastructure types of a tree with the AWS or Azure
/// provider's own resources, as this target does before it compiles. The
/// OpenTofu target reads the same providers and calls this too; a refusal
/// is stamped with `target`.
pub fn lower_common(graph: &ResourceGraph, target: &str) -> Result<ResourceGraph, CompileError> {
    common::lower(graph).map_err(|e| CompileError {
        target: target.to_owned(),
        ..e
    })
}

/// The common infrastructure types as this target and OpenTofu take them,
/// described for editors.
pub fn common_schemas() -> Vec<meridian_sdk::ResourceSchema> {
    meridian_sdk::infra::common_type_names()
        .into_iter()
        .map(|name| meridian_sdk::infra::common_schema(name, &common::params(name)))
        .collect()
}
pub use import::TerraformImporter;
pub use runner::TerraformRunner;
pub use schemas::{TerraformSchemas, PROBE_PATH};

/// The target name a document selects with `spec.target`.
pub const NAME: &str = "terraform";

/// The name of the input variable the secret `name` is handed over as:
/// `meridian_secret_<name>`.
pub fn secret_variable(name: &str) -> String {
    format!("meridian_secret_{name}")
}

/// How a secret is written in the configuration: a reference to its
/// variable.
pub fn secret_reference(name: &str) -> String {
    format!("${{var.{}}}", secret_variable(name))
}

/// Declares the sensitive input variable each of the graph's secrets is
/// handed over as, so the configuration is complete on its own and the
/// value is marked sensitive wherever terraform shows it.
fn secret_variables(graph: &ResourceGraph, config: &mut Config) {
    for secret in &graph.secrets {
        config.blocks.push(Block {
            kind: Kind::Variable,
            r#type: String::new(),
            name: secret_variable(&secret.name),
            body: BTreeMap::from([
                ("type".to_owned(), Value::from("string")),
                ("sensitive".to_owned(), Value::Bool(true)),
            ]),
            refs: BTreeSet::new(),
            pos: Position::default(),
        });
    }
}

/// What kind of block a resource became.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Provider,
    Backend,
    Variable,
    Local,
    Data,
    Module,
    Managed,
}

impl Kind {
    /// What a person calls a block of this kind, as it reads after "is".
    pub fn described(self) -> &'static str {
        match self {
            Kind::Provider => "a provider block",
            Kind::Backend => "a backend block",
            Kind::Variable => "a variable",
            Kind::Local => "a local value",
            Kind::Data => "a data source",
            Kind::Module => "a module",
            Kind::Managed => "a resource",
        }
    }

    /// Whether `depends_on` may name a block of this kind, or be written on
    /// one. Settings, variables and local values have no place in an order:
    /// Terraform works them out before, or as part of, everything else.
    pub fn orderable(self) -> bool {
        matches!(self, Kind::Managed | Kind::Data | Kind::Module)
    }
}

/// One block of the configuration.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Block {
    pub kind: Kind,
    /// The Terraform type: `aws_instance` for a resource or a data source,
    /// the provider's local name for a provider, the backend type for a
    /// backend. Empty for a module.
    pub r#type: String,
    /// The block's name, which is the resource's id.
    pub name: String,
    pub body: BTreeMap<String, Value>,
    /// The ids of the other resources this block's arguments refer to.
    pub refs: BTreeSet<String>,
    pub pos: Position,
}

impl Block {
    /// How the rest of the configuration refers to this block, when it can.
    pub fn address(&self) -> Option<String> {
        match self.kind {
            Kind::Managed => Some(format!("{}.{}", self.r#type, self.name)),
            Kind::Data => Some(format!("data.{}.{}", self.r#type, self.name)),
            Kind::Module => Some(format!("module.{}", self.name)),
            Kind::Variable => Some(format!("var.{}", self.name)),
            Kind::Local => Some(format!("local.{}", self.name)),
            Kind::Provider | Kind::Backend => None,
        }
    }
}

/// A whole configuration.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Config {
    pub blocks: Vec<Block>,
    /// `required_providers`, by local name.
    pub required_providers: BTreeMap<String, Value>,
    /// The `import` blocks a resource's `adopt` compiles to: the address it
    /// is taken under and the tool's own identifier, in declaration order.
    pub imports: Vec<(String, String)>,
    /// Output name to its value expression.
    pub outputs: Vec<(String, Value, Position)>,
}

impl Config {
    pub fn block(&self, id: &str) -> Option<&Block> {
        self.blocks.iter().find(|b| b.name == id)
    }
}

/// A refusal of one resource, stamped with this target.
/// How `terraform` takes a cloud credential: the AWS, Azure and Google
/// providers read their login from the environment, a certificate and a
/// service account key from a file the environment names, and an account to
/// impersonate from the environment too. The artifact holds nothing of it.
pub(crate) const CLOUD_TAKES: CloudTakes = CloudTakes {
    tool: "terraform",
    providers: &["aws", "azure", "gcp"],
    azure_certificate: Ok(()),
    gcp_impersonation: Ok(()),
};

/// Refuses a credential the providers cannot take, at compile, so that
/// nothing is fetched for it.
fn check_credential(graph: &ResourceGraph) -> Result<(), CompileError> {
    let Some(credential) = &graph.credential else {
        return Ok(());
    };
    meridian_sdk::check_cloud_credential(credential, &CLOUD_TAKES).map_err(|msg| CompileError {
        target: NAME.to_owned(),
        resource: String::new(),
        rule: meridian_sdk::rules::UNSUPPORTED_CREDENTIAL.name.to_owned(),
        hint: meridian_sdk::rules::UNSUPPORTED_CREDENTIAL.hint.to_owned(),
        msg: format!("the credential {:?}: {msg}", credential.name),
        pos: Position::default(),
    })
}

pub(crate) fn refuse(r: &Resource, rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        ..CompileError::for_resource(r, rule, msg)
    }
}

/// A refusal that is about the document and not one resource.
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

/// The Terraform emitter.
pub struct Terraform;

impl Emitter for Terraform {
    fn name(&self) -> &str {
        NAME
    }

    fn supported_resource_types(&self) -> Vec<String> {
        [
            "<provider>_<type>",
            "address",
            "backend",
            "data.<type>",
            "disk",
            "dnsRecord",
            "firewall",
            "kubernetesCluster",
            "local",
            "module",
            "network",
            "objectStore",
            "provider",
            "subnet",
            "variable",
            "vm",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    /// Terraform has no handler to run when something changes. The nearest it
    /// has is `replace_triggered_by`, which destroys and recreates the
    /// notified resource. That is a synthetic notify with a real cost, so it
    /// is declared as one and every use of it is warned about.
    ///
    /// There is no apply-time conditional: a plan is computed before anything
    /// is touched.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            native_notify: false,
            synthetic_notify: true,
            runtime_condition: false,
            secrets: true,
            credentials: false,
            cloud_credentials: true,
            onprem_credentials: false,
            cluster_credentials: false,
            narrow_endpoint: false,
            narrow_resource: false,
            adopt: Adoption::Import,
        }
    }

    fn category(&self) -> Category {
        Category::InfrastructureAsCode
    }

    /// `cloud`, `location` and `resourceGroup`: where the common
    /// infrastructure types are mapped to. See the target's page.
    fn settings_keys(&self) -> Vec<String> {
        common::SETTINGS_KEYS.map(str::to_owned).to_vec()
    }

    /// The common infrastructure types, described for editors. The tool's
    /// own types come from `meridian schema sync`.
    fn resource_schemas(&self) -> Vec<meridian_sdk::ResourceSchema> {
        common_schemas()
    }

    fn emit(&self, graph: &ResourceGraph, _data: &Data) -> Result<Emitted, CompileError> {
        check_credential(graph)?;
        // The common types become the cloud's own resources first, so every
        // later stage sees a document of Terraform types only.
        let graph = &common::lower(graph)?;
        // A secret in a param is written as a reference to a sensitive input
        // variable, which the runner gives its value from a private file.
        let graph = &graph.secrets_written_as(secret_reference);
        let mut config = transform::transform(graph)?;
        secret_variables(graph, &mut config);
        let warnings = sort::apply_ordering(graph, &mut config)?;
        validate::validate(&config)?;
        Ok(Emitted {
            artifact: Artifact {
                files: emit::serialise(&config),
            },
            warnings,
        })
    }
}
