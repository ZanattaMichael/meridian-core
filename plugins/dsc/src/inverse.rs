//! The inverse of a compiled node configuration: the configuration
//! `meridian destroy` runs through DscPipelineRunner to remove what the
//! forward configuration made.
//!
//! It is derived from the artifact the plugin itself wrote, so nothing about
//! the document is needed again, and it lists the resources in reverse order,
//! so a service is stopped before the feature it needs is removed. A resource
//! that carries a desired state of its own — `Ensure`, or a service's
//! `State`/`StartupType` — is set to the absent one; a resource that carries
//! none is left in place and reported.

use std::collections::BTreeMap;

use meridian_import::yaml::{self, Rules};
use meridian_sdk::Value;
use meridian_yaml::Yaml;

/// A resource the inverse cannot remove, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    pub resource: String,
    pub reason: String,
}

/// The inverse node configuration, as the text to write, and the resources it
/// cannot remove. `source` is the text of the compiled node file.
pub(crate) fn destroy_configuration(source: &str) -> Result<(String, Vec<Kept>), String> {
    let documents = yaml::read("node configuration", source, Rules::Yaml11)
        .map_err(|e| format!("reading the compiled node configuration: {e}"))?;
    let document = documents
        .into_iter()
        .next()
        .ok_or_else(|| "the compiled node configuration is empty".to_owned())?;
    let resources = document
        .get("resources")
        .and_then(|node| node.as_seq())
        .ok_or_else(|| "the compiled node configuration has no resources".to_owned())?;

    let mut kept = Vec::new();
    let mut inverted = Vec::new();
    // Reverse order: what was made last is removed first.
    for resource in resources.iter().rev() {
        match inverse_resource(resource) {
            Ok(node) => inverted.push(node),
            Err((resource, reason)) => kept.push(Kept { resource, reason }),
        }
    }

    let section = |key: &str| {
        document
            .get(key)
            .map(node_yaml)
            .unwrap_or_else(|| Yaml::Map(Vec::new()))
    };
    let node = Yaml::Map(vec![
        ("parameters".to_owned(), section("parameters")),
        ("variables".to_owned(), section("variables")),
        ("resources".to_owned(), Yaml::Seq(inverted)),
    ]);
    Ok((meridian_yaml::write(&node), kept))
}

/// The resource that removes what `resource` made, or its name and the reason
/// it cannot.
fn inverse_resource(resource: &meridian_import::yaml::Node) -> Result<Yaml, (String, String)> {
    let map = resource
        .as_map()
        .ok_or_else(|| (String::new(), "a resource is not a mapping".to_owned()))?;
    let field = |key: &str| map.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let name = field("name")
        .and_then(|n| n.as_str())
        .unwrap_or_default()
        .to_owned();
    let r#type = field("type")
        .and_then(|n| n.as_str())
        .unwrap_or_default()
        .to_owned();
    let properties = field("properties")
        .and_then(|n| n.as_map())
        .ok_or_else(|| (name.clone(), "the resource has no properties".to_owned()))?;
    let has = |key: &str| properties.iter().any(|(k, _)| k == key);

    let mut props: BTreeMap<String, Yaml> = properties
        .iter()
        .map(|(k, v)| (k.clone(), node_yaml(v)))
        .collect();
    if has("Ensure") {
        props.insert("Ensure".to_owned(), Yaml::str("Absent"));
    } else if has("_exist") {
        props.insert("_exist".to_owned(), Yaml::Bool(false));
    } else if r#type.rsplit('/').next() == Some("Service") {
        // A service the document started is stopped and left disabled.
        props.insert("StartupType".to_owned(), Yaml::str("Disabled"));
        props.insert("State".to_owned(), Yaml::str("Stopped"));
    } else {
        return Err((
            name,
            format!("{type} has no absent state, so Meridian cannot remove what it made"),
        ));
    }

    let mut fields = vec![
        ("name".to_owned(), Yaml::str(name)),
        ("type".to_owned(), Yaml::str(r#type)),
    ];
    // The target reaches the same node the forward resource did; the
    // conditions and the ordering that placed it have no meaning in an
    // inverse.
    if let Some(target) = field("target") {
        fields.push(("target".to_owned(), node_yaml(target)));
    }
    fields.push((
        "properties".to_owned(),
        Yaml::Map(props.into_iter().collect()),
    ));
    Ok(Yaml::Map(fields))
}

/// A node read from the artifact as the YAML to write back.
fn node_yaml(node: &meridian_import::yaml::Node) -> Yaml {
    value_yaml(&node.value())
}

fn value_yaml(value: &Value) -> Yaml {
    match value {
        Value::Null => Yaml::Null,
        Value::Bool(b) => Yaml::Bool(*b),
        Value::Int(i) => Yaml::Int(*i),
        Value::Uint(u) => Yaml::Uint(*u),
        Value::Float(f) => Yaml::Float(*f),
        Value::String(s) => Yaml::str(s.clone()),
        Value::Secret(_) => Yaml::str(meridian_sdk::SENSITIVE),
        Value::List(items) => Yaml::Seq(items.iter().map(value_yaml).collect()),
        Value::Map(map) => Yaml::Map(
            map.iter()
                .map(|(k, v)| (k.clone(), value_yaml(v)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE: &str = "\
parameters: {}
variables: {}
resources:
  - name: iis
    type: PSDscResources/WindowsFeature
    properties:
      Ensure: Present
      Name: Web-Server
  - name: w3svc
    type: PSDscResources/Service
    properties:
      Name: W3SVC
      StartupType: Automatic
      State: Running
  - name: reindex
    type: Datum/InvokeCommand
    properties:
      Command: /usr/local/bin/reindex
";

    fn invert(text: &str) -> (String, Vec<Kept>) {
        destroy_configuration(text).expect("the configuration inverts")
    }

    #[test]
    fn resources_are_inverted_in_reverse_order() {
        let (yaml, kept) = invert(NODE);
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].resource, "reindex");
        let service = yaml.find("State: Stopped").unwrap();
        let feature = yaml.find("Ensure: Absent").unwrap();
        assert!(service < feature, "order:\n{yaml}");
        assert!(yaml.contains("StartupType: Disabled"), "{yaml}");
        assert!(!yaml.contains("Present"), "{yaml}");
        assert!(!yaml.contains("reindex"), "{yaml}");
    }

    #[test]
    fn an_exist_property_is_the_absent_one() {
        let node = "\
resources:
  - name: key
    type: Microsoft.Windows/Registry
    properties:
      _exist: true
      keyPath: HKCU\\\\Software\\\\Meridian
";
        let (yaml, kept) = invert(node);
        assert!(kept.is_empty(), "{kept:?}");
        assert!(yaml.contains("_exist: false"), "{yaml}");
    }
}
