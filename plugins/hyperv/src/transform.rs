//! Stage one: map each resource to an object on the Hyper-V host, or refuse
//! it.
//!
//! Params are spelled as the cmdlets' own parameters (`switchType`,
//! `memoryStartupBytes`). A size is bytes, or text such as `4GB`, read as
//! PowerShell reads it (1 KB = 1024 bytes).

use std::collections::{BTreeMap, BTreeSet};

use meridian_sdk::{expr, rules};
use meridian_sdk::{CompileError, ParamKind, Resource, ResourceGraph, Value};

use crate::{refuse, refuse_at, Host, Kind, Object, OutputPart, COUNT, FLAG, SIZE, TEXT};

type Param = (&'static str, ParamKind, bool, &'static str);

const SWITCH_PARAMS: &[Param] = &[
    (
        "allowManagementOS",
        FLAG,
        false,
        "Whether the host itself keeps a connection through an `External` switch.",
    ),
    (
        "name",
        TEXT,
        false,
        "The switch's name. The resource's id unless given.",
    ),
    (
        "netAdapterName",
        TEXT,
        false,
        "The host's network adapter an `External` switch is bound to, by name.",
    ),
    ("notes", TEXT, false, "Notes Hyper-V keeps with the switch."),
    (
        "switchType",
        TEXT,
        false,
        "`Internal` (the default), `Private`, or `External` with `netAdapterName`.",
    ),
];

const VHD_PARAMS: &[Param] = &[
    (
        "parentPath",
        TEXT,
        false,
        "The parent of a differencing disk: a path, or a reference to a `vhd`: `${base}`.",
    ),
    (
        "path",
        TEXT,
        true,
        "The disk's file on the host, ending `.vhdx` or `.vhd`: `D:\\VMs\\web.vhdx`.",
    ),
    (
        "sizeBytes",
        SIZE,
        false,
        "The disk's size: bytes, or text such as `40GB`. It can grow, never shrink.",
    ),
    (
        "type",
        TEXT,
        false,
        "`Dynamic` (the default), `Fixed`, or `Differencing` (the default with `parentPath`).",
    ),
];

const VM_PARAMS: &[Param] = &[
    (
        "dynamicMemory",
        FLAG,
        false,
        "Whether Hyper-V may give the machine more or less memory as it runs.",
    ),
    (
        "generation",
        COUNT,
        false,
        "`2` (the default, UEFI) or `1` (BIOS). Changing it replaces the machine.",
    ),
    (
        "memoryStartupBytes",
        SIZE,
        false,
        "The memory the machine starts with: bytes, or text such as `4GB`. `1GB` unless given.",
    ),
    (
        "name",
        TEXT,
        false,
        "The machine's name. The resource's id unless given.",
    ),
    (
        "notes",
        TEXT,
        false,
        "Notes Hyper-V keeps with the machine.",
    ),
    (
        "path",
        TEXT,
        false,
        "Where Hyper-V keeps the machine's configuration; the host's default unless given. \
         Read only when the machine is made.",
    ),
    (
        "processorCount",
        COUNT,
        false,
        "How many virtual processors.",
    ),
    (
        "running",
        FLAG,
        false,
        "Whether the machine should be running. True unless given.",
    ),
    (
        "secureBoot",
        FLAG,
        false,
        "Whether UEFI Secure Boot is on. Generation 2 only.",
    ),
    (
        "switch",
        TEXT,
        false,
        "The switch the machine's network adapter is connected to: a name, or a reference \
         to a `vmSwitch`: `${lan}`.",
    ),
    (
        "vhd",
        TEXT,
        false,
        "The disk the machine boots from: a path, or a reference to a `vhd`: `${disk}`.",
    ),
    (
        "waitForAddress",
        FLAG,
        false,
        "Whether apply waits for the running machine to report an address. True unless given; \
         when false, reading `${id.privateAddress}` is refused.",
    ),
];

const ADAPTER_PARAMS: &[Param] = &[
    (
        "macAddress",
        TEXT,
        false,
        "A fixed MAC address: 12 hex digits, `00155D010203` or `00-15-5D-01-02-03`. \
         Hyper-V gives it a dynamic one unless given.",
    ),
    (
        "name",
        TEXT,
        false,
        "The adapter's name inside the machine. The resource's id unless given.",
    ),
    (
        "switch",
        TEXT,
        false,
        "The switch it is connected to: a name, or a reference to a `vmSwitch`: `${lan}`.",
    ),
    (
        "vm",
        TEXT,
        true,
        "The machine the adapter is on: a name, or a reference to a `virtualMachine`: `${web}`.",
    ),
];

const CHECKPOINT_PARAMS: &[Param] = &[
    (
        "name",
        TEXT,
        false,
        "The checkpoint's name. The resource's id unless given.",
    ),
    (
        "vm",
        TEXT,
        true,
        "The machine the checkpoint is taken of: a name, or a reference to a \
         `virtualMachine`: `${web}`.",
    ),
];

/// Every type's params, sorted by name.
pub(crate) const PARAMS: [(Kind, &[Param]); 5] = [
    (Kind::Vhd, VHD_PARAMS),
    (Kind::VirtualMachine, VM_PARAMS),
    (Kind::VmCheckpoint, CHECKPOINT_PARAMS),
    (Kind::VmNetworkAdapter, ADAPTER_PARAMS),
    (Kind::VmSwitch, SWITCH_PARAMS),
];

const SWITCH_TYPES: &[&str] = &["External", "Internal", "Private"];
const VHD_TYPES: &[&str] = &["Differencing", "Dynamic", "Fixed"];

/// The values a param may take, where the set is closed.
pub(crate) fn values(kind: Kind, param: &str) -> Option<&'static [&'static str]> {
    match (kind, param) {
        (Kind::VmSwitch, "switchType") => Some(SWITCH_TYPES),
        (Kind::Vhd, "type") => Some(VHD_TYPES),
        (Kind::VirtualMachine, "generation") => Some(&["1", "2"]),
        _ => None,
    }
}

fn params_of(kind: Kind) -> &'static [Param] {
    PARAMS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, p)| *p)
        .unwrap_or(&[])
}

/// The params that point at another object, the kind they point at, and
/// what of it they read.
fn pointer(kind: Kind, param: &str) -> Option<Kind> {
    match (kind, param) {
        (Kind::VirtualMachine, "switch") => Some(Kind::VmSwitch),
        (Kind::VirtualMachine, "vhd") | (Kind::Vhd, "parentPath") => Some(Kind::Vhd),
        (Kind::VmNetworkAdapter | Kind::VmCheckpoint, "vm") => Some(Kind::VirtualMachine),
        (Kind::VmNetworkAdapter, "switch") => Some(Kind::VmSwitch),
        _ => None,
    }
}

/// What each type reports for a document's outputs.
const READS: &[(Kind, &str)] = &[
    (Kind::Vhd, "path"),
    (Kind::VirtualMachine, "id"),
    (Kind::VirtualMachine, "privateAddress"),
    (Kind::VmCheckpoint, "id"),
    (Kind::VmNetworkAdapter, "id"),
    (Kind::VmSwitch, "id"),
];

pub(crate) fn transform(graph: &ResourceGraph) -> Result<Host, CompileError> {
    let kinds: BTreeMap<&str, Kind> = graph
        .resources
        .iter()
        .map(|r| {
            Kind::from_type(&r.r#type)
                .map(|k| (r.id.as_str(), k))
                .ok_or_else(|| {
                    refuse(
                        r,
                        &rules::UNSUPPORTED_RESOURCE_TYPE,
                        format!(
                            "has the type {:?}, which this target cannot express (supported: {})",
                            r.r#type,
                            crate::TYPES.join(", ")
                        ),
                    )
                })
        })
        .collect::<Result<_, _>>()?;

    // The ids each resource refers to, found before references are settled,
    // so the order they imply is kept.
    let mut referred: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut pointed = graph.clone();
    for r in &mut pointed.resources {
        let kind = kinds[r.id.as_str()];
        let original = r.clone();
        let mut ids = BTreeSet::new();
        for (name, value) in r.params.iter_mut() {
            if let Value::String(text) = value {
                for part in expr::parse(text).unwrap_or_default() {
                    if let expr::Part::Expr(e) = part {
                        let (head, _) = expr::head(&e);
                        if kinds.contains_key(head) {
                            ids.insert(head.to_owned());
                        }
                    }
                }
                if let Some(wanted) = pointer(kind, name) {
                    if let Some(rewritten) =
                        bare_reference(&original, name, text, wanted, graph, &kinds)?
                    {
                        *text = rewritten;
                    }
                }
            }
        }
        ids.remove(&r.id);
        referred.insert(r.id.clone(), ids);
    }
    // Every other `${id.param}` reads what the document declares: the host
    // has nothing a param could read at apply time.
    let resolved = expr::resolve_declared(&pointed, crate::NAME)?;

    let mut host = Host::default();
    for r in &resolved.resources {
        let mut object = object(r, kinds[r.id.as_str()])?;
        object.after = referred
            .remove(&r.id)
            .unwrap_or_default()
            .into_iter()
            .collect();
        host.objects.push(object);
    }
    host.outputs = outputs(graph, &host)?;
    Ok(host)
}

/// A param that is one bare reference, `${id}`, to an object of the kind it
/// points at, written as the reference to that object's name or path.
fn bare_reference(
    r: &Resource,
    param: &str,
    text: &str,
    wanted: Kind,
    graph: &ResourceGraph,
    kinds: &BTreeMap<&str, Kind>,
) -> Result<Option<String>, CompileError> {
    let parts = expr::parse(text).unwrap_or_default();
    let [expr::Part::Expr(e)] = parts.as_slice() else {
        return Ok(None);
    };
    let (head, path) = expr::head(e);
    if !path.is_empty() {
        return Ok(None);
    }
    let Some(kind) = kinds.get(head) else {
        return Err(refuse(
            r,
            &rules::INVALID_REFERENCE,
            format!("param {param:?}: ${{{head}}} names no resource in this document"),
        ));
    };
    if *kind != wanted {
        return Err(refuse(
            r,
            &rules::INVALID_REFERENCE,
            format!(
                "param {param:?}: ${{{head}}} is a {}, and {param} takes a {}",
                kind.as_str(),
                wanted.as_str()
            ),
        ));
    }
    let target = graph
        .resources
        .iter()
        .find(|t| t.id == head)
        .expect("declared");
    Ok(Some(match wanted {
        Kind::Vhd => format!("${{{head}.path}}"),
        _ if target.params.contains_key("name") => format!("${{{head}.name}}"),
        _ => head.to_owned(),
    }))
}

fn object(r: &Resource, kind: Kind) -> Result<Object, CompileError> {
    if !r.runtime_when.is_empty() {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_RUNTIME_CONDITION,
            format!(
                "has the runtime condition {:?}, and Hyper-V evaluates nothing on the host",
                r.runtime_when
            ),
        ));
    }
    let present = match r.state.as_str() {
        "" | "present" => true,
        "absent" => false,
        other => {
            return Err(refuse(
                r,
                &rules::UNSUPPORTED_STATE,
                format!("has the state {other:?} (supported: present, absent)"),
            ))
        }
    };
    let params = params_of(kind);
    if let Some(unknown) = r
        .params
        .keys()
        .find(|k| !params.iter().any(|p| p.0 == k.as_str()))
    {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_PARAM,
            format!(
                "has the param {unknown:?}, which a {} does not take (supported: {})",
                kind.as_str(),
                params.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    let naming = if kind == Kind::Vhd { "path" } else { "name" };
    if !present {
        // What it takes to find an absent object: its own name, and for an
        // adapter or a checkpoint the machine it belongs to.
        let identity: &[&str] = if kind.belongs_to_a_machine() {
            &["name", "vm"]
        } else {
            &[naming]
        };
        if let Some(extra) = r.params.keys().find(|k| !identity.contains(&k.as_str())) {
            let takes = if identity.len() == 1 {
                format!("{:?}", identity[0])
            } else {
                identity
                    .iter()
                    .map(|a| format!("{a:?}"))
                    .collect::<Vec<_>>()
                    .join(" and ")
            };
            return Err(refuse(
                r,
                &rules::PARAM_CONFLICTS_WITH_STATE,
                format!(
                    "has the param {extra:?}, and an absent {} takes only {takes}",
                    kind.as_str()
                ),
            ));
        }
    }
    let mut properties = BTreeMap::new();
    for (name, param_kind, _, _) in params {
        let Some(value) = r.params.get(*name).filter(|v| !matches!(v, Value::Null)) else {
            continue;
        };
        let read = match *param_kind {
            ParamKind::String => Value::String(text(r, name, value)?),
            ParamKind::Bool => match value {
                Value::Bool(b) => Value::Bool(*b),
                other => return Err(invalid(r, name, other, "true or false")),
            },
            ParamKind::Integer => match value {
                Value::Int(n) if *n > 0 => Value::Int(*n),
                other => return Err(invalid(r, name, other, "a whole number above 0")),
            },
            _ => Value::Int(size(r, name, value)?),
        };
        if let Some(allowed) = values(kind, name) {
            let shown = match &read {
                Value::Int(n) => n.to_string(),
                Value::String(s) => s.clone(),
                _ => String::new(),
            };
            if !allowed.contains(&shown.as_str()) {
                return Err(refuse(
                    r,
                    &rules::INVALID_PARAM,
                    format!(
                        "has the param {name:?} as {shown:?} (accepted: {})",
                        allowed.join(", ")
                    ),
                ));
            }
        }
        properties.insert((*name).to_owned(), read);
    }
    let name = match properties.remove(naming) {
        Some(Value::String(s)) => s,
        _ if kind == Kind::Vhd => {
            return Err(refuse(
                r,
                &rules::MISSING_PARAM,
                "needs the param \"path\": the disk's file on the host".to_owned(),
            ))
        }
        _ => r.id.clone(),
    };
    if kind.belongs_to_a_machine() && !properties.contains_key("vm") {
        return Err(refuse(
            r,
            &rules::MISSING_PARAM,
            format!(
                "needs the param \"vm\": the machine the {} belongs to",
                kind.as_str()
            ),
        ));
    }
    let mut object = Object {
        id: r.id.clone(),
        kind,
        name,
        present,
        properties,
        after: Vec::new(),
        pos: r.pos.clone(),
    };
    if present {
        defaults(r, &mut object)?;
    }
    Ok(object)
}

/// Fills in what Hyper-V would otherwise choose, where the document can say
/// it, and refuses settings that only make sense together.
fn defaults(r: &Resource, object: &mut Object) -> Result<(), CompileError> {
    let has = |p: &str| object.properties.contains_key(p);
    let text_of = |o: &Object, p: &str| {
        o.properties
            .get(p)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    match object.kind {
        Kind::VmSwitch => {
            let switch_type = text_of(object, "switchType").unwrap_or_else(|| "Internal".into());
            if switch_type == "External" && !has("netAdapterName") {
                return Err(refuse(
                    r,
                    &rules::MISSING_PARAM,
                    "is an External switch, which needs the param \"netAdapterName\": the host's \
                     adapter it is bound to"
                        .to_owned(),
                ));
            }
            if switch_type != "External" {
                if let Some(p) = ["netAdapterName", "allowManagementOS"]
                    .into_iter()
                    .find(|p| has(p))
                {
                    return Err(refuse(
                        r,
                        &rules::INVALID_PARAM,
                        format!("has the param {p:?}, which only an External switch takes"),
                    ));
                }
            }
            object
                .properties
                .insert("switchType".into(), Value::String(switch_type));
        }
        Kind::Vhd => {
            let declared = text_of(object, "type");
            let vhd_type = match (declared.as_deref(), has("parentPath"), has("sizeBytes")) {
                (None | Some("Differencing"), true, _) => "Differencing",
                (Some(t), true, _) => {
                    return Err(refuse(
                        r,
                        &rules::INVALID_PARAM,
                        format!(
                            "has a parentPath, which makes a Differencing disk, and the type {t:?}"
                        ),
                    ))
                }
                (Some("Differencing"), false, _) => {
                    return Err(refuse(
                        r,
                        &rules::MISSING_PARAM,
                        "is a Differencing disk, which needs the param \"parentPath\"".to_owned(),
                    ))
                }
                (t, false, true) => {
                    if t == Some("Fixed") {
                        "Fixed"
                    } else {
                        "Dynamic"
                    }
                }
                (Some(_), false, false) => {
                    return Err(refuse(
                        r,
                        &rules::MISSING_PARAM,
                        "has a type and no \"sizeBytes\": a disk Meridian makes needs a size or a \
                         parentPath, and a disk it only uses takes no type"
                            .to_owned(),
                    ))
                }
                (None, false, false) => return Ok(()),
            };
            object
                .properties
                .insert("type".into(), Value::String(vhd_type.into()));
        }
        Kind::VirtualMachine => {
            let generation = match object.properties.get("generation") {
                Some(Value::Int(g)) => *g,
                _ => 2,
            };
            if generation == 1 && has("secureBoot") {
                return Err(refuse(
                    r,
                    &rules::INVALID_PARAM,
                    "has the param \"secureBoot\", and a generation 1 machine has no UEFI"
                        .to_owned(),
                ));
            }
            object
                .properties
                .insert("generation".into(), Value::Int(generation));
            object
                .properties
                .entry("running".into())
                .or_insert(Value::Bool(true));
        }
        Kind::VmNetworkAdapter => {
            if let Some(Value::String(mac)) = object.properties.get("macAddress") {
                let normal = normalize_mac(mac);
                let ok = normal.len() == 12 && normal.chars().all(|c| c.is_ascii_hexdigit());
                if !ok {
                    return Err(refuse(
                        r,
                        &rules::INVALID_PARAM,
                        format!(
                            "has the param \"macAddress\" as {mac:?}, and it must be 12 hex \
                             digits: 00155D010203"
                        ),
                    ));
                }
                object
                    .properties
                    .insert("macAddress".into(), Value::String(normal));
            }
        }
        Kind::VmCheckpoint => {}
    }
    Ok(())
}

/// A MAC address as Hyper-V reports it: 12 upper-case hex digits, with the
/// separators an author may write taken out.
pub(crate) fn normalize_mac(mac: &str) -> String {
    mac.chars()
        .filter(|c| *c != '-' && *c != ':' && *c != '.')
        .collect::<String>()
        .to_ascii_uppercase()
}

fn text(r: &Resource, name: &str, value: &Value) -> Result<String, CompileError> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Ok(s.clone()),
        Value::String(_) => Err(refuse(
            r,
            &rules::EMPTY_PARAM,
            format!("has the param {name:?} empty"),
        )),
        other => Err(invalid(r, name, other, "text")),
    }
}

fn invalid(r: &Resource, name: &str, value: &Value, wanted: &str) -> CompileError {
    refuse(
        r,
        &rules::INVALID_PARAM,
        format!(
            "has the param {name:?} as {}, and it must be {wanted}",
            value.describe()
        ),
    )
}

/// A size in bytes: a whole number, or text with `KB`, `MB`, `GB` or `TB`.
fn size(r: &Resource, name: &str, value: &Value) -> Result<i64, CompileError> {
    let wanted = "bytes, or text such as \"40GB\"";
    let bytes = match value {
        Value::Int(n) => Some(*n),
        Value::String(text) => parse_size(text),
        _ => None,
    };
    match bytes {
        Some(n) if n > 0 => Ok(n),
        _ => Err(refuse(
            r,
            &rules::INVALID_PARAM,
            format!(
                "has the param {name:?} as {}, and it must be {wanted}",
                match value {
                    Value::String(s) => format!("{s:?}"),
                    other => other.describe().to_owned(),
                }
            ),
        )),
    }
}

/// Reads `40GB` as PowerShell does: 1 KB is 1024 bytes.
pub(crate) fn parse_size(text: &str) -> Option<i64> {
    let text = text.trim();
    let upper = text.to_ascii_uppercase();
    let (number, shift) = [("KB", 10), ("MB", 20), ("GB", 30), ("TB", 40)]
        .iter()
        .find_map(|(unit, shift)| {
            upper
                .strip_suffix(unit)
                .map(|n| (n.trim().to_owned(), *shift))
        })
        .unwrap_or((upper.clone(), 0));
    let n: i64 = number.parse().ok()?;
    n.checked_mul(1i64 << shift)
}

/// Each output's value, as text and reads of what the host reports.
fn outputs(
    graph: &ResourceGraph,
    host: &Host,
) -> Result<Vec<(String, Vec<OutputPart>)>, CompileError> {
    let mut outputs = Vec::new();
    for output in &graph.outputs {
        let fail = |rule: &meridian_sdk::rules::Rule, msg: String| {
            refuse_at(
                "",
                &output.pos,
                rule,
                format!("output {:?}: {msg}", output.name),
            )
        };
        let mut parts = Vec::new();
        for part in expr::parse(&output.value).map_err(|m| fail(&rules::INVALID_REFERENCE, m))? {
            let e = match part {
                expr::Part::Text(text) => {
                    parts.push(OutputPart::Text(text));
                    continue;
                }
                expr::Part::Expr(e) => e,
            };
            let (head, path) = expr::head(&e);
            let Some(object) = host.objects.iter().find(|o| o.id == head) else {
                return Err(fail(
                    &rules::INVALID_REFERENCE,
                    format!(
                        "${{{e}}} refers to {head:?}, which is not a resource in this document"
                    ),
                ));
            };
            let field = path.strip_prefix('.').unwrap_or_default();
            let readable: Vec<&str> = READS
                .iter()
                .filter(|(k, _)| *k == object.kind)
                .map(|(_, f)| *f)
                .collect();
            if !readable.contains(&field) {
                return Err(fail(
                    &rules::INVALID_REFERENCE,
                    format!(
                        "${{{e}}} reads {field:?}, and a {} reports {}",
                        object.kind.as_str(),
                        readable
                            .iter()
                            .map(|f| format!("${{{head}.{f}}}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
            if !object.present {
                return Err(fail(
                    &rules::UNSUPPORTED_OUTPUT,
                    format!("${{{e}}} reads {head:?}, which the document removes"),
                ));
            }
            if field == "privateAddress" && !object.waits_for_address() {
                return Err(fail(
                    &rules::UNSUPPORTED_OUTPUT,
                    format!(
                        "${{{e}}} reads the address of {head:?}, and apply does not wait for one: \
                         the machine {}",
                        if object.properties.get("running") == Some(&Value::Bool(false)) {
                            "is not running"
                        } else if object.properties.get("waitForAddress")
                            == Some(&Value::Bool(false))
                        {
                            "sets waitForAddress to false"
                        } else {
                            "is connected to no switch"
                        }
                    ),
                ));
            }
            parts.push(OutputPart::Read {
                id: head.to_owned(),
                field: field.to_owned(),
            });
        }
        outputs.push((output.name.clone(), parts));
    }
    Ok(outputs)
}
