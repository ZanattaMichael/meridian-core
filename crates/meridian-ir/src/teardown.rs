//! The teardown document: the inverse of a configuration management document,
//! written in Meridian's own DSL, stored beside the source, adjustable by hand,
//! and run by `meridian destroy`.
//!
//! A configuration management tool keeps no record of what it made, so a
//! `destroy` removes what the document declared by compiling the document's
//! inverse and applying it (decision 0061). This module computes that inverse
//! *once*, when the source is first read, as a document of its own:
//! `<stem>.teardown.<ext>` beside the source. `destroy` runs the stored
//! document, so an edit to it persists; a file the user wrote is never
//! overwritten.
//!
//! Only the six configuration management targets have such a document. Every
//! other target destroys from the tool's own state (decision 0048), so this
//! module returns `None` for them.

use meridian_value::{Value, SENSITIVE};
use meridian_yaml::{write, Yaml};

use crate::types::{Resource, ResourceSet, TargetHost};

/// The configuration management targets whose tools keep no record of what
/// they made, and so destroy by compiling the document's inverse.
pub const TARGETS: &[&str] = &["ansible", "chef", "puppet", "openvox", "salt", "dsc"];

/// The label a teardown document carries, naming the document it inverts.
pub const LABEL: &str = "meridian.io/teardown";

/// Whether a target destroys by compiling the document's inverse.
pub fn is_configuration_management(target: &str) -> bool {
    TARGETS.contains(&target)
}

/// A resource the inverse cannot express, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// The resource id.
    pub resource: String,
    /// Why it is left in place.
    pub reason: String,
}

/// The inverse of a configuration management document, as DSL text and the
/// resources it cannot invert. `None` for a document on any other target.
///
/// The text is a whole Meridian document: `destroy` compiles and applies it,
/// last stage first, in place of the derived inverse, so a hand-edit is what
/// runs.
pub fn document(doc: &ResourceSet) -> Option<(String, Vec<Kept>)> {
    if !is_configuration_management(&doc.spec.target) {
        return None;
    }
    let mut kept = Vec::new();
    let mut resources = Vec::new();
    // Reverse order: what was made last is removed first.
    for resource in doc.spec.resources.iter().rev() {
        match inverse(resource) {
            Ok(node) => resources.push(node),
            Err(reason) => kept.push(Kept {
                resource: resource.id.clone(),
                reason,
            }),
        }
    }

    let mut metadata = vec![(
        "name".to_owned(),
        Yaml::str(format!("{}_teardown", doc.metadata.name)),
    )];
    // The label names the document this one inverts, so a reader (and
    // `destroy`) can tell a teardown document from any other.
    metadata.push((
        "labels".to_owned(),
        Yaml::Map(vec![(LABEL.to_owned(), Yaml::str(&doc.metadata.name))]),
    ));

    let mut spec = vec![("target".to_owned(), Yaml::str(&doc.spec.target))];
    if let Some(host) = &doc.spec.target_host {
        spec.push(("targetHost".to_owned(), target_host(host)));
    }
    spec.push(("resources".to_owned(), Yaml::Seq(resources)));

    let document = Yaml::Map(vec![
        ("apiVersion".to_owned(), Yaml::str(&doc.api_version)),
        ("kind".to_owned(), Yaml::str("ResourceSet")),
        ("metadata".to_owned(), Yaml::Map(metadata)),
        ("spec".to_owned(), Yaml::Map(spec)),
    ]);
    let header = format!(
        "# The inverse of {name}, written by Meridian when the document was first read.\n\
         # `meridian destroy` runs this document, last stage first, so what it says is what\n\
         # is removed. Edit it to change that: set a resource's `state` back to `present` to\n\
         # keep it, or add a resource Meridian left out. Meridian does not overwrite a file\n\
         # that is already here.\n",
        name = doc.metadata.name,
    );
    Some((format!("{header}{}", write(&document)), kept))
}

/// One resource's inverse: its id, its type, the absent state, and the
/// identity the tool needs to find what it made.
fn inverse(resource: &Resource) -> Result<Yaml, String> {
    let r#type = resource.r#type.as_str();
    // A native type (`tool.module`) has an absent state only the tool's own
    // schema names; Meridian does not guess it.
    if r#type.contains('.') {
        return Err(format!(
            "{type} is a native type; Meridian cannot name its absent state, so it is left in place"
        ));
    }
    let (state, params) =
        match r#type {
            "package" | "packageRepository" | "user" | "group" | "cron" => {
                ("absent", identity(resource, "name")?)
            }
            "file" => ("absent", identity(resource, "path")?),
            "service" => {
                let name = identity(resource, "name")?;
                let Yaml::Map(mut pairs) = name else {
                    unreachable!("identity is a map")
                };
                pairs.push(("enabled".to_owned(), Yaml::Bool(false)));
                ("stopped", Yaml::Map(pairs))
            }
            "exec" => return Err(
                "an `exec` runs a command, and a command has no inverse, so it is left in place"
                    .to_owned(),
            ),
            other => {
                return Err(format!(
                    "{other} has no absent state Meridian can name, so it is left in place"
                ))
            }
        };
    Ok(Yaml::Map(vec![
        ("id".to_owned(), Yaml::str(&resource.id)),
        ("type".to_owned(), Yaml::str(r#type)),
        ("state".to_owned(), Yaml::str(state)),
        ("params".to_owned(), params),
    ]))
}

/// The one param the tool needs to find what it made, as a one-entry map.
/// It must be a literal: an identity built from `${...}` is not carried into
/// the teardown document, where the value it read may no longer be in scope.
fn identity(resource: &Resource, key: &str) -> Result<Yaml, String> {
    let value = resource.params.get(key).ok_or_else(|| {
        format!(
            "the {} has no `{key}`, so Meridian cannot identify what to remove",
            resource.r#type
        )
    })?;
    if let Value::String(text) = value {
        if text.contains("${") {
            return Err(format!(
                "the {key} is not a literal, so Meridian will not guess it into the teardown \
                 document"
            ));
        }
    }
    Ok(Yaml::Map(vec![(key.to_owned(), value_node(value))]))
}

/// A host the document is applied to, carried into the teardown document
/// unchanged so `destroy` reaches the same host.
fn target_host(host: &TargetHost) -> Yaml {
    let mut pairs = vec![("from".to_owned(), Yaml::str(&host.from))];
    for (key, value) in [
        ("ref", &host.r#ref),
        ("output", &host.output),
        ("host", &host.host),
        ("credential", &host.credential),
    ] {
        if !value.is_empty() {
            pairs.push((key.to_owned(), Yaml::str(value.clone())));
        }
    }
    Yaml::Map(pairs)
}

/// A parsed param value as YAML. A secret is written as its mask, never its
/// bytes (a teardown document holds no secret).
fn value_node(value: &Value) -> Yaml {
    match value {
        Value::Null => Yaml::Null,
        Value::Bool(b) => Yaml::Bool(*b),
        Value::Int(i) => Yaml::Int(*i),
        Value::Uint(u) => Yaml::Uint(*u),
        Value::Float(f) => Yaml::Float(*f),
        Value::String(s) => Yaml::str(s.clone()),
        Value::Secret(_) => Yaml::str(SENSITIVE),
        Value::List(items) => Yaml::Seq(items.iter().map(value_node).collect()),
        Value::Map(map) => Yaml::Map(
            map.iter()
                .map(|(key, value)| (key.clone(), value_node(value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Metadata, ResourceSetSpec};

    fn set(target: &str, resources: Vec<Resource>) -> ResourceSet {
        ResourceSet {
            api_version: "meridian/v1".to_owned(),
            metadata: Metadata {
                name: "web".to_owned(),
                labels: Default::default(),
            },
            spec: ResourceSetSpec {
                target: target.to_owned(),
                target_host: Some(TargetHost {
                    from: "inline".to_owned(),
                    host: "web01.example.com".to_owned(),
                    ..Default::default()
                }),
                resources,
                ..Default::default()
            },
            pos: Default::default(),
        }
    }

    fn resource(id: &str, r#type: &str, params: &[(&str, &str)]) -> Resource {
        Resource {
            id: id.to_owned(),
            r#type: r#type.to_owned(),
            params: params
                .iter()
                .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_non_configuration_management_target_has_no_teardown_document() {
        assert!(document(&set("terraform", vec![])).is_none());
    }

    #[test]
    fn shared_types_become_their_absent_state_in_reverse_order() {
        let doc = set(
            "puppet",
            vec![
                resource("pkg", "package", &[("name", "nginx")]),
                resource("conf", "file", &[("path", "/etc/nginx/nginx.conf")]),
            ],
        );
        let (text, kept) = document(&doc).expect("a teardown document");
        assert!(kept.is_empty(), "{kept:?}");
        // The file sorts after the package in the source, so it is removed
        // first.
        let file = text.find("conf").unwrap();
        let package = text.find("pkg").unwrap();
        assert!(file < package, "order:\n{text}");
        assert!(text.contains("state: absent"), "{text}");
        assert!(text.contains("kind: ResourceSet"), "{text}");
        assert!(text.contains("meridian.io/teardown: web"), "{text}");
    }

    #[test]
    fn a_service_is_stopped_and_disabled() {
        let doc = set(
            "ansible",
            vec![resource("svc", "service", &[("name", "nginx")])],
        );
        let (text, kept) = document(&doc).unwrap();
        assert!(kept.is_empty());
        assert!(text.contains("state: stopped"), "{text}");
        assert!(text.contains("enabled: false"), "{text}");
    }

    #[test]
    fn an_exec_and_a_native_type_are_kept() {
        let doc = set(
            "ansible",
            vec![
                resource("migrate", "exec", &[("command", "/usr/bin/migrate")]),
                resource("line", "ansible.builtin.lineinfile", &[("path", "/etc/x")]),
                resource("pkg", "package", &[("name", "nginx")]),
            ],
        );
        let (text, kept) = document(&doc).unwrap();
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(kept.iter().any(|k| k.resource == "migrate"));
        assert!(kept.iter().any(|k| k.resource == "line"));
        assert!(!text.contains("migrate"), "{text}");
        assert!(text.contains("pkg"), "{text}");
    }

    #[test]
    fn a_non_literal_identity_is_kept_rather_than_guessed() {
        let doc = set(
            "salt",
            vec![resource("pkg", "package", &[("name", "${var.pkg}")])],
        );
        let (text, kept) = document(&doc).unwrap();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].reason.contains("not a literal"), "{kept:?}");
        assert!(!text.contains("pkg"), "{text}");
    }
}
