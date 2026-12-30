//! The Hyper-V plugin: virtual switches, virtual disks and virtual machines on
//! a Windows host with the Hyper-V role.
//!
//! Hyper-V has no plan of its own. Meridian builds one (decision 0077): the
//! artifact is the desired state as JSON (`hyperv.json`) and a fixed
//! PowerShell script (`meridian-hyperv.ps1`) that reads the host and carries
//! out steps with Hyper-V's own cmdlets. The runner asks the script what is
//! there, compares it with the document, and on apply hands it the steps.
//! Nothing in the script is built from the document: it reads both files as
//! data.
//!
//! The target owns objects on the Hyper-V host. What runs inside a guest
//! belongs to a later ResourceSet (`dsc`, `ansible`, ...).
//!
//! # Types
//!
//! | Type | Names it | Made with |
//! |---|---|---|
//! | `vmSwitch` | `name` | `New-VMSwitch` |
//! | `vhd` | `path` | `New-VHD` |
//! | `virtualMachine` | `name` | `New-VM` |
//! | `vmNetworkAdapter` | `vm` and `name` | `Add-VMNetworkAdapter` |
//! | `vmCheckpoint` | `vm` and `name` | `Checkpoint-VM` |
//!
//! A native `vm` would collide with the common type `vm` (issue 151), so the
//! machine is `virtualMachine`. The last two belong to a machine: they are
//! found by the machine's name and their own, and never exist without it.

// A refusal carries its position and resource by value, as the SDK's does.
#![allow(clippy::result_large_err)]

mod emit;
mod plan;
mod runner;
mod sort;
mod transform;
mod validate;

use std::collections::BTreeMap;

use meridian_sdk::rules::Rule;
use meridian_sdk::{
    Adoption, Artifact, Capabilities, Category, CompileError, Data, Emitted, Emitter, ParamKind,
    ParamSchema, Position, Resource, ResourceGraph, ResourceSchema, Value, Warning,
};

pub use emit::{DESIRED_PATH, SCRIPT_PATH};
pub use runner::{settings, HypervRunner, ADDRESS_WAIT_VARIABLE, HOST_VARIABLE, PROGRAM_VARIABLE};

/// The target name a document selects with `spec.target`.
pub const NAME: &str = "hyperv";

/// The warning every compile carries until the target has run on a real
/// Hyper-V host: its tests run the script against stand-in cmdlets only.
pub const EXPERIMENTAL: &str = "experimental: tested against stand-in Hyper-V cmdlets only, not yet on a real Hyper-V host; review the plan before you apply it";

/// The PowerShell script the artifact carries, as shipped.
pub const SCRIPT: &str = include_str!("meridian-hyperv.ps1");

/// The kinds of object the target manages, in the order they are made when
/// nothing else orders them: a switch and a disk before the machine, and the
/// machine before the adapters and checkpoints that belong to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    VmSwitch,
    Vhd,
    VirtualMachine,
    VmNetworkAdapter,
    VmCheckpoint,
}

impl Kind {
    pub(crate) fn from_type(name: &str) -> Option<Kind> {
        match name {
            "vmSwitch" => Some(Kind::VmSwitch),
            "vhd" => Some(Kind::Vhd),
            "virtualMachine" => Some(Kind::VirtualMachine),
            "vmNetworkAdapter" => Some(Kind::VmNetworkAdapter),
            "vmCheckpoint" => Some(Kind::VmCheckpoint),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::VmSwitch => "vmSwitch",
            Kind::Vhd => "vhd",
            Kind::VirtualMachine => "virtualMachine",
            Kind::VmNetworkAdapter => "vmNetworkAdapter",
            Kind::VmCheckpoint => "vmCheckpoint",
        }
    }

    /// Whether the object belongs to a machine: it is found by the machine's
    /// name and its own, and takes the param `vm`.
    pub(crate) fn belongs_to_a_machine(self) -> bool {
        matches!(self, Kind::VmNetworkAdapter | Kind::VmCheckpoint)
    }
}

/// The resource types, sorted.
pub(crate) const TYPES: [&str; 5] = [
    "vhd",
    "virtualMachine",
    "vmCheckpoint",
    "vmNetworkAdapter",
    "vmSwitch",
];

/// One object on the host, as the document wants it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Object {
    /// The resource's id.
    pub id: String,
    pub kind: Kind,
    /// What Hyper-V names it by: the switch's or machine's name, the disk's
    /// path.
    pub name: String,
    pub present: bool,
    /// The settings the document declares, under the param's own name, with
    /// sizes in bytes and references settled. Only these are compared.
    pub properties: BTreeMap<String, Value>,
    /// The ids this object must come after: its `dependsOn` and what it
    /// refers to.
    pub after: Vec<String>,
    pub pos: Position,
}

impl Object {
    /// Whether apply waits for this machine's address: it should be running,
    /// it is connected to a switch, and the document did not turn the wait
    /// off.
    pub(crate) fn waits_for_address(&self) -> bool {
        self.kind == Kind::VirtualMachine
            && self.present
            && self.properties.get("running") != Some(&Value::Bool(false))
            && self.properties.get("waitForAddress") != Some(&Value::Bool(false))
            && self.properties.contains_key("switch")
    }

    /// Whether Meridian makes this disk, rather than only using one that is
    /// there: it says how (a size, or a parent).
    pub(crate) fn makes_disk(&self) -> bool {
        self.properties.contains_key("sizeBytes") || self.properties.contains_key("parentPath")
    }

    /// The machine this object belongs to, for an adapter or a checkpoint:
    /// the `vm` param, settled to the machine's name.
    pub(crate) fn owner(&self) -> Option<&str> {
        if !self.kind.belongs_to_a_machine() {
            return None;
        }
        self.properties.get("vm").and_then(Value::as_str)
    }

    /// How a plan line and a refusal name the object: `web-01/nic1` for an
    /// adapter or a checkpoint, which are only unique within a machine, and
    /// the object's own name for everything else.
    pub(crate) fn qualified(&self) -> String {
        match self.owner() {
            Some(vm) => format!("{vm}/{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// One part of an output's value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OutputPart {
    Text(String),
    /// A field the host reports for an object: `id` or `privateAddress`.
    Read {
        id: String,
        field: String,
    },
}

/// The whole model of one document.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Host {
    pub objects: Vec<Object>,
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

/// The compiling half of the plugin.
pub struct Hyperv;

impl Emitter for Hyperv {
    fn name(&self) -> &str {
        NAME
    }

    fn supported_resource_types(&self) -> Vec<String> {
        TYPES.iter().map(|t| (*t).to_owned()).collect()
    }

    fn resource_schemas(&self) -> Vec<ResourceSchema> {
        transform::PARAMS
            .iter()
            .map(|(kind, params)| {
                let mut schema = ResourceSchema::closed(kind.as_str(), describe(*kind))
                    .states(&["present", "absent"], "present");
                for (name, param_kind, required, description) in params.iter() {
                    let mut param = ParamSchema::new(name, *param_kind, description);
                    // A whole number's accepted values are checked when the
                    // document compiles; the editor schema lists text only.
                    if let (Some(values), ParamKind::String) =
                        (transform::values(*kind, name), param_kind)
                    {
                        param = param.values(values);
                    }
                    if *required {
                        param = param.required();
                    }
                    schema = schema.param(param);
                }
                schema
            })
            .collect()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            native_notify: false,
            synthetic_notify: false,
            runtime_condition: false,
            secrets: false,
            credentials: false,
            cloud_credentials: false,
            narrow_endpoint: false,
            narrow_resource: false,
            onprem_credentials: false,
            cluster_credentials: false,
            // Hyper-V keeps no record of what Meridian made: an object is
            // found by its name, so adopting one is converging it.
            adopt: Adoption::Converge,
        }
    }

    fn category(&self) -> Category {
        Category::InfrastructureAsCode
    }

    fn emit(&self, graph: &ResourceGraph, _data: &Data) -> Result<Emitted, CompileError> {
        let mut host = transform::transform(graph)?;
        let mut warnings = vec![Warning {
            target: NAME.to_owned(),
            resource: String::new(),
            msg: EXPERIMENTAL.to_owned(),
        }];
        warnings.extend(sort::apply_ordering(graph, &mut host)?);
        validate::validate(&host)?;
        Ok(Emitted {
            artifact: Artifact {
                files: emit::serialise(&host),
            },
            warnings,
        })
    }
}

fn describe(kind: Kind) -> &'static str {
    match kind {
        Kind::VmSwitch => "A Hyper-V virtual switch (`New-VMSwitch`). Reads: `${id.id}`.",
        Kind::Vhd => {
            "A virtual hard disk file (`New-VHD`). Made when it has a `sizeBytes` or a \
             `parentPath`; otherwise only used, and never removed. Reads: `${id.path}`."
        }
        Kind::VirtualMachine => {
            "A Hyper-V virtual machine (`New-VM`). Reads: `${id.id}`, `${id.privateAddress}`."
        }
        Kind::VmNetworkAdapter => {
            "A network adapter on a machine (`Add-VMNetworkAdapter`), found by the machine's name \
             and its own. Reads: `${id.id}`."
        }
        Kind::VmCheckpoint => {
            "A checkpoint of a machine (`Checkpoint-VM`), found by the machine's name and its own. \
             Reads: `${id.id}`."
        }
    }
}

/// The param kinds, for the tables in [`transform`].
pub(crate) const TEXT: ParamKind = ParamKind::String;
pub(crate) const FLAG: ParamKind = ParamKind::Bool;
pub(crate) const COUNT: ParamKind = ParamKind::Integer;
pub(crate) const SIZE: ParamKind = ParamKind::Any;
