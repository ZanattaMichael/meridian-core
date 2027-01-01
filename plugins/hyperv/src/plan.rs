//! The plan Meridian builds for Hyper-V: what the host has, compared with
//! what the document wants, as steps the script carries out.
//!
//! Only what the document declares is compared, so a setting it leaves out
//! stays as the host has it.

use std::collections::BTreeMap;

use meridian_sdk::{Change, ChangeAction, RunError, Value};

use crate::{Host, Kind, Object};

/// One object as the script read it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Actual {
    pub exists: bool,
    /// Hyper-V's own id: a switch's or machine's GUID.
    pub host_id: String,
    pub properties: BTreeMap<String, Value>,
    /// Every address the machine's adapters report.
    pub addresses: Vec<String>,
}

/// What the script read, by resource id.
pub(crate) type Reading = BTreeMap<String, Actual>;

/// Reads the script's answer to `read`.
pub(crate) fn reading(json: &str) -> Result<Reading, String> {
    let value = meridian_sdk::decode_value(json.trim().as_bytes())
        .map_err(|e| format!("the script's reading is not JSON: {e}"))?;
    let mut out = Reading::new();
    let objects = value
        .as_map()
        .and_then(|m| m.get("objects"))
        .and_then(Value::as_list)
        .ok_or("the script's reading has no \"objects\"")?;
    for object in objects {
        let Some(map) = object.as_map() else { continue };
        let Some(id) = map.get("id").and_then(Value::as_str) else {
            return Err("the script's reading has an object with no \"id\"".into());
        };
        out.insert(
            id.to_owned(),
            Actual {
                exists: map.get("exists") == Some(&Value::Bool(true)),
                host_id: map
                    .get("hostId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                properties: map
                    .get("properties")
                    .and_then(Value::as_map)
                    .cloned()
                    .unwrap_or_default(),
                addresses: map
                    .get("addresses")
                    .and_then(Value::as_list)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|a| a.as_str().map(str::to_owned))
                    .collect(),
            },
        );
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Create,
    Update,
    Replace,
    Delete,
}

impl Op {
    fn as_str(self) -> &'static str {
        match self {
            Op::Create => "create",
            Op::Update => "update",
            Op::Replace => "replace",
            Op::Delete => "delete",
        }
    }

    fn action(self) -> ChangeAction {
        match self {
            Op::Create => ChangeAction::Create,
            Op::Update => ChangeAction::Update,
            Op::Replace => ChangeAction::Replace,
            Op::Delete => ChangeAction::Delete,
        }
    }
}

/// One thing the script does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Step {
    pub object: Object,
    pub op: Op,
    /// On an update, each setting to change and its new value.
    pub set: BTreeMap<String, Value>,
    /// On an update of a running machine: stop it first, because the
    /// settings changed can only be changed while it is off.
    pub stop_first: bool,
}

impl Step {
    pub(crate) fn change(&self) -> Change {
        let o = &self.object;
        // The cmdlet the step is, for this kind of object. An adapter and a
        // checkpoint are named by their machine and their own name, because
        // neither is unique on the host on its own. An update of a switch or
        // a machine reads `Set`, the line the target page quotes.
        let (create, set, remove) = match o.kind {
            Kind::VmSwitch => ("New-VMSwitch", "Set", "Remove-VMSwitch"),
            Kind::Vhd => ("New-VHD", "Resize-VHD", "Remove-Item"),
            Kind::VirtualMachine => ("New-VM", "Set", "Remove-VM"),
            Kind::VmNetworkAdapter => (
                "Add-VMNetworkAdapter",
                "Set-VMNetworkAdapter",
                "Remove-VMNetworkAdapter",
            ),
            Kind::VmCheckpoint => ("Checkpoint-VM", "Checkpoint-VM", "Remove-VMSnapshot"),
        };
        let named = if o.kind.belongs_to_a_machine() {
            o.qualified()
        } else {
            o.name.clone()
        };
        let summary = match self.op {
            Op::Create => format!("{create} {named}"),
            Op::Delete => format!("{remove} {named}"),
            Op::Replace => format!("{remove} and {create} {named}"),
            Op::Update => {
                let mut said = format!("{set} {named}");
                let keys: Vec<&str> = self.set.keys().map(String::as_str).collect();
                said.push_str(&format!(": {}", keys.join(", ")));
                if self.stop_first {
                    said.push_str(" (stops the machine, then starts it again)");
                }
                said
            }
        };
        Change {
            resource: o.id.clone(),
            action: self.op.action(),
            summary,
        }
    }

    /// The step as the script reads it.
    pub(crate) fn encode(&self) -> Value {
        let mut map = BTreeMap::new();
        map.insert(
            "object".to_owned(),
            crate::emit::encode_object(&self.object),
        );
        map.insert("op".to_owned(), Value::String(self.op.as_str().to_owned()));
        map.insert("set".to_owned(), Value::Map(self.set.clone()));
        map.insert("stopFirst".to_owned(), Value::Bool(self.stop_first));
        Value::Map(map)
    }
}

/// The settings a running machine must be off to change.
const OFFLINE: &[&str] = &[
    "dynamicMemory",
    "memoryStartupBytes",
    "processorCount",
    "secureBoot",
];

/// The params that steer Meridian and are not settings on the host.
const NOT_COMPARED: &[&str] = &["path", "vm", "waitForAddress"];

/// What an apply would do, in order: removals of absent objects last first,
/// then the rest first to last.
pub(crate) fn steps(host: &Host, reading: &Reading) -> Result<Vec<Step>, RunError> {
    let mut steps = Vec::new();
    let missing = Actual::default();
    for object in host.objects.iter().rev().filter(|o| !o.present) {
        if reading.get(&object.id).unwrap_or(&missing).exists {
            steps.push(step(object, Op::Delete));
        }
    }
    for object in host.objects.iter().filter(|o| o.present) {
        let actual = reading.get(&object.id).unwrap_or(&missing);
        if let Some(step) = compare(object, actual)? {
            steps.push(step);
        }
    }
    Ok(steps)
}

/// What `meridian destroy` removes: every object the document makes that is
/// there, last first. A disk the document only uses is left alone.
pub(crate) fn destroy_steps(host: &Host, reading: &Reading) -> Vec<Step> {
    host.objects
        .iter()
        .rev()
        .filter(|o| o.present && (o.kind != Kind::Vhd || o.makes_disk()))
        .filter(|o| reading.get(&o.id).is_some_and(|a| a.exists))
        .map(|o| step(o, Op::Delete))
        .collect()
}

fn step(object: &Object, op: Op) -> Step {
    Step {
        object: object.clone(),
        op,
        set: BTreeMap::new(),
        stop_first: false,
    }
}

fn compare(object: &Object, actual: &Actual) -> Result<Option<Step>, RunError> {
    if !actual.exists {
        if object.kind == Kind::Vhd && !object.makes_disk() {
            return Err(RunError::new(format!(
                "{}: the disk {} is not on the host, and the document gives no sizeBytes or \
                 parentPath to make it",
                object.id, object.name
            )));
        }
        return Ok(Some(step(object, Op::Create)));
    }
    let mut set = BTreeMap::new();
    for (key, wanted) in &object.properties {
        if NOT_COMPARED.contains(&key.as_str()) {
            continue;
        }
        let have = actual.properties.get(key).unwrap_or(&Value::Null);
        let same = match (key.as_str(), wanted, have) {
            // Hyper-V gave the adapter a dynamic MAC address: the document
            // asks for a fixed one, so an address that happens to be the one
            // the document names is still not the address it asked for.
            ("macAddress", _, _)
                if actual.properties.get("dynamicMacAddress") == Some(&Value::Bool(true)) =>
            {
                false
            }
            // A machine boots from its disk when the disk is one of those
            // attached to it.
            ("vhd", Value::String(w), Value::List(attached)) => attached
                .iter()
                .any(|a| a.as_str().is_some_and(|a| a.eq_ignore_ascii_case(w))),
            (_, Value::String(w), Value::String(h)) => {
                // Hyper-V names and Windows paths compare without case;
                // notes are the author's text and compare exactly.
                if key == "notes" {
                    w == h
                } else {
                    w.eq_ignore_ascii_case(h)
                }
            }
            (_, w, h) => w == h,
        };
        if !same {
            set.insert(key.clone(), wanted.clone());
        }
    }
    let replace = match object.kind {
        Kind::VirtualMachine => set.contains_key("generation"),
        Kind::Vhd => set.contains_key("type") || set.contains_key("parentPath"),
        // A checkpoint cannot be changed once taken, and nothing an adapter
        // keeps is replaced: both are made or removed, never re-made for a
        // setting.
        Kind::VmSwitch | Kind::VmNetworkAdapter | Kind::VmCheckpoint => false,
    };
    if replace {
        return Ok(Some(step(object, Op::Replace)));
    }
    if object.kind == Kind::Vhd {
        if let (Some(Value::Int(wanted)), Some(Value::Int(have))) = (
            object.properties.get("sizeBytes"),
            actual.properties.get("sizeBytes"),
        ) {
            if wanted < have {
                return Err(RunError::new(format!(
                    "{}: the disk {} is {have} bytes, and the document asks for {wanted}; \
                     Meridian does not shrink a disk, because what is past the new end would \
                     be lost. Give the size it has, or make a new disk",
                    object.id, object.name
                )));
            }
        }
    }
    if set.is_empty() {
        return Ok(None);
    }
    let running = actual.properties.get("running") == Some(&Value::Bool(true));
    let stop_first = object.kind == Kind::VirtualMachine
        && running
        && set.keys().any(|k| OFFLINE.contains(&k.as_str()));
    Ok(Some(Step {
        object: object.clone(),
        op: Op::Update,
        set,
        stop_first,
    }))
}

/// The first address a later stage can reach the machine at: IPv4 before
/// IPv6, never a link-local one.
pub(crate) fn usable_address(addresses: &[String]) -> Option<String> {
    let usable = |a: &&String| {
        let lower = a.to_ascii_lowercase();
        !a.is_empty() && !lower.starts_with("169.254.") && !lower.starts_with("fe80:")
    };
    addresses
        .iter()
        .filter(usable)
        .find(|a| !a.contains(':'))
        .or_else(|| addresses.iter().find(usable))
        .cloned()
}
