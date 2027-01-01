//! Stage three: what Hyper-V itself would reject, checked on the whole model
//! so the author is told at their own line.

use std::collections::BTreeMap;

use meridian_sdk::rules;
use meridian_sdk::{CompileError, Value};

use crate::{refuse_at, Host, Kind, Object};

/// The longest name Hyper-V gives a switch or a machine.
const MAX_NAME: usize = 100;

pub(crate) fn validate(host: &Host) -> Result<(), CompileError> {
    // Hyper-V compares names and Windows compares paths without case.
    let mut seen: BTreeMap<(Kind, String), &str> = BTreeMap::new();
    let mut booted: BTreeMap<String, &str> = BTreeMap::new();
    for object in &host.objects {
        match object.kind {
            Kind::Vhd => {
                disk_path(object, "path", &object.name)?;
                if let Some(Value::String(parent)) = object.properties.get("parentPath") {
                    disk_path(object, "parentPath", parent)?;
                    if parent.eq_ignore_ascii_case(&object.name) {
                        return Err(refuse_at(
                            &object.id,
                            &object.pos,
                            &rules::INVALID_PARAM,
                            "has itself as its parentPath".to_owned(),
                        ));
                    }
                }
            }
            Kind::VmSwitch | Kind::VirtualMachine | Kind::VmNetworkAdapter | Kind::VmCheckpoint => {
                name(object)?
            }
        }
        if let Some(Value::String(path)) = object.properties.get("path") {
            if !is_absolute(path) {
                return Err(refuse_at(
                    &object.id,
                    &object.pos,
                    &rules::INVALID_PATH,
                    format!("has the path {path:?}, and Hyper-V needs a full one: D:\\VMs"),
                ));
            }
        }
        if let Some(Value::String(disk)) = object.properties.get("vhd") {
            disk_path(object, "vhd", disk)?;
            if let Some(first) = booted.insert(disk.to_ascii_lowercase(), &object.id) {
                return Err(refuse_at(
                    &object.id,
                    &object.pos,
                    &rules::DUPLICATE_RESOURCE,
                    format!("boots from {disk:?}, which machine {first:?} already boots from"),
                ));
            }
        }
        let key = (object.kind, identity(object));
        if let Some(first) = seen.insert(key, &object.id) {
            return Err(refuse_at(
                &object.id,
                &object.pos,
                &rules::DUPLICATE_RESOURCE,
                format!(
                    "is the {} {:?}, which resource {first:?} already is",
                    object.kind.as_str(),
                    object.qualified()
                ),
            ));
        }
    }
    Ok(())
}

/// What makes two objects of one kind the same object: an adapter and a
/// checkpoint are unique only within their machine, so the machine's name is
/// part of it. Names compare without case, as Hyper-V compares them, and
/// `\u{1}` cannot be in a name (a control character is refused below).
fn identity(object: &Object) -> String {
    match object.owner() {
        Some(vm) => format!(
            "{}\u{1}{}",
            vm.to_ascii_lowercase(),
            object.name.to_ascii_lowercase()
        ),
        None => object.name.to_ascii_lowercase(),
    }
}

fn name(object: &Object) -> Result<(), CompileError> {
    let bad = object.name.chars().any(char::is_control) || object.name.chars().count() > MAX_NAME;
    if bad || object.name.trim() != object.name {
        return Err(refuse_at(
            &object.id,
            &object.pos,
            &rules::INVALID_NAME,
            format!(
                "is named {:?}, and Hyper-V takes a name of at most {MAX_NAME} characters with \
                 no line break and no space at either end",
                object.name
            ),
        ));
    }
    Ok(())
}

/// A full Windows path to a `.vhdx` or `.vhd` file.
fn disk_path(object: &Object, param: &str, path: &str) -> Result<(), CompileError> {
    let lower = path.to_ascii_lowercase();
    if !is_absolute(path) || !(lower.ends_with(".vhdx") || lower.ends_with(".vhd")) {
        return Err(refuse_at(
            &object.id,
            &object.pos,
            &rules::INVALID_PATH,
            format!(
                "has the {param} {path:?}, and Hyper-V needs the full path of a .vhdx or .vhd \
                 file: D:\\VMs\\web.vhdx"
            ),
        ));
    }
    Ok(())
}

/// `C:\...` or `\\server\share\...`, with no line break.
fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive = bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let share = path.starts_with("\\\\") && path.len() > 2;
    (drive || share) && !path.chars().any(char::is_control)
}
