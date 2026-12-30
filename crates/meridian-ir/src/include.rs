//! `include`: resources an expression builds, placed in a document or a
//! composite (issue 448 part 5, decision 0102).
//!
//! What the expression gives is data, not document text: every value is
//! placed literally, so text such as `${{ secret.x }}` or `${id.attr}` in it
//! is never read as an interpolation or a reference. The fields an included
//! resource may have are those that hold only values; `when`, `forEach`,
//! `runtimeWhen`, `adopt` and `composite` are expressions or the tool's own
//! code and are refused.

use std::collections::BTreeMap;

use meridian_value::Value;

use crate::types::{Dependency, IfMissing, Notification, Resource};

/// The most resources one `include` may give.
pub const MAX_INCLUDED: usize = 10_000;

/// The fields an included resource may have.
pub const FIELDS: [&str; 6] = ["id", "type", "state", "params", "dependsOn", "notifies"];

/// The resources `value`, what an `include` gave, describes. `at` is the
/// entry with the `include`: its position and index are theirs.
pub(crate) fn resources(value: Value, at: &Resource) -> Result<Vec<Resource>, String> {
    let items = match value {
        Value::List(items) => items,
        Value::Null => Vec::new(),
        other => {
            return Err(format!(
                "include gives a list of resources, not {}",
                other.describe()
            ))
        }
    };
    if items.len() > MAX_INCLUDED {
        return Err(format!(
            "include gives {} resources, over the limit of {MAX_INCLUDED}",
            items.len()
        ));
    }
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.into_iter().enumerate() {
        out.push(resource(item, at).map_err(|why| format!("item {i}: {why}"))?);
    }
    Ok(out)
}

fn resource(item: Value, at: &Resource) -> Result<Resource, String> {
    let Value::Map(mut fields) = item else {
        return Err(format!("a resource is a mapping, not {}", item.describe()));
    };
    if let Some(name) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!(
            "an included resource has no field {name:?}; it takes: {}",
            FIELDS.join(", ")
        ));
    }
    let id = text(fields.remove("id"), "id")?;
    let r#type = text(fields.remove("type"), "type")?;
    if id.is_empty() {
        return Err("an included resource needs an id".to_owned());
    }
    if r#type.is_empty() {
        return Err(format!("resource {id:?} needs a type"));
    }
    let state = text(fields.remove("state"), "state")?;
    let params = match fields.remove("params") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Map(params)) => params,
        Some(other) => {
            return Err(format!(
                "resource {id:?}: params is a mapping, not {}",
                other.describe()
            ))
        }
    };
    let depends_on = list(fields.remove("dependsOn"), &id, "dependsOn")?
        .into_iter()
        .map(|entry| {
            let resource = match entry {
                Value::String(name) => name,
                Value::Map(mut m) => {
                    if let Some(k) = m.keys().find(|k| k.as_str() != "resource") {
                        return Err(format!(
                            "resource {id:?}: a dependsOn of an included resource takes only \
                             resource, not {k:?}"
                        ));
                    }
                    text(m.remove("resource"), "dependsOn.resource")?
                }
                other => {
                    return Err(format!(
                        "resource {id:?}: a dependsOn entry is a resource's id, not {}",
                        other.describe()
                    ))
                }
            };
            Ok(Dependency {
                resource,
                document: String::new(),
                if_missing: IfMissing::from_text(""),
                when: String::new(),
                pos: at.pos.clone(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let notifies = list(fields.remove("notifies"), &id, "notifies")?
        .into_iter()
        .map(|entry| {
            let Value::Map(mut m) = entry else {
                return Err(format!(
                    "resource {id:?}: a notifies entry is a mapping of resource and action"
                ));
            };
            if let Some(k) = m
                .keys()
                .find(|k| !matches!(k.as_str(), "resource" | "action" | "on"))
            {
                return Err(format!(
                    "resource {id:?}: a notifies of an included resource takes resource, action \
                     and on, not {k:?}"
                ));
            }
            Ok(Notification {
                resource: text(m.remove("resource"), "notifies.resource")?,
                document: String::new(),
                on: text(m.remove("on"), "notifies.on")?,
                action: text(m.remove("action"), "notifies.action")?,
                if_missing: IfMissing::from_text(""),
                when: String::new(),
                pos: at.pos.clone(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Resource {
        id,
        r#type,
        state,
        params,
        depends_on,
        notifies,
        included: true,
        index: at.index,
        pos: at.pos.clone(),
        ..Resource::default()
    })
}

fn text(value: Option<Value>, field: &str) -> Result<String, String> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s),
        Some(other) => Err(format!("{field} is text, not {}", other.describe())),
    }
}

fn list(value: Option<Value>, id: &str, field: &str) -> Result<Vec<Value>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::List(items)) => Ok(items),
        Some(other) => Err(format!(
            "resource {id:?}: {field} is a list, not {}",
            other.describe()
        )),
    }
}
