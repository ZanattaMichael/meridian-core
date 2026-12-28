//! Stage four: serialisation. The artifact is the desired state as JSON and
//! the script that reads and changes the host, which is the same file for
//! every document.
//!
//! The runner reads `hyperv.json` back with [`parse`], so the two halves of
//! the plugin share one model and nothing about the document is kept
//! anywhere else.

use std::collections::BTreeMap;

use meridian_sdk::{Position, Value};

use crate::{Host, Kind, Object, OutputPart, SCRIPT};

/// The desired state's path inside the artifact.
pub const DESIRED_PATH: &str = "hyperv.json";
/// The script's path inside the artifact.
pub const SCRIPT_PATH: &str = "meridian-hyperv.ps1";

pub(crate) fn serialise(host: &Host) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    files.insert(DESIRED_PATH.to_owned(), encode(host).pretty());
    files.insert(SCRIPT_PATH.to_owned(), SCRIPT.to_owned());
    files
}

fn map(entries: Vec<(&str, Value)>) -> Value {
    Value::Map(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

fn text(s: &str) -> Value {
    Value::String(s.to_owned())
}

pub(crate) fn encode_object(o: &Object) -> Value {
    map(vec![
        (
            "after",
            Value::List(o.after.iter().map(|a| text(a)).collect()),
        ),
        ("id", text(&o.id)),
        ("name", text(&o.name)),
        ("present", Value::Bool(o.present)),
        ("properties", Value::Map(o.properties.clone())),
        ("type", text(o.kind.as_str())),
    ])
}

fn encode(host: &Host) -> Value {
    let outputs = host
        .outputs
        .iter()
        .map(|(name, parts)| {
            let parts = parts
                .iter()
                .map(|p| match p {
                    OutputPart::Text(t) => map(vec![("text", text(t))]),
                    OutputPart::Read { id, field } => {
                        map(vec![("field", text(field)), ("id", text(id))])
                    }
                })
                .collect();
            map(vec![("name", text(name)), ("parts", Value::List(parts))])
        })
        .collect();
    map(vec![
        (
            "objects",
            Value::List(host.objects.iter().map(encode_object).collect()),
        ),
        ("outputs", Value::List(outputs)),
    ])
}

/// Reads `hyperv.json` back. An artifact this plugin did not write is an
/// error naming what is wrong with it.
pub(crate) fn parse(json: &str) -> Result<Host, String> {
    let value = meridian_sdk::decode_value(json.as_bytes())?;
    let field = |v: &Value, k: &str| -> Result<Value, String> {
        v.as_map()
            .and_then(|m| m.get(k))
            .cloned()
            .ok_or_else(|| format!("{DESIRED_PATH} has no {k:?} where one is expected"))
    };
    let string = |v: &Value, k: &str| -> Result<String, String> {
        field(v, k)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("{DESIRED_PATH}: {k:?} is not text"))
    };
    let mut host = Host::default();
    for o in field(&value, "objects")?.as_list().unwrap_or_default() {
        let kind_name = string(o, "type")?;
        let kind = Kind::from_type(&kind_name).ok_or_else(|| {
            format!("{DESIRED_PATH}: {kind_name:?} is not a type this plugin writes")
        })?;
        host.objects.push(Object {
            id: string(o, "id")?,
            kind,
            name: string(o, "name")?,
            present: field(o, "present")? == Value::Bool(true),
            properties: field(o, "properties")?
                .as_map()
                .cloned()
                .unwrap_or_default(),
            after: field(o, "after")?
                .as_list()
                .unwrap_or_default()
                .iter()
                .filter_map(|a| a.as_str().map(str::to_owned))
                .collect(),
            pos: Position::default(),
        });
    }
    for output in field(&value, "outputs")?.as_list().unwrap_or_default() {
        let mut parts = Vec::new();
        for part in field(output, "parts")?.as_list().unwrap_or_default() {
            if let Ok(t) = string(part, "text") {
                parts.push(OutputPart::Text(t));
            } else {
                parts.push(OutputPart::Read {
                    id: string(part, "id")?,
                    field: string(part, "field")?,
                });
            }
        }
        host.outputs.push((string(output, "name")?, parts));
    }
    Ok(host)
}
