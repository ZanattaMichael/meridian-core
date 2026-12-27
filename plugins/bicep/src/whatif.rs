//! What the Bicep and ARM targets share in reading Resource Manager: which
//! property changes in a `what-if` are Azure's own noise, and in what order a
//! deployment's resources are deleted.

use meridian_sdk::Value;

/// Properties Azure fills in on a child resource when a template leaves them
/// out, by resource type (lower case). A `what-if` reports each as a
/// `Delete` of the property, though deploying the template again leaves it
/// as it is. These are the child types the common types compile to; the list
/// is kept to what Meridian's own mapping never writes.
const AZURE_DEFAULTS: &[(&str, &[&str])] = &[
    (
        "microsoft.network/virtualnetworks/subnets",
        &[
            "properties.defaultOutboundAccess",
            "properties.delegations",
            "properties.privateEndpointNetworkPolicies",
            "properties.privateLinkServiceNetworkPolicies",
            "properties.serviceEndpoints",
        ],
    ),
    (
        "microsoft.storage/storageaccounts/blobservices",
        &[
            "properties.automaticSnapshotPolicyEnabled",
            "properties.changeFeed",
            "properties.containerDeleteRetentionPolicy",
            "properties.cors",
            "properties.defaultServiceVersion",
            "properties.deleteRetentionPolicy",
            "properties.lastAccessTimeTrackingPolicy",
            "properties.restorePolicy",
            "sku",
        ],
    ),
    (
        "microsoft.storage/storageaccounts/blobservices/containers",
        &[
            "properties.defaultEncryptionScope",
            "properties.denyEncryptionScopeOverride",
            "properties.enableNfsV3AllSquash",
            "properties.enableNfsV3RootSquash",
            "properties.immutableStorageWithVersioning",
            "properties.publicAccess",
        ],
    ),
];

/// Defaults that are lists: Azure's own default is empty, so a `Delete` of
/// one is noise only while it holds nothing. One that holds something was
/// set outside the template, and deploying again removes it.
const EMPTY_DEFAULTS: &[&str] = &[
    "properties.cors",
    "properties.delegations",
    "properties.serviceEndpoints",
];

/// Whether a value holds nothing: absent, null, an empty list, or a map of
/// such values (`{"corsRules":[]}`).
fn is_empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::List(items)) => items.is_empty(),
        Some(Value::Map(map)) => map.values().all(|v| is_empty(Some(v))),
        Some(_) => false,
    }
}

/// The type of the resource an id names, such as
/// `Microsoft.Network/virtualNetworks/subnets`; empty when it names none.
pub fn resource_type(resource_id: &str) -> String {
    let lower = resource_id.to_lowercase();
    let Some(at) = lower.rfind("/providers/") else {
        return String::new();
    };
    let parts: Vec<&str> = resource_id[at + "/providers/".len()..].split('/').collect();
    if parts.len() < 3 {
        return String::new();
    }
    let mut r#type = parts[0].to_owned();
    for t in parts[1..].iter().step_by(2) {
        r#type.push('/');
        r#type.push_str(t);
    }
    r#type
}

/// The property paths of one `Modify` change that would really change the
/// resource, with Azure's noise left out: a read-only property
/// (`NoEffect`), and a default Azure fills in that the template leaves out.
/// None left means deploying again changes nothing. A change that lists no
/// properties at all is a change all the same: `None`.
pub fn real_changes(change: &Value) -> Option<Vec<String>> {
    let change = change.as_map()?;
    let deltas = change.get("delta").and_then(Value::as_list).unwrap_or(&[]);
    if deltas.is_empty() {
        return None;
    }
    let r#type = change
        .get("resourceId")
        .and_then(Value::as_str)
        .map(resource_type)
        .unwrap_or_default()
        .to_lowercase();
    let defaults = AZURE_DEFAULTS
        .iter()
        .find(|(t, _)| *t == r#type)
        .map_or(&[][..], |(_, paths)| *paths);
    let mut paths = Vec::new();
    for delta in deltas {
        real_paths(delta, "", defaults, &mut paths);
    }
    Some(paths)
}

fn real_paths(delta: &Value, prefix: &str, defaults: &[&str], into: &mut Vec<String>) {
    let Some(delta) = delta.as_map() else {
        return;
    };
    let own = delta.get("path").and_then(Value::as_str).unwrap_or("");
    let path = match (prefix, own) {
        ("", own) => own.to_owned(),
        (prefix, "") => prefix.to_owned(),
        (prefix, own) => format!("{prefix}.{own}"),
    };
    let under = |d: &str| {
        path.eq_ignore_ascii_case(d)
            || (path.len() > d.len()
                && path.as_bytes()[d.len()] == b'.'
                && path
                    .get(..d.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(d)))
    };
    let filled_in = defaults.iter().any(|d| under(d))
        && (!EMPTY_DEFAULTS.iter().any(|d| under(d)) || is_empty(delta.get("before")));
    let kind = delta
        .get("propertyChangeType")
        .and_then(Value::as_str)
        .unwrap_or("");
    let children = delta
        .get("children")
        .and_then(Value::as_list)
        .unwrap_or(&[]);
    match kind {
        "NoEffect" => {}
        "Delete" if filled_in => {}
        // A nested change counts by what changes inside it.
        "Modify" if !children.is_empty() => {
            for child in children {
                real_paths(child, &path, defaults, into);
            }
        }
        _ => into.push(path),
    }
}

/// One line for a change: the resource type, and the first few properties
/// that change.
pub fn summary(azure_type: &str, changed: &[String]) -> String {
    let mut summary = azure_type.to_owned();
    if !changed.is_empty() {
        summary.push_str(", changes ");
        summary.push_str(&changed[..changed.len().min(5)].join(", "));
        if changed.len() > 5 {
            summary.push_str(&format!(" and {} more", changed.len() - 5));
        }
    }
    summary
}

/// The resources a deployment's record says it made
/// (`properties.outputResources`), in the order to delete them: last made
/// first, and children before their parents. A child whose parent is also
/// deleted is left out, since it goes with its parent; some children, such
/// as a storage account's `blobServices/default`, cannot be deleted on
/// their own at all.
pub fn removal_order(record: &Value) -> Vec<String> {
    let mut ids: Vec<String> = record
        .as_map()
        .and_then(|m| m.get("properties"))
        .and_then(Value::as_map)
        .and_then(|p| p.get("outputResources"))
        .and_then(Value::as_list)
        .unwrap_or(&[])
        .iter()
        .filter_map(|r| Some(r.as_map()?.get("id")?.as_str()?.to_owned()))
        .collect();
    let all: Vec<String> = ids
        .iter()
        .map(|id| id.trim_end_matches('/').to_lowercase())
        .collect();
    ids.retain(|id| {
        let id = id.trim_end_matches('/').to_lowercase();
        !all.iter().any(|parent| is_child_of(&id, parent))
    });
    ids.reverse();
    ids.sort_by_key(|id| std::cmp::Reverse(id.trim_end_matches('/').matches('/').count()));
    ids
}

/// Whether `id` is a child resource of the provider resource `parent`, and
/// so is deleted with it. A resource group is no parent here: deleting one
/// would take what the deployment did not make. An extension resource (one
/// under a further `/providers/`) is left to be deleted on its own.
fn is_child_of(id: &str, parent: &str) -> bool {
    parent.contains("/providers/")
        && id.len() > parent.len() + 1
        && id.starts_with(parent)
        && id.as_bytes()[parent.len()] == b'/'
        && !id[parent.len()..].contains("/providers/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_sdk::decode_value;

    const GROUP: &str = "/subscriptions/s/resourceGroups/g/providers";

    fn value(json: &str) -> Value {
        decode_value(json.as_bytes()).unwrap()
    }

    #[test]
    fn a_child_is_deleted_with_its_parent() {
        let record = value(&format!(
            r#"{{"properties":{{"outputResources":[
              {{"id":"/subscriptions/s/resourceGroups/g"}},
              {{"id":"{GROUP}/Microsoft.Network/virtualNetworks/net"}},
              {{"id":"{GROUP}/Microsoft.Network/virtualNetworks/net/subnets/a"}},
              {{"id":"{GROUP}/Microsoft.Network/networkSecurityGroups/fw"}},
              {{"id":"{GROUP}/Microsoft.Storage/storageAccounts/st"}},
              {{"id":"{GROUP}/Microsoft.Storage/storageAccounts/st/blobServices/default"}},
              {{"id":"{GROUP}/Microsoft.Storage/storageAccounts/st/blobServices/default/containers/objects"}},
              {{"id":"{GROUP}/Microsoft.Storage/storageAccounts/st/providers/Microsoft.Authorization/locks/keep"}},
              {{"id":"{GROUP}/Microsoft.Network/dnsZones/z.example/A/www"}}]}}}}"#
        ));
        assert_eq!(
            removal_order(&record),
            [
                format!("{GROUP}/Microsoft.Storage/storageAccounts/st/providers/Microsoft.Authorization/locks/keep"),
                format!("{GROUP}/Microsoft.Network/dnsZones/z.example/A/www"),
                format!("{GROUP}/Microsoft.Storage/storageAccounts/st"),
                format!("{GROUP}/Microsoft.Network/networkSecurityGroups/fw"),
                format!("{GROUP}/Microsoft.Network/virtualNetworks/net"),
                "/subscriptions/s/resourceGroups/g".to_owned(),
            ]
        );
    }

    #[test]
    fn a_resource_id_names_its_type() {
        assert_eq!(
            resource_type(&format!(
                "{GROUP}/Microsoft.Storage/storageAccounts/st/blobServices/default/containers/c"
            )),
            "Microsoft.Storage/storageAccounts/blobServices/containers"
        );
        assert_eq!(resource_type("/subscriptions/s/resourceGroups/g"), "");
    }

    #[test]
    fn azure_defaults_and_read_only_properties_are_not_changes() {
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Network/virtualNetworks/net/subnets/a",
                "delta":[
                  {{"path":"properties.privateEndpointNetworkPolicies","propertyChangeType":"Delete","before":"Disabled"}},
                  {{"path":"properties.privateLinkServiceNetworkPolicies","propertyChangeType":"Delete","before":"Enabled"}},
                  {{"path":"properties.delegations","propertyChangeType":"Delete","before":[]}},
                  {{"path":"properties.provisioningState","propertyChangeType":"NoEffect","before":"Succeeded"}}]}}"#
        ));
        assert_eq!(real_changes(&change), Some(Vec::new()));
    }

    #[test]
    fn a_real_change_is_kept_beside_the_noise() {
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Network/virtualNetworks/net/subnets/a",
                "delta":[
                  {{"path":"properties.privateEndpointNetworkPolicies","propertyChangeType":"Delete"}},
                  {{"path":"properties.addressPrefix","propertyChangeType":"Modify","before":"10.0.1.0/24","after":"10.0.2.0/24"}}]}}"#
        ));
        assert_eq!(real_changes(&change).unwrap(), ["properties.addressPrefix"]);
    }

    #[test]
    fn a_default_set_by_hand_on_another_type_is_a_change() {
        // Only the types the list names have their defaults left out.
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Storage/storageAccounts/st",
                "delta":[{{"path":"properties.cors","propertyChangeType":"Delete"}}]}}"#
        ));
        assert_eq!(real_changes(&change).unwrap(), ["properties.cors"]);
        // A default the template sets to something else is a change too.
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Storage/storageAccounts/st/blobServices/default",
                "delta":[{{"path":"properties.deleteRetentionPolicy.enabled","propertyChangeType":"Modify","before":false,"after":true}}]}}"#
        ));
        assert_eq!(
            real_changes(&change).unwrap(),
            ["properties.deleteRetentionPolicy.enabled"]
        );
    }

    #[test]
    fn a_list_default_that_holds_something_is_a_change() {
        // Set outside the template, so deploying again would remove it.
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Network/virtualNetworks/net/subnets/a",
                "delta":[
                  {{"path":"properties.serviceEndpoints","propertyChangeType":"Delete","before":[{{"service":"Microsoft.Storage"}}]}},
                  {{"path":"properties.delegations","propertyChangeType":"Delete","before":[]}}]}}"#
        ));
        assert_eq!(
            real_changes(&change).unwrap(),
            ["properties.serviceEndpoints"]
        );
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Storage/storageAccounts/st/blobServices/default",
                "delta":[{{"path":"properties.cors","propertyChangeType":"Delete","before":{{"corsRules":[{{"allowedOrigins":["*"]}}]}}}}]}}"#
        ));
        assert_eq!(real_changes(&change).unwrap(), ["properties.cors"]);
    }

    #[test]
    fn a_change_that_lists_no_properties_is_a_change() {
        let change = value(&format!(
            r#"{{"changeType":"Modify","resourceId":"{GROUP}/Microsoft.Network/virtualNetworks/net"}}"#
        ));
        assert_eq!(real_changes(&change), None);
    }

    #[test]
    fn a_nested_change_counts_by_what_changes_inside_it() {
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Storage/storageAccounts/st/blobServices/default",
                "delta":[{{"path":"properties","propertyChangeType":"Modify","children":[
                  {{"path":"cors","propertyChangeType":"Delete"}},
                  {{"path":"isVersioningEnabled","propertyChangeType":"Modify","before":false,"after":true}}]}}]}}"#
        ));
        assert_eq!(
            real_changes(&change).unwrap(),
            ["properties.isVersioningEnabled"]
        );
    }
}
