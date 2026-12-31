//! The teardown document: the inverse of a configuration management document,
//! written in Meridian's own DSL, stored beside the source, adjustable by hand,
//! and run by `meridian destroy`.
//!
//! A configuration management tool keeps no record of what it made, so a
//! `destroy` removes what the document declared by applying its inverse
//! (decision 0061). This module computes that inverse as a document of its
//! own, which `apply` stores as `<stem>.teardown.<ext>` beside the source
//! (decision 0062). `destroy` runs the stored document, so an edit to it
//! persists; an edited file is never overwritten.
//!
//! Only the six configuration management targets have such a document. Every
//! other target destroys from the tool's own state (decision 0048), so this
//! module returns `None` for them.

use meridian_value::{Value, SENSITIVE};
use meridian_yaml::{write, Yaml};

use crate::condition::Data;
use crate::error::Error;
use crate::resolve::{resolve, Resolution};
use crate::types::{Document, Resource, ResourceSet, TargetHost};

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
/// resources it cannot invert. `None` for a document on any other target, and
/// for one whose every resource is left in place (there is no document to
/// write: an empty `resources:` list does not read back).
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

    // A document with nothing to remove stores no teardown: an empty
    // `resources:` list does not read back (a ResourceSet needs one), so the
    // file would be one the destroy it is meant for could not compile. The
    // target's own destroy runs instead and names what it cannot remove.
    if resources.is_empty() {
        return None;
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
        "# The inverse of {name}, written by Meridian on `apply`. Commit it with the source.\n\
         # `meridian destroy` runs this document, last stage first, so what it says is what\n\
         # is removed. Edit it to change that: delete an entry to keep that resource, or add a\n\
         # resource Meridian left out. Keep the hash line above: while this file is unedited,\n\
         # Meridian rewrites it when the source changes; once edited, it is never overwritten,\n\
         # and a destroy refuses it after the source changes unless given --yes.\n",
        name = doc.metadata.name,
    );
    Some((format!("{header}{}", write(&document)), kept))
}

/// [`document`] for what an `apply` given `data` compiles: the inverse of the
/// resources whose compile-time `when` held, so a resource the run never made
/// is never removed (decision 0074). `Ok(None)` also when the document's own
/// `spec.when` is false: the run applies nothing of it.
///
/// Only the conditions are decided against `data`; every other value is
/// carried from the source as it is written, as [`document`] carries it. A
/// document that does not resolve against `data` is the error the run's
/// compile reports too.
pub fn applied(doc: &ResourceSet, data: &Data) -> Result<Option<(String, Vec<Kept>)>, Error> {
    if !is_configuration_management(&doc.spec.target) {
        return Ok(None);
    }
    let resolved = match resolve(&Document::ResourceSet(doc.clone()), data)? {
        Resolution::Kept { document, .. } => document,
        Resolution::Skipped { .. } => return Ok(None),
    };
    let ran: std::collections::BTreeSet<&str> =
        resolved.resources().iter().map(|r| r.id.as_str()).collect();
    let mut pruned = doc.clone();
    pruned
        .spec
        .resources
        .retain(|r| ran.contains(r.id.as_str()));
    Ok(document(&pruned))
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
            // `cron` is found by `name` **and** `user`; `packageRepository` by
            // `name` and its `format`. An identity that drops either removes
            // the wrong thing, or nothing.
            "cron" => (
                "absent",
                // The type refuses to compile without `command`, in the absent
                // state too, and `salt` matches the job it removes by that
                // command, so it is carried beside the identity.
                required(
                    resource,
                    identity(resource, "name", &["user"])?,
                    &["command"],
                )?,
            ),
            "packageRepository" => {
                // `url` is required in every state; an apt repository is also
                // removed by a source line built from `distribution` and
                // `components`. The line is compared whole, and `components`
                // has a default (`main`), so a teardown that left a non-default
                // list out would name a line the node does not have: the tool
                // reports success and the repository stays.
                let mut names = vec!["url"];
                if repository_format(resource) == Some("apt") {
                    names.push("distribution");
                    if resource.params.contains_key("components") {
                        names.push("components");
                    }
                }
                (
                    "absent",
                    required(resource, identity(resource, "name", &["format"])?, &names)?,
                )
            }
            "package" | "user" | "group" => ("absent", identity(resource, "name", &[])?),
            // A directory is removed recursively by `absent`, together with
            // whatever else was put inside it, so Meridian leaves it for the
            // user to remove by hand.
            "file" if resource.state == "directory" => {
                return Err(
                    "a `file` with `state: directory` is removed recursively by `absent`, so it \
                     is left in place"
                        .to_owned(),
                )
            }
            "file" => ("absent", identity(resource, "path", &[])?),
            // A `mount` is removed by `path`, the identity the type uses.
            // `force` is never carried: it is accepted only with `absent`, so
            // a document that had it already removed the mount point when it
            // was applied, and an inverse never removes one (decision 0111).
            "mount" => ("absent", identity(resource, "path", &[])?),
            "service" => {
                let name = identity(resource, "name", &[])?;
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
    let mut fields = vec![
        ("id".to_owned(), Yaml::str(&resource.id)),
        ("type".to_owned(), Yaml::str(r#type)),
    ];
    // A resource guarded by `runtimeWhen` is removed only where the condition
    // held, so the teardown carries the condition with it.
    if !resource.runtime_when.is_empty() {
        fields.push(("runtimeWhen".to_owned(), Yaml::str(&resource.runtime_when)));
    }
    fields.push(("state".to_owned(), Yaml::str(state)));
    fields.push(("params".to_owned(), params));
    Ok(Yaml::Map(fields))
}

/// The params the tool needs to find what it made: the identity `key`, and any
/// `extra` a target also matches on. Each must be a literal: an identity built
/// from `${...}` is not carried into the teardown document, where the value it
/// read may no longer be in scope.
fn identity(resource: &Resource, key: &str, extra: &[&str]) -> Result<Yaml, String> {
    let value = resource.params.get(key).ok_or_else(|| {
        format!(
            "the {} has no `{key}`, so Meridian cannot identify what to remove",
            resource.r#type
        )
    })?;
    let mut pairs = vec![(key.to_owned(), literal(key, value)?)];
    for name in extra {
        if let Some(value) = resource.params.get(*name) {
            pairs.push(((*name).to_owned(), literal(name, value)?));
        }
    }
    Ok(Yaml::Map(pairs))
}

/// Adds the params the type refuses to compile without, beside the identity.
/// They do not change which resource is found: a `cron` is still matched by
/// `name` and `user`, a repository by `name` and `format`. Each must be a
/// literal, as an identity must, and a resource that has none is kept with a
/// reason rather than written into a teardown that cannot compile.
fn required(resource: &Resource, params: Yaml, names: &[&str]) -> Result<Yaml, String> {
    let Yaml::Map(mut pairs) = params else {
        unreachable!("identity is a map")
    };
    for name in names {
        let value = resource.params.get(*name).ok_or_else(|| {
            format!(
                "the {} has no `{name}`, which its teardown needs to compile, so it is left in \
                 place",
                resource.r#type
            )
        })?;
        pairs.push(((*name).to_owned(), literal(name, value)?));
    }
    Ok(Yaml::Map(pairs))
}

/// A repository's `format`, as the document spells it.
fn repository_format(resource: &Resource) -> Option<&str> {
    match resource.params.get("format") {
        Some(Value::String(format)) => Some(format.as_str()),
        _ => None,
    }
}

/// A param value as YAML, refused when it is not a literal.
fn literal(name: &str, value: &Value) -> Result<Yaml, String> {
    if !is_literal(value) {
        return Err(format!(
            "the {name} is not a literal, so Meridian will not guess it into the teardown \
             document"
        ));
    }
    Ok(value_node(value))
}

/// Whether a value, or anything inside a list or a map, is a literal: a
/// `${...}` reference is not, because the value it read may no longer be in
/// scope in the teardown document.
fn is_literal(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.contains("${"),
        Value::List(items) => items.iter().all(is_literal),
        Value::Map(map) => map.values().all(is_literal),
        _ => true,
    }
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
            vec![
                resource("pkg", "package", &[("name", "${var.pkg}")]),
                resource("svc", "service", &[("name", "nginx")]),
            ],
        );
        let (text, kept) = document(&doc).unwrap();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].reason.contains("not a literal"), "{kept:?}");
        assert!(!text.contains("pkg"), "{text}");
    }

    #[test]
    fn a_cron_carries_its_user_and_a_repository_its_format() {
        let doc = set(
            "salt",
            vec![
                resource(
                    "job",
                    "cron",
                    &[
                        ("name", "nightly"),
                        ("user", "deploy"),
                        ("command", "/usr/local/bin/backup"),
                    ],
                ),
                resource(
                    "repo",
                    "packageRepository",
                    &[
                        ("name", "nginx"),
                        ("format", "yum"),
                        ("url", "https://packages.example.com/rpm"),
                    ],
                ),
            ],
        );
        let (text, kept) = document(&doc).unwrap();
        assert!(kept.is_empty(), "{kept:?}");
        // `cron.absent` is found by name and user; a repository by its format.
        assert!(text.contains("user: deploy"), "{text}");
        assert!(text.contains("format: yum"), "{text}");
        // The type refuses to compile without these, in the absent state too,
        // and `salt` matches the job it removes by its command.
        assert!(text.contains("command: /usr/local/bin/backup"), "{text}");
        assert!(
            text.contains("url: https://packages.example.com/rpm"),
            "{text}"
        );
        // A yum repository takes no `distribution`.
        assert!(!text.contains("distribution"), "{text}");
    }

    #[test]
    fn an_apt_repository_carries_the_distribution_its_line_is_built_from() {
        let doc = set(
            "ansible",
            vec![resource(
                "repo",
                "packageRepository",
                &[
                    ("name", "nginx"),
                    ("format", "apt"),
                    ("url", "https://packages.example.com/debian"),
                    ("distribution", "bookworm"),
                ],
            )],
        );
        let (text, kept) = document(&doc).unwrap();
        assert!(kept.is_empty(), "{kept:?}");
        assert!(text.contains("distribution: bookworm"), "{text}");
    }

    #[test]
    fn an_apt_repository_carries_a_non_default_components_list() {
        // Salt names an apt repository by its whole source line, and
        // `components` defaults to `main`: a teardown that left a non-default
        // list out would name `deb <url> <distribution> main`, a line the node
        // does not have, so `pkgrepo.absent` would report success and remove
        // nothing.
        let mut repo = resource(
            "repo",
            "packageRepository",
            &[
                ("name", "nginx"),
                ("format", "apt"),
                ("url", "https://packages.example.com/debian"),
                ("distribution", "bookworm"),
            ],
        );
        repo.params.insert(
            "components".to_owned(),
            Value::List(vec![
                Value::String("main".to_owned()),
                Value::String("contrib".to_owned()),
            ]),
        );
        let (text, kept) = document(&set("salt", vec![repo])).unwrap();
        assert!(kept.is_empty(), "{kept:?}");
        assert!(text.contains("components:"), "{text}");
        assert!(text.contains("- main"), "{text}");
        assert!(text.contains("- contrib"), "{text}");
    }

    #[test]
    fn a_non_literal_components_list_is_kept() {
        // The teardown document is compiled on its own, where a `${...}` the
        // source read is no longer in scope.
        let mut repo = resource(
            "repo",
            "packageRepository",
            &[
                ("name", "nginx"),
                ("format", "apt"),
                ("url", "https://packages.example.com/debian"),
                ("distribution", "bookworm"),
            ],
        );
        repo.params.insert(
            "components".to_owned(),
            Value::List(vec![Value::String("${var.component}".to_owned())]),
        );
        let doc = set(
            "salt",
            vec![repo, resource("pkg", "package", &[("name", "nginx")])],
        );
        let (text, kept) = document(&doc).unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].reason.contains("components"), "{kept:?}");
        assert!(kept[0].reason.contains("not a literal"), "{kept:?}");
        assert!(!text.contains("var.component"), "{text}");
    }

    #[test]
    fn a_resource_missing_a_param_its_teardown_needs_is_kept() {
        let doc = set(
            "ansible",
            vec![
                resource("job", "cron", &[("name", "nightly")]),
                resource("pkg", "package", &[("name", "nginx")]),
            ],
        );
        let (text, kept) = document(&doc).unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].reason.contains("command"), "{kept:?}");
        assert!(!text.contains("nightly"), "{text}");
        assert!(text.contains("pkg"), "{text}");
    }

    #[test]
    fn a_document_with_nothing_to_remove_stores_no_teardown() {
        // Every resource is an `exec`, which has no inverse. A teardown with
        // an empty `resources:` list would not read back, so none is written
        // and the target's own destroy names what it cannot remove.
        let doc = set(
            "ansible",
            vec![resource(
                "migrate",
                "exec",
                &[("command", "/usr/bin/migrate")],
            )],
        );
        assert!(document(&doc).is_none());
    }

    #[test]
    fn a_directory_is_left_in_place() {
        let mut confs = resource("confs", "file", &[("path", "/etc/nginx/conf.d")]);
        confs.state = "directory".to_owned();
        let doc = set(
            "ansible",
            vec![confs, resource("pkg", "package", &[("name", "nginx")])],
        );
        let (text, kept) = document(&doc).unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].reason.contains("recursively"), "{kept:?}");
        assert!(!text.contains("confs"), "{text}");
    }

    #[test]
    fn a_runtime_when_is_carried_into_the_inverse() {
        let mut job = resource("pkg", "package", &[("name", "httpd")]);
        job.runtime_when = "ansible_os_family == 'RedHat'".to_owned();
        let (text, kept) = document(&set("ansible", vec![job])).unwrap();
        assert!(kept.is_empty(), "{kept:?}");
        // The removal runs only where the condition held.
        assert!(
            text.contains("runtimeWhen: ansible_os_family == 'RedHat'"),
            "{text}"
        );
    }

    #[test]
    fn a_mount_is_removed_by_its_path() {
        let doc = set(
            "chef",
            vec![resource("data", "mount", &[("path", "/mnt/data")])],
        );
        let (text, kept) = document(&doc).unwrap();
        assert!(kept.is_empty(), "{kept:?}");
        assert!(text.contains("type: mount"), "{text}");
        assert!(text.contains("path: /mnt/data"), "{text}");
        assert!(text.contains("state: absent"), "{text}");
    }

    #[test]
    fn a_resource_whose_when_was_false_is_not_in_the_applied_teardown() {
        let mut guarded = resource("debug_pkg", "package", &[("name", "strace")]);
        guarded.when = "data.debug == true".to_owned();
        let plain = resource("web_pkg", "package", &[("name", "httpd")]);
        let doc = set("ansible", vec![plain, guarded]);
        let off = Data::from([("debug".to_owned(), Value::Bool(false))]);
        let (text, kept) = applied(&doc, &off).unwrap().unwrap();
        assert!(kept.is_empty(), "{kept:?}");
        assert!(text.contains("id: web_pkg"), "{text}");
        assert!(!text.contains("debug_pkg"), "the run never made it: {text}");
        // The data the apply was given decides it, not the source alone.
        let on = Data::from([("debug".to_owned(), Value::Bool(true))]);
        let (text, _) = applied(&doc, &on).unwrap().unwrap();
        assert!(text.contains("id: debug_pkg"), "{text}");
        assert!(text.contains("id: web_pkg"), "{text}");
        // The compile-time condition is decided, never carried.
        assert!(!text.contains("data.debug"), "{text}");
    }

    #[test]
    fn a_document_whose_when_was_false_has_no_applied_teardown() {
        let mut doc = set(
            "ansible",
            vec![resource("pkg", "package", &[("name", "httpd")])],
        );
        doc.spec.when = "data.enabled == true".to_owned();
        let off = Data::from([("enabled".to_owned(), Value::Bool(false))]);
        assert!(applied(&doc, &off).unwrap().is_none());
    }

    #[test]
    fn a_when_that_cannot_be_decided_is_the_error_the_compile_reports() {
        let mut guarded = resource("pkg", "package", &[("name", "httpd")]);
        guarded.when = "data.debug == true".to_owned();
        assert!(applied(&set("ansible", vec![guarded]), &Data::new()).is_err());
    }
}
