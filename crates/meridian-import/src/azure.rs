//! A resource group as Resource Graph reports it, written as one `bicep`
//! document (decision 0117).
//!
//! Each row becomes one resource that takes over what exists: `adopt` is the
//! row's ARM id. A virtual network whose subnets say nothing beyond an
//! address range becomes the common `network` and `subnet` types, and a
//! Standard static IPv4 address with nothing else set becomes `address`;
//! everything else keeps Azure's own type, `Namespace/type@api-version`,
//! with every property the row carries except the ones Azure sets itself.
//! A literal ARM id of another resource of the group becomes a reference to
//! it, which is also what orders the deployment.
//!
//! Nothing is dropped without a note: a row the document cannot say is
//! listed as not translated, with the reason.

use std::collections::{BTreeMap, BTreeSet};

use meridian_sdk::{DocumentKind, Imported, ImportedDocument, ImportedResource, Value};
use serde_json::Value as Json;

use crate::{slug, unique_id, Notes};

/// The keys Azure sets itself, wherever they appear: writing them back is
/// noise at best and a refused deployment at worst.
const SET_BY_AZURE: &[&str] = &[
    "creationTime",
    "etag",
    "provisioningState",
    "resourceGuid",
    "timeCreated",
    "vmId",
];

/// The row's columns that become a resource's params as they are.
const TOP_LEVEL: &[&str] = &[
    "extendedLocation",
    "identity",
    "kind",
    "location",
    "plan",
    "sku",
    "tags",
    "zones",
];

/// What an import from one resource group needs.
pub struct AzureGroup<'a> {
    /// The document's name.
    pub name: &'a str,
    /// The resource group.
    pub group: &'a str,
    /// The rows Resource Graph answered, with their properties.
    pub rows: &'a [Json],
    /// The API version for each type, by `namespace/type` in lower case.
    pub versions: &'a BTreeMap<String, String>,
}

/// The parts of an ARM id: the provider namespace, the types and the names
/// after it, as the id spells them. `None` for an id with no provider.
pub fn arm_parts(id: &str) -> Option<(String, Vec<String>, Vec<String>)> {
    let (_, rest) = id.rsplit_once("/providers/")?;
    let mut parts = rest.split('/');
    let namespace = parts.next()?.to_owned();
    let words: Vec<&str> = parts.collect();
    if namespace.is_empty() || words.is_empty() || !words.len().is_multiple_of(2) {
        return None;
    }
    let types = words.iter().step_by(2).map(|s| (*s).to_owned()).collect();
    let names = words
        .iter()
        .skip(1)
        .step_by(2)
        .map(|s| (*s).to_owned())
        .collect();
    Some((namespace, types, names))
}

/// The `namespace/type` key [`AzureGroup::versions`] is looked up by.
pub fn version_key(namespace: &str, types: &[String]) -> String {
    format!("{namespace}/{}", types.join("/")).to_ascii_lowercase()
}

/// A JSON value as a document value.
fn value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i)
            } else if let Some(u) = n.as_u64() {
                Value::Uint(u)
            } else {
                Value::Float(n.as_f64().unwrap_or_default())
            }
        }
        Json::String(s) => Value::String(s.clone()),
        Json::Array(items) => Value::List(items.iter().map(value).collect()),
        Json::Object(map) => Value::Map(
            map.iter()
                .map(|(key, item)| (key.clone(), value(item)))
                .collect(),
        ),
    }
}

/// `json` without the keys Azure sets itself.
fn without_azures_own(json: &Json) -> Json {
    match json {
        Json::Object(map) => Json::Object(
            map.iter()
                .filter(|(key, _)| !SET_BY_AZURE.contains(&key.as_str()))
                .map(|(key, item)| (key.clone(), without_azures_own(item)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.iter().map(without_azures_own).collect()),
        other => other.clone(),
    }
}

/// Whether `json` is absent, empty, or a default that says nothing.
fn is_empty(json: Option<&Json>) -> bool {
    match json {
        None | Some(Json::Null) => true,
        Some(Json::Array(a)) => a.is_empty(),
        Some(Json::Object(m)) => m.is_empty(),
        Some(Json::String(s)) => s.is_empty(),
        _ => false,
    }
}

/// Whether the object holds no key but `allowed`, each of which is empty or
/// equal to the default given.
fn only(map: &serde_json::Map<String, Json>, allowed: &[(&str, Option<Json>)]) -> bool {
    map.iter().all(|(key, item)| {
        allowed.iter().any(|(name, default)| {
            *name == key
                && match default {
                    None => true,
                    Some(default) => item == default || is_empty(Some(item)),
                }
        })
    })
}

fn text<'a>(json: &'a Json, key: &str) -> Option<&'a str> {
    json.get(key).and_then(Json::as_str)
}

/// The tags of a row, when it has any.
fn tags(row: &Json) -> Option<Value> {
    (!is_empty(row.get("tags"))).then(|| references(&row["tags"], &[]))
}

/// A vnet the common `network` and `subnet` types say whole: one address
/// range, and subnets with an address range and Azure's defaults only.
/// Answers each subnet's name and range.
fn common_network(row: &Json) -> Option<(String, Vec<(String, String)>)> {
    let props = row.get("properties")?.as_object()?;
    if !only(
        props,
        &[
            ("addressSpace", None),
            ("subnets", None),
            ("virtualNetworkPeerings", Some(Json::Array(vec![]))),
            ("enableDdosProtection", Some(Json::Bool(false))),
            ("privateEndpointVNetPolicies", Some(Json::from("Disabled"))),
        ],
    ) || !is_empty(row.get("zones"))
        || !is_empty(row.get("extendedLocation"))
    {
        return None;
    }
    let space = props.get("addressSpace")?.as_object()?;
    if space.len() != 1 {
        return None;
    }
    let [cidr] = space.get("addressPrefixes")?.as_array()?.as_slice() else {
        return None;
    };
    let mut subnets = Vec::new();
    for subnet in props
        .get("subnets")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        let sub = subnet.get("properties")?.as_object()?;
        let fits = only(
            sub,
            &[
                ("addressPrefix", None),
                (
                    "privateEndpointNetworkPolicies",
                    Some(Json::from("Disabled")),
                ),
                (
                    "privateLinkServiceNetworkPolicies",
                    Some(Json::from("Enabled")),
                ),
                ("delegations", Some(Json::Array(vec![]))),
                // What Azure lists of the interfaces placed in it.
                ("ipConfigurations", None),
            ],
        );
        // What-if reads a subnet's policy as a change when it is left out,
        // and the common subnet writes `Disabled`.
        let policy = sub
            .get("privateEndpointNetworkPolicies")
            .and_then(Json::as_str);
        if !fits || policy.is_some_and(|p| p != "Disabled") {
            return None;
        }
        subnets.push((
            text(subnet, "name")?.to_owned(),
            sub.get("addressPrefix")?.as_str()?.to_owned(),
        ));
    }
    Some((cidr.as_str()?.to_owned(), subnets))
}

/// Whether a public IP is what the common `address` type writes: Standard,
/// static, IPv4, with nothing else set.
fn common_address(row: &Json) -> bool {
    let Some(props) = row.get("properties").and_then(Json::as_object) else {
        return false;
    };
    let sku_fits = row.get("sku").and_then(Json::as_object).is_some_and(|sku| {
        only(
            sku,
            &[
                ("name", Some(Json::from("Standard"))),
                ("tier", Some(Json::from("Regional"))),
            ],
        ) && sku.get("name") == Some(&Json::from("Standard"))
    });
    sku_fits
        && is_empty(row.get("zones"))
        && is_empty(row.get("extendedLocation"))
        && props.get("publicIPAllocationMethod") == Some(&Json::from("Static"))
        && only(
            props,
            &[
                ("publicIPAllocationMethod", None),
                ("publicIPAddressVersion", Some(Json::from("IPv4"))),
                ("idleTimeoutInMinutes", Some(Json::from(4))),
                ("ipTags", Some(Json::Array(vec![]))),
                (
                    "ddosSettings",
                    Some(serde_json::json!({ "protectionMode": "VirtualNetworkInherited" })),
                ),
                // Set by Azure: the address it gave, and what uses it.
                ("ipAddress", None),
                ("ipConfiguration", None),
            ],
        )
}

/// Rewrites every string that is the id of a resource of the document, or
/// starts with one and a `/`, as a reference to it; and makes every other
/// `${` literal.
fn references(json: &Json, ids: &[(String, String)]) -> Value {
    match json {
        Json::String(s) => {
            let lower = s.to_ascii_lowercase();
            for (id, symbol) in ids {
                if lower == *id {
                    return Value::String(format!("${{{symbol}.id}}"));
                }
                if lower.starts_with(id.as_str()) && lower.as_bytes().get(id.len()) == Some(&b'/') {
                    let rest = &s[id.len()..];
                    return Value::String(format!("${{{symbol}.id}}{}", rest.replace("${", "$${")));
                }
            }
            Value::String(s.replace("${", "$${"))
        }
        Json::Array(items) => Value::List(items.iter().map(|i| references(i, ids)).collect()),
        Json::Object(map) => Value::Map(
            map.iter()
                .map(|(key, item)| (key.replace("${", "$${"), references(item, ids)))
                .collect(),
        ),
        other => value(other),
    }
}

/// One row, decided: what it becomes, before references are rewritten.
enum Plan {
    Network {
        cidr: String,
        subnets: Vec<(String, String, String)>,
    },
    Address,
    Native {
        r#type: String,
    },
    Skip,
}

/// The document for one resource group, and the notes on it.
pub fn azure_group(input: &AzureGroup) -> Imported {
    let mut notes = Notes::new();
    notes.in_document(input.name);
    let mut taken = BTreeSet::from(["target".to_owned()]);
    let mut ids: Vec<(String, String)> = Vec::new();
    let mut planned: Vec<(&Json, String, Plan)> = Vec::new();

    for row in input.rows {
        let Some(id) = text(row, "id") else {
            notes.untranslated(
                "",
                "a row",
                "",
                "Resource Graph answered a row with no id; it was not imported",
            );
            continue;
        };
        let Some((namespace, types, names)) = arm_parts(id) else {
            notes.untranslated(
                id,
                id,
                "",
                "the id names no provider type, so the document cannot say what it is",
            );
            continue;
        };
        let name = names.join("/");
        let symbol = unique_id(&slug(&name, '_'), &mut taken);
        let kind = version_key(&namespace, &types);
        let clean = without_azures_own(row);
        let plan = if kind == "microsoft.network/virtualnetworks" {
            match common_network(&clean) {
                Some((cidr, subnets)) => Plan::Network {
                    cidr,
                    subnets: subnets
                        .into_iter()
                        .map(|(subnet, range)| {
                            let sym =
                                unique_id(&slug(&format!("{name}_{subnet}"), '_'), &mut taken);
                            ids.push((
                                format!("{id}/subnets/{subnet}").to_ascii_lowercase(),
                                sym.clone(),
                            ));
                            (subnet, range, sym)
                        })
                        .collect(),
                },
                None => native(input, &namespace, &types, &kind),
            }
        } else if kind == "microsoft.network/publicipaddresses" && common_address(&clean) {
            Plan::Address
        } else {
            native(input, &namespace, &types, &kind)
        };
        if matches!(plan, Plan::Skip) {
            notes.untranslated(
                id,
                &name,
                "",
                format!(
                    "Azure registers no API version for {namespace}/{}, so the document \
                     cannot name its type; it was not imported",
                    types.join("/")
                ),
            );
            continue;
        }
        ids.push((id.to_ascii_lowercase(), symbol.clone()));
        planned.push((row, symbol, plan));
    }
    // The longest id first, so a subnet's id is matched before its network's.
    ids.sort_by_key(|id| std::cmp::Reverse(id.0.len()));

    let mut resources = vec![ImportedResource {
        id: "target".to_owned(),
        r#type: "deployment".to_owned(),
        params: BTreeMap::from([("resourceGroup".to_owned(), Value::from(input.group))]),
        origin: format!("resourceGroups/{}", input.group),
        ..ImportedResource::default()
    }];
    let mut natives = 0;
    for (row, symbol, plan) in planned {
        let id = text(row, "id").unwrap_or_default();
        let (_, _, names) = arm_parts(id).unwrap_or_default();
        let name = names.join("/");
        let mut params = BTreeMap::from([("name".to_owned(), Value::String(name.clone()))]);
        if let Some(location) = text(row, "location").filter(|l| !l.is_empty()) {
            params.insert("location".to_owned(), Value::from(location));
        }
        if let Some(managed_by) = text(row, "managedBy").filter(|m| !m.is_empty()) {
            notes.info(
                id,
                &name,
                &symbol,
                format!("Azure says {managed_by} manages it; a change it makes shows as drift"),
            );
        }
        match plan {
            Plan::Network { cidr, subnets } => {
                params.insert("cidr".to_owned(), Value::String(cidr));
                if let Some(tags) = tags(row) {
                    params.insert("tags".to_owned(), tags);
                }
                resources.push(adopted(&symbol, "network", params, id));
                for (subnet, range, sub_symbol) in subnets {
                    resources.push(adopted(
                        &sub_symbol,
                        "subnet",
                        BTreeMap::from([
                            ("name".to_owned(), Value::String(subnet.clone())),
                            (
                                "network".to_owned(),
                                Value::String(format!("${{{symbol}}}")),
                            ),
                            ("cidr".to_owned(), Value::String(range)),
                        ]),
                        &format!("{id}/subnets/{subnet}"),
                    ));
                }
            }
            Plan::Address => {
                if let Some(tags) = tags(row) {
                    params.insert("tags".to_owned(), tags);
                }
                resources.push(adopted(&symbol, "address", params, id));
            }
            Plan::Native { r#type } => {
                natives += 1;
                let cleaned = without_azures_own(row);
                for key in TOP_LEVEL {
                    if *key == "location" || is_empty(cleaned.get(*key)) {
                        continue;
                    }
                    let mut item = cleaned[*key].clone();
                    if *key == "identity" {
                        item = identity(&item);
                    }
                    params.insert((*key).to_owned(), references(&item, &ids));
                }
                if !is_empty(cleaned.get("properties")) {
                    params.insert(
                        "properties".to_owned(),
                        references(&cleaned["properties"], &ids),
                    );
                }
                resources.push(adopted(&symbol, &r#type, params, id));
            }
            Plan::Skip => {}
        }
    }
    if natives > 0 {
        notes.info(
            "",
            "",
            "",
            format!(
                "{natives} kept as Azure's own type, with every property Resource Graph \
                 reported and the newest stable API version Azure registers; Bicep warns about \
                 any it cannot set, and the first plan shows what differs"
            ),
        );
    }
    Imported {
        documents: vec![ImportedDocument {
            kind: DocumentKind::Infrastructure,
            name: input.name.to_owned(),
            target: "bicep".to_owned(),
            resources,
            ..ImportedDocument::default()
        }],
        notes: notes.into_vec(),
    }
}

fn native(input: &AzureGroup, namespace: &str, types: &[String], kind: &str) -> Plan {
    match input.versions.get(kind) {
        Some(version) => Plan::Native {
            r#type: format!("{namespace}/{}@{version}", types.join("/")),
        },
        None => Plan::Skip,
    }
}

/// An identity without what Azure fills in: the principal and tenant, and
/// each user-assigned identity's ids.
fn identity(json: &Json) -> Json {
    let mut out = json.clone();
    if let Some(map) = out.as_object_mut() {
        map.remove("principalId");
        map.remove("tenantId");
        if let Some(Json::Object(assigned)) = map.get_mut("userAssignedIdentities") {
            for item in assigned.values_mut() {
                *item = Json::Object(serde_json::Map::new());
            }
        }
    }
    out
}

fn adopted(
    symbol: &str,
    r#type: &str,
    params: BTreeMap<String, Value>,
    arm_id: &str,
) -> ImportedResource {
    ImportedResource {
        id: symbol.to_owned(),
        r#type: r#type.to_owned(),
        params,
        // An id is the cloud's data: a `${` in it is literal.
        adopt: arm_id.replace("${", "$${"),
        origin: arm_id.to_owned(),
        ..ImportedResource::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RG: &str = "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/web";

    fn versions() -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "microsoft.network/virtualnetworks".to_owned(),
                "2024-05-01".to_owned(),
            ),
            (
                "microsoft.network/networkinterfaces".to_owned(),
                "2024-05-01".to_owned(),
            ),
            (
                "microsoft.network/publicipaddresses".to_owned(),
                "2024-05-01".to_owned(),
            ),
        ])
    }

    fn import(rows: &[Json]) -> Imported {
        azure_group(&AzureGroup {
            name: "web",
            group: "web",
            rows,
            versions: &versions(),
        })
    }

    fn vnet(subnet_props: Json) -> Json {
        json!({
            "id": format!("{RG}/providers/Microsoft.Network/virtualNetworks/web-net"),
            "name": "web-net",
            "type": "microsoft.network/virtualnetworks",
            "location": "australiaeast",
            "tags": {},
            "properties": {
                "provisioningState": "Succeeded",
                "resourceGuid": "x",
                "addressSpace": { "addressPrefixes": ["10.0.0.0/16"] },
                "subnets": [{
                    "id": format!("{RG}/providers/Microsoft.Network/virtualNetworks/web-net/subnets/app"),
                    "name": "app",
                    "properties": subnet_props
                }],
                "virtualNetworkPeerings": [],
                "enableDdosProtection": false
            }
        })
    }

    #[test]
    fn a_plain_network_becomes_the_common_types_and_each_adopts_its_id() {
        let imported = import(&[vnet(json!({
            "addressPrefix": "10.0.1.0/24",
            "privateEndpointNetworkPolicies": "Disabled",
            "privateLinkServiceNetworkPolicies": "Enabled",
            "provisioningState": "Succeeded"
        }))]);
        let resources = &imported.documents[0].resources;
        assert_eq!(resources[0].r#type, "deployment");
        assert_eq!(resources[1].r#type, "network");
        assert_eq!(resources[1].params["cidr"], Value::from("10.0.0.0/16"));
        assert!(resources[1].adopt.ends_with("/virtualNetworks/web-net"));
        assert_eq!(resources[2].r#type, "subnet");
        assert_eq!(resources[2].params["network"], Value::from("${web_net}"));
        assert!(resources[2].adopt.ends_with("/web-net/subnets/app"));
        assert!(!resources[1].params.contains_key("tags"));
    }

    #[test]
    fn a_network_with_more_than_the_common_types_say_stays_native() {
        let imported = import(&[vnet(json!({
            "addressPrefix": "10.0.1.0/24",
            "serviceEndpoints": [{ "service": "Microsoft.Storage" }]
        }))]);
        let net = &imported.documents[0].resources[1];
        assert_eq!(net.r#type, "Microsoft.Network/virtualNetworks@2024-05-01");
        let Value::Map(props) = &net.params["properties"] else {
            panic!("properties are a map");
        };
        assert!(!props.contains_key("provisioningState"));
        assert!(!props.contains_key("resourceGuid"));
        assert!(props.contains_key("subnets"));
    }

    #[test]
    fn an_id_of_another_resource_becomes_a_reference() {
        let nic = json!({
            "id": format!("{RG}/providers/Microsoft.Network/networkInterfaces/web-nic"),
            "name": "web-nic",
            "type": "microsoft.network/networkinterfaces",
            "location": "australiaeast",
            "properties": {
                "ipConfigurations": [{
                    "name": "ipconfig1",
                    "properties": {
                        "subnet": { "id": format!("{RG}/providers/Microsoft.Network/virtualNetworks/WEB-NET/subnets/app") },
                        "publicIPAddress": { "id": format!("{RG}/providers/Microsoft.Network/publicIPAddresses/web-ip") },
                        "note": "costs ${a lot}",
                        "${key}": "x"
                    }
                }]
            }
        });
        let ip = json!({
            "id": format!("{RG}/providers/Microsoft.Network/publicIPAddresses/web-ip"),
            "name": "web-ip",
            "type": "microsoft.network/publicipaddresses",
            "location": "australiaeast",
            "sku": { "name": "Standard", "tier": "Regional" },
            "properties": {
                "publicIPAllocationMethod": "Static",
                "publicIPAddressVersion": "IPv4",
                "idleTimeoutInMinutes": 4,
                "ipAddress": "20.1.2.3"
            }
        });
        let imported = import(&[vnet(json!({ "addressPrefix": "10.0.1.0/24" })), nic, ip]);
        let resources = &imported.documents[0].resources;
        let by_id = |id: &str| resources.iter().find(|r| r.id == id).unwrap();
        assert_eq!(by_id("web_ip").r#type, "address");
        let text = format!("{:?}", by_id("web_nic").params["properties"]);
        assert!(text.contains("${web_net_app.id}"), "{text}");
        assert!(text.contains("${web_ip.id}"), "{text}");
        assert!(text.contains("costs $${a lot}"), "{text}");
        assert!(text.contains("\"$${key}\""), "{text}");
    }

    #[test]
    fn a_type_with_no_api_version_is_listed_and_not_dropped_quietly() {
        let imported = import(&[json!({
            "id": format!("{RG}/providers/Microsoft.Unknown/things/one"),
            "name": "one",
            "type": "microsoft.unknown/things"
        })]);
        assert_eq!(imported.documents[0].resources.len(), 1);
        assert_eq!(imported.needing_attention(), 1);
        assert!(imported.notes[0].msg.contains("no API version"));
    }

    #[test]
    fn an_adopted_id_is_literal() {
        let imported = import(&[json!({
            "id": format!("{RG}/providers/Microsoft.Network/publicIPAddresses/a${{b}}"),
            "name": "a${b}",
            "type": "microsoft.network/publicipaddresses",
            "properties": {}
        })]);
        let ip = &imported.documents[0].resources[1];
        assert!(
            ip.adopt.ends_with("/publicIPAddresses/a$${b}"),
            "{}",
            ip.adopt
        );
    }

    #[test]
    fn an_identity_keeps_what_it_is_and_not_what_azure_filled_in() {
        let out = identity(&json!({
            "type": "SystemAssigned, UserAssigned",
            "principalId": "p",
            "tenantId": "t",
            "userAssignedIdentities": { "/x": { "principalId": "p", "clientId": "c" } }
        }));
        assert_eq!(
            out,
            json!({ "type": "SystemAssigned, UserAssigned", "userAssignedIdentities": { "/x": {} } })
        );
    }

    #[test]
    fn an_arm_id_is_split_into_its_namespace_types_and_names() {
        let (ns, types, names) = arm_parts(&format!(
            "{RG}/providers/Microsoft.Sql/servers/db1/databases/app"
        ))
        .unwrap();
        assert_eq!(ns, "Microsoft.Sql");
        assert_eq!(types, ["servers", "databases"]);
        assert_eq!(names, ["db1", "app"]);
        assert_eq!(version_key(&ns, &types), "microsoft.sql/servers/databases");
        assert!(arm_parts(RG).is_none());
    }
}
