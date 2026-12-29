//! What the Bicep and ARM targets share in reading Resource Manager: which
//! property changes in a `what-if` are Azure's own noise, and in what order a
//! deployment's resources are deleted.

use meridian_sdk::tool::Finished;
use meridian_sdk::{RunError, Value};
use std::time::Duration;

/// Properties Azure fills in on a resource when a template leaves them out,
/// by resource type (lower case). A `what-if` reports each as a `Delete` of
/// the property, though deploying the template again leaves it as it is.
/// These are types the common types compile to; the list is kept to what
/// Meridian's own mapping never writes. `*` stands for any item of a list.
const AZURE_DEFAULTS: &[(&str, &[&str])] = &[
    (
        "microsoft.network/networkinterfaces",
        &[
            "kind",
            "properties.allowPort25Out",
            "properties.auxiliaryMode",
            "properties.auxiliarySku",
            "properties.disableTcpStateTracking",
            "properties.dnsSettings",
            "properties.enableAcceleratedNetworking",
            "properties.enableIPForwarding",
            "properties.ipConfigurations.*.id",
            "properties.ipConfigurations.*.type",
            "properties.ipConfigurations.*.properties.primary",
            "properties.ipConfigurations.*.properties.privateIPAddress",
            "properties.ipConfigurations.*.properties.privateIPAddressPrefixLength",
            "properties.ipConfigurations.*.properties.privateIPAddressVersion",
            "properties.nicType",
        ],
    ),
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
    (
        "microsoft.servicebus/namespaces/queues",
        &[
            "properties.autoDeleteOnIdle",
            "properties.deadLetteringOnMessageExpiration",
            "properties.defaultMessageTimeToLive",
            "properties.duplicateDetectionHistoryTimeWindow",
            "properties.enableBatchedOperations",
            "properties.enableExpress",
            "properties.enablePartitioning",
            "properties.lockDuration",
            "properties.maxDeliveryCount",
            "properties.maxMessageSizeInKilobytes",
            "properties.maxSizeInMegabytes",
            "properties.requiresDuplicateDetection",
            "properties.requiresSession",
            "properties.status",
        ],
    ),
    (
        "microsoft.storage/storageaccounts/queueservices",
        &["properties.cors"],
    ),
];

/// Defaults that are lists: Azure's own default is empty, so a `Delete` of
/// one is noise only while it holds nothing. One that holds something was
/// set outside the template, and deploying again removes it.
const EMPTY_DEFAULTS: &[&str] = &[
    "properties.cors",
    "properties.delegations",
    "properties.dnsSettings",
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
    let filled_in = is_default(&path, delta.get("before"), defaults);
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
        // A nested change, or a change to the items of a list, counts by
        // what changes inside it.
        "Modify" | "Array" if !children.is_empty() => {
            for child in children {
                real_paths(child, &path, defaults, into);
            }
        }
        _ => into.push(path),
    }
}

/// Whether a `Delete` of `path`, which held `before`, takes away only what
/// Azure fills in itself: a default (a list one while it holds nothing), or
/// a map such as `properties` that holds nothing but defaults.
fn is_default(path: &str, before: Option<&Value>, defaults: &[&str]) -> bool {
    let under = |d: &str| is_under(path, d);
    if defaults.iter().any(|d| under(d)) {
        return !EMPTY_DEFAULTS.iter().any(|d| under(d)) || is_empty(before);
    }
    match before {
        Some(Value::Map(map)) if !defaults.is_empty() && !map.is_empty() => map
            .iter()
            .all(|(k, v)| is_default(&format!("{path}.{k}"), Some(v), defaults)),
        _ => false,
    }
}

/// Whether `path` is the property `default` names, or one inside it. Paths
/// compare without regard to case, and a `*` in `default` stands for any
/// one list index (`0`, or `[0]`).
fn is_under(path: &str, default: &str) -> bool {
    let index = |h: &str| {
        let h = h.trim_start_matches('[').trim_end_matches(']');
        !h.is_empty() && h.bytes().all(|b| b.is_ascii_digit())
    };
    let mut have = path.split('.');
    for want in default.split('.') {
        match have.next() {
            Some(h) if want == "*" && index(h) => {}
            Some(h) if h.eq_ignore_ascii_case(want) => {}
            _ => return false,
        }
    }
    true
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
/// (`properties.outputResources`), in the order to delete them. A child
/// whose parent is also deleted is left out, since it goes with its parent;
/// some children, such as a storage account's `blobServices/default`,
/// cannot be deleted on their own at all.
///
/// A resource is deleted only once nothing that depends on it is left: the
/// record's `properties.dependencies` say what depends on what, a
/// dependency on a child counting as one on the parent deleted in its
/// place (a network interface on a subnet holds up its network). Where the
/// record says nothing, the type decides: a virtual machine first, a
/// network security group, public address or virtual network late, and
/// the virtual network last of those, since every interface sits in one.
pub fn removal_order(record: &Value) -> Vec<String> {
    let properties = record
        .as_map()
        .and_then(|m| m.get("properties"))
        .and_then(Value::as_map);
    let mut ids: Vec<String> = properties
        .and_then(|p| p.get("outputResources"))
        .and_then(Value::as_list)
        .unwrap_or(&[])
        .iter()
        .filter_map(|r| Some(r.as_map()?.get("id")?.as_str()?.to_owned()))
        .collect();
    let all: Vec<String> = ids.iter().map(|id| key(id)).collect();
    ids.retain(|id| {
        let id = key(id);
        !all.iter().any(|parent| is_child_of(&id, parent))
    });
    ids.reverse();
    ids.sort_by_key(|id| (rank(id), std::cmp::Reverse(key(id).matches('/').count())));

    // What each kept resource is deleted with: itself, or the kept parent a
    // child goes with.
    let kept: Vec<String> = ids.iter().map(|id| key(id)).collect();
    let owner = |id: &str| -> Option<usize> {
        let id = key(id);
        kept.iter()
            .position(|k| *k == id)
            .or_else(|| kept.iter().position(|k| is_child_of(&id, k)))
    };
    // held[i] lists the resources that must go before resource i.
    let mut held: Vec<Vec<usize>> = vec![Vec::new(); kept.len()];
    for dependency in properties
        .and_then(|p| p.get("dependencies"))
        .and_then(Value::as_list)
        .unwrap_or(&[])
    {
        let Some(dependency) = dependency.as_map() else {
            continue;
        };
        let Some(dependent) = dependency
            .get("id")
            .and_then(Value::as_str)
            .and_then(&owner)
        else {
            continue;
        };
        for on in dependency
            .get("dependsOn")
            .and_then(Value::as_list)
            .unwrap_or(&[])
        {
            let Some(on) = on
                .as_map()
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str)
                .and_then(&owner)
            else {
                continue;
            };
            if on != dependent && !held[on].contains(&dependent) {
                held[on].push(dependent);
            }
        }
    }

    // In the order above, each time the first resource nothing left
    // depends on; a cycle, which Azure does not deploy, falls back to the
    // order above.
    let mut done = vec![false; ids.len()];
    let mut order = Vec::with_capacity(ids.len());
    while order.len() < ids.len() {
        let next = (0..ids.len())
            .find(|&i| !done[i] && held[i].iter().all(|&d| done[d]))
            .or_else(|| (0..ids.len()).find(|&i| !done[i]))
            .expect("one is left");
        done[next] = true;
        order.push(ids[next].clone());
    }
    order
}

/// An id as compared: lower case, with no trailing `/`.
fn key(id: &str) -> String {
    id.trim_end_matches('/').to_lowercase()
}

/// When a resource of this type goes, where the record does not say what
/// depends on it: lower goes first.
fn rank(id: &str) -> u8 {
    let lower = key(id);
    if !lower.contains("/providers/") {
        // A resource group, at subscription scope: last, with what it holds.
        return 5;
    }
    match resource_type(&lower).as_str() {
        "microsoft.compute/virtualmachines" | "microsoft.compute/virtualmachinescalesets" => 0,
        "microsoft.network/networksecuritygroups"
        | "microsoft.network/publicipaddresses"
        | "microsoft.network/routetables"
        | "microsoft.network/natgateways" => 3,
        "microsoft.network/virtualnetworks" => 4,
        _ => 1,
    }
}

/// How often a delete is tried while Azure says the resource is still in
/// use, and how long it waits between tries.
pub const DELETE_TRIES: usize = 6;
pub const DELETE_WAIT: Duration = Duration::from_secs(10);

/// Whether Azure refused a delete only because the resource is still held by
/// one it is removing, or another operation on it has not finished: a
/// subnet a just-deleted interface sat in, say. Trying again later works.
pub fn still_in_use(stderr: &str) -> bool {
    [
        "InUse",
        "AnotherOperationInProgress",
        "RetryableError",
        "NicReservedForAnotherVm",
    ]
    .iter()
    .any(|code| stderr.contains(code))
}

/// Runs a delete until it is done or fails for another reason than
/// [`still_in_use`], at most `tries` times, waiting `wait` between tries.
pub fn delete_until_free(
    tries: usize,
    wait: Duration,
    mut delete: impl FnMut() -> Result<Finished, RunError>,
) -> Result<Finished, RunError> {
    let mut finished = delete()?;
    for _ in 1..tries {
        if finished.success() || !still_in_use(&finished.stderr) {
            break;
        }
        std::thread::sleep(wait);
        finished = delete()?;
    }
    Ok(finished)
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
    fn a_basic_queue_and_its_queue_service_hold_only_defaults() {
        // What Azure gives back for a Service Bus Basic queue and a storage
        // account's queueServices/default that the template leaves bare.
        let queue = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.ServiceBus/namespaces/bus/queues/work",
                "delta":[
                  {{"path":"properties.autoDeleteOnIdle","propertyChangeType":"Delete","before":"P10675199DT2H48M5.4775807S"}},
                  {{"path":"properties.duplicateDetectionHistoryTimeWindow","propertyChangeType":"Delete","before":"PT10M"}},
                  {{"path":"properties.maxMessageSizeInKilobytes","propertyChangeType":"Delete","before":256}}]}}"#
        ));
        assert_eq!(real_changes(&queue), Some(Vec::new()));
        let service = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Storage/storageAccounts/st/queueServices/default",
                "delta":[{{"path":"properties","propertyChangeType":"Delete","before":{{"cors":{{"corsRules":[]}}}}}}]}}"#
        ));
        assert_eq!(real_changes(&service), Some(Vec::new()));
        // A map that holds something else, or a rule, is a change.
        let service = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Storage/storageAccounts/st/queueServices/default",
                "delta":[{{"path":"properties","propertyChangeType":"Delete","before":{{"cors":{{"corsRules":[{{"allowedOrigins":["*"]}}]}}}}}}]}}"#
        ));
        assert_eq!(real_changes(&service).unwrap(), ["properties"]);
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

    #[test]
    fn a_vm_goes_before_its_interface_and_the_network_last() {
        // The record lists resources by name, not as made; the order comes
        // from what depends on what (issue 425).
        let vm = format!("{GROUP}/Microsoft.Compute/virtualMachines/vm");
        let disk = format!("{GROUP}/Microsoft.Compute/disks/data");
        let nic = format!("{GROUP}/Microsoft.Network/networkInterfaces/vm-nic");
        let nsg = format!("{GROUP}/Microsoft.Network/networkSecurityGroups/fw");
        let net = format!("{GROUP}/Microsoft.Network/virtualNetworks/net");
        let subnet = format!("{net}/subnets/a");
        let record = value(&format!(
            r#"{{"properties":{{
              "outputResources":[{{"id":"{vm}"}},{{"id":"{disk}"}},{{"id":"{nic}"}},{{"id":"{nsg}"}},{{"id":"{net}"}},{{"id":"{subnet}"}}],
              "dependencies":[
                {{"id":"{subnet}","dependsOn":[{{"id":"{net}"}}]}},
                {{"id":"{nic}","dependsOn":[{{"id":"{subnet}"}},{{"id":"{nsg}"}}]}},
                {{"id":"{vm}","dependsOn":[{{"id":"{nic}"}},{{"id":"{disk}"}}]}}]}}}}"#
        ));
        assert_eq!(removal_order(&record), [vm, nic, disk, nsg, net]);
    }

    #[test]
    fn a_dependency_outranks_the_type() {
        // A storage account (default rank) that a vm-less network depends on
        // would go before it by type; the record says otherwise.
        let net = format!("{GROUP}/Microsoft.Network/virtualNetworks/net");
        let st = format!("{GROUP}/Microsoft.Storage/storageAccounts/st");
        let record = value(&format!(
            r#"{{"properties":{{
              "outputResources":[{{"id":"{st}"}},{{"id":"{net}"}}],
              "dependencies":[{{"id":"{net}","dependsOn":[{{"id":"{st}"}}]}}]}}}}"#
        ));
        assert_eq!(removal_order(&record), [net, st]);
    }

    #[test]
    fn without_dependencies_the_type_decides() {
        let vm = format!("{GROUP}/Microsoft.Compute/virtualMachines/vm");
        let nic = format!("{GROUP}/Microsoft.Network/networkInterfaces/vm-nic");
        let net = format!("{GROUP}/Microsoft.Network/virtualNetworks/net");
        let record = value(&format!(
            r#"{{"properties":{{"outputResources":[{{"id":"{vm}"}},{{"id":"{nic}"}},{{"id":"{net}"}}]}}}}"#
        ));
        assert_eq!(removal_order(&record), [vm, nic, net]);
    }

    #[test]
    fn a_cycle_still_deletes_everything() {
        let a = format!("{GROUP}/Microsoft.Network/networkInterfaces/a");
        let b = format!("{GROUP}/Microsoft.Network/networkInterfaces/b");
        let record = value(&format!(
            r#"{{"properties":{{
              "outputResources":[{{"id":"{a}"}},{{"id":"{b}"}}],
              "dependencies":[{{"id":"{a}","dependsOn":[{{"id":"{b}"}}]}},{{"id":"{b}","dependsOn":[{{"id":"{a}"}}]}}]}}}}"#
        ));
        assert_eq!(removal_order(&record).len(), 2);
    }

    #[test]
    fn what_azure_fills_in_on_an_interface_is_not_a_change() {
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Network/networkInterfaces/vm-nic",
                "delta":[
                  {{"path":"kind","propertyChangeType":"Delete","before":"Regular"}},
                  {{"path":"properties.allowPort25Out","propertyChangeType":"Delete","before":false}},
                  {{"path":"properties.enableAcceleratedNetworking","propertyChangeType":"Delete","before":false}},
                  {{"path":"properties.enableIPForwarding","propertyChangeType":"Delete","before":false}},
                  {{"path":"properties.disableTcpStateTracking","propertyChangeType":"Delete","before":false}},
                  {{"path":"properties.nicType","propertyChangeType":"Delete","before":"Standard"}},
                  {{"path":"properties.auxiliaryMode","propertyChangeType":"Delete","before":"None"}},
                  {{"path":"properties.auxiliarySku","propertyChangeType":"Delete","before":"None"}},
                  {{"path":"properties.dnsSettings","propertyChangeType":"Delete","before":{{"dnsServers":[]}}}},
                  {{"path":"properties.ipConfigurations","propertyChangeType":"Array","children":[
                    {{"path":"0","propertyChangeType":"Modify","children":[
                      {{"path":"properties.primary","propertyChangeType":"Delete","before":true}},
                      {{"path":"properties.privateIPAddress","propertyChangeType":"Delete","before":"10.0.1.4"}},
                      {{"path":"properties.privateIPAddressVersion","propertyChangeType":"Delete","before":"IPv4"}},
                      {{"path":"type","propertyChangeType":"Delete","before":"Microsoft.Network/networkInterfaces/ipConfigurations"}}]}}]}}]}}"#
        ));
        assert_eq!(real_changes(&change), Some(Vec::new()));
    }

    #[test]
    fn a_real_change_on_an_interface_is_kept() {
        let change = value(&format!(
            r#"{{"changeType":"Modify",
                "resourceId":"{GROUP}/Microsoft.Network/networkInterfaces/vm-nic",
                "delta":[
                  {{"path":"properties.dnsSettings","propertyChangeType":"Delete","before":{{"dnsServers":["10.0.0.9"]}}}},
                  {{"path":"properties.ipConfigurations","propertyChangeType":"Array","children":[
                    {{"path":"[0]","propertyChangeType":"Modify","children":[
                      {{"path":"properties.privateIPAddress","propertyChangeType":"Delete","before":"10.0.1.4"}},
                      {{"path":"properties.privateIPAllocationMethod","propertyChangeType":"Modify","before":"Static","after":"Dynamic"}}]}},
                    {{"path":"1","propertyChangeType":"Delete","before":{{"name":"extra"}}}}]}}]}}"#
        ));
        assert_eq!(
            real_changes(&change).unwrap(),
            [
                "properties.dnsSettings",
                "properties.ipConfigurations.[0].properties.privateIPAllocationMethod",
                "properties.ipConfigurations.1",
            ]
        );
    }

    #[test]
    fn a_delete_is_tried_again_while_azure_says_in_use() {
        let ended = |code: i32, stderr: &str| {
            let mut finished = Finished::default();
            finished.code = Some(code);
            finished.stderr = stderr.to_owned();
            finished
        };
        let busy = ended(1, "(InUseSubnetCannotBeDeleted) Subnet a is in use");
        let done = ended(0, "");
        let mut tries = 0;
        let finished = delete_until_free(6, Duration::ZERO, || {
            tries += 1;
            Ok(if tries < 3 {
                busy.clone()
            } else {
                done.clone()
            })
        })
        .unwrap();
        assert!(finished.success());
        assert_eq!(tries, 3);

        let mut tries = 0;
        let finished = delete_until_free(6, Duration::ZERO, || {
            tries += 1;
            Ok(ended(1, "AuthorizationFailed"))
        })
        .unwrap();
        assert!(!finished.success());
        assert_eq!(tries, 1, "another failure is not tried again");

        let mut tries = 0;
        delete_until_free(4, Duration::ZERO, || {
            tries += 1;
            Ok(busy.clone())
        })
        .unwrap();
        assert_eq!(tries, 4);
    }
}
