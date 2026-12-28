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
    if r#type.rsplit('/').next() == Some("Service") {
        // A service the document removed — `Ensure: Absent` — is not made
        // again: there is nothing to undo, and with a `Path` in its
        // properties the inverse would create the service anew. Leave it.
        if matches!(props.get("Ensure"), Some(Yaml::Str(s)) if s.eq_ignore_ascii_case("Absent")) {
            return Err((
                name,
                "the document already removes this service, so the inverse has nothing to undo"
                    .to_owned(),
            ));
        }
        // A service the document started is stopped and left disabled. Its
        // registration is kept: `Ensure: Absent` deletes it, which for a
        // built-in service such as W3SVC or Spooler breaks the host, so
        // `Ensure` is dropped rather than set.
        props.remove("Ensure");
        props.insert("StartupType".to_owned(), Yaml::str("Disabled"));
        props.insert("State".to_owned(), Yaml::str("Stopped"));
    } else if has("Ensure") {
        props.insert("Ensure".to_owned(), Yaml::str("Absent"));
        if r#type.rsplit('/').next() == Some("Registry") {
            short_registry_root(&mut props);
        }
    } else if has("_exist") {
        props.insert("_exist".to_owned(), Yaml::Bool(false));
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
    // The target reaches the same node the forward resource did. The
    // ordering that placed it has no meaning in an inverse, but a
    // `preCondition` guards the resource, so it is carried too: the removal
    // runs only where the resource was applied, not on a branch the
    // condition excluded.
    if let Some(target) = field("target") {
        fields.push(("target".to_owned(), node_yaml(target)));
    }
    if let Some(condition) = field("preCondition") {
        fields.push(("preCondition".to_owned(), node_yaml(condition)));
    }
    fields.push((
        "properties".to_owned(),
        Yaml::Map(props.into_iter().collect()),
    ));
    Ok(Yaml::Map(fields))
}

/// The registry hives by the drive names the DSC v2 `Registry` resource
/// knows them by.
const REGISTRY_DRIVES: &[(&str, &str)] = &[
    ("HKEY_CURRENT_CONFIG", "HKCC"),
    ("HKEY_CLASSES_ROOT", "HKCR"),
    ("HKEY_CURRENT_USER", "HKCU"),
    ("HKEY_LOCAL_MACHINE", "HKLM"),
    ("HKEY_USERS", "HKUS"),
];

/// Writes a DSC v2 `Registry` resource's `Key` with the hive as a drive,
/// `HKLM:\SOFTWARE\...` for `HKEY_LOCAL_MACHINE\SOFTWARE\...`.
///
/// The resource finds the key by either form, but removes a value or a key
/// with `Remove-ItemProperty -Path $Key` and `Remove-Item -Path $Key`, which
/// read a bare `HKEY_LOCAL_MACHINE\...` as a file path under the working
/// directory and fail with "Cannot find path". The drive form is the same key
/// to every part of the resource, and the resource mounts the drive itself.
fn short_registry_root(props: &mut BTreeMap<String, Yaml>) {
    let Some(Yaml::Str(key)) = props.get("Key") else {
        return;
    };
    let (root, rest) = key.split_once('\\').unwrap_or((key.as_str(), ""));
    let Some((_, drive)) = REGISTRY_DRIVES
        .iter()
        .find(|(hive, _)| hive.eq_ignore_ascii_case(root))
    else {
        return;
    };
    let short = format!("{drive}:\\{rest}");
    props.insert("Key".to_owned(), Yaml::str(short));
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

    #[test]
    fn a_service_with_ensure_present_is_stopped_not_deleted() {
        let node = "\
resources:
  - name: w3svc
    type: PSDscResources/Service
    properties:
      Name: W3SVC
      Ensure: Present
      StartupType: Automatic
      State: Running
";
        let (yaml, kept) = invert(node);
        assert!(kept.is_empty(), "{kept:?}");
        // The service is stopped and left disabled; `Ensure: Absent` would
        // delete the registration, breaking the host.
        assert!(yaml.contains("State: Stopped"), "{yaml}");
        assert!(yaml.contains("StartupType: Disabled"), "{yaml}");
        assert!(!yaml.contains("Ensure"), "Ensure is left out: {yaml}");
        assert!(!yaml.contains("Absent"), "{yaml}");
    }

    #[test]
    fn a_service_the_document_removed_is_not_made_again() {
        let node = "\
resources:
  - name: spooler
    type: PSDscResources/Service
    properties:
      Name: Spooler
      Ensure: Absent
      Path: C:\\\\Windows\\\\System32\\\\spoolsv.exe
";
        let (yaml, kept) = invert(node);
        // The document already removes this service, so there is nothing to
        // undo; a `State: Stopped` inverse with the `Path` would create it
        // again. It is left in place.
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].resource, "spooler");
        assert!(kept[0].reason.contains("removes"), "{kept:?}");
        assert!(!yaml.contains("spooler"), "{yaml}");
        assert!(!yaml.contains("State: Stopped"), "{yaml}");
    }

    #[test]
    fn a_v2_registry_key_is_written_with_its_hive_as_a_drive() {
        let node = "\
resources:
  - name: marker
    type: PSDscResources/Registry
    properties:
      Ensure: Present
      Key: HKEY_LOCAL_MACHINE\\SOFTWARE\\MeridianE2E
      ValueData:
        - l6c1df504-1
      ValueName: run
      ValueType: String
  - name: user
    type: PSDscResources/Registry
    properties:
      Ensure: Present
      Key: hkey_current_user
      ValueName: ''
  - name: drive
    type: PSDscResources/Registry
    properties:
      Ensure: Present
      Key: HKCU:\\Software\\Meridian
      ValueName: run
";
        let (yaml, kept) = invert(node);
        assert!(kept.is_empty(), "{kept:?}");
        // `Remove-ItemProperty -Path $Key` reads a bare hive name as a file
        // path; the drive form is the key itself.
        assert!(yaml.contains("Key: HKLM:\\SOFTWARE\\MeridianE2E"), "{yaml}");
        assert!(yaml.contains("Key: HKCU:\\\n"), "{yaml}");
        assert!(yaml.contains("Key: HKCU:\\Software\\Meridian"), "{yaml}");
        assert!(!yaml.contains("HKEY_"), "{yaml}");
        assert!(yaml.contains("ValueName: run"), "{yaml}");
    }

    #[test]
    fn a_pre_condition_is_carried_into_the_inverse() {
        let node = "\
resources:
  - name: web
    type: PSDscResources/WindowsFeature
    preCondition: $env:COMPUTERNAME -eq 'WEB01'
    properties:
      Ensure: Present
      Name: Web-Server
";
        let (yaml, kept) = invert(node);
        assert!(kept.is_empty(), "{kept:?}");
        assert!(yaml.contains("Ensure: Absent"), "{yaml}");
        // The removal runs only where the resource was applied; a branch the
        // condition excluded is not touched.
        assert!(
            yaml.contains("preCondition: $env:COMPUTERNAME -eq 'WEB01'"),
            "{yaml}"
        );
    }
}
