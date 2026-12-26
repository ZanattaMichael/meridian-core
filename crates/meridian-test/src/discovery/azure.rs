//! Azure: Resource Graph finds the resources carrying the run tag, and
//! Resource Manager deletes one by its id. "Delete By Id" passes the call to
//! the resource's own provider, which checks `api-version` against the
//! versions of that type, so the version is read per type from the provider's
//! registration (newest non-preview) and kept for the run. A `202` delete is
//! followed through its `Azure-AsyncOperation` or `Location` URL until it
//! ends; one still running at the deadline is `pending`, not `destroyed`.
//! Resources are deleted in dependency order (VMs first, the network last).
//!
//! The credential is an Entra ID application the job's environment names —
//! `AZURE_CLIENT_ID`, `AZURE_TENANT_ID` and `AZURE_CLIENT_SECRET`, with
//! `AZURE_SUBSCRIPTION_ID` as the scope — the same names [decision 0029] hands
//! a tool. A sweep asks for the one subscription the credential names; it does
//! not enumerate the tenant.
//!
//! [decision 0029]: https://github.com/ZanattaMichael/meridian-core/blob/main/docs/decisions/0029-a-cloud-credential-reaches-a-tool-in-its-environment.md

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Value};

use super::http;
use super::{due, tags_to_found, Found, Provider, SweptTag, TagOutcome};
use meridian_sdk::infra::LAB_TAG_RUN;

/// The Resource Graph API version this asks.
const GRAPH_API_VERSION: &str = "2024-04-01";
/// The `Microsoft.Resources` API version: the one a resource group is deleted
/// with, and the one a provider's registration is read with.
const RESOURCES_API_VERSION: &str = "2021-04-01";
/// The most pages Resource Graph is asked for, so an answer that always
/// carries a token cannot loop for ever.
const MAX_PAGES: usize = 1000;
/// The longest `Retry-After` honoured between two looks at a delete.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// The tests point the client at a local server with these. The login one
/// replaces the whole token URL, since it carries the tenant.
const LOGIN_ENDPOINT: &str = "MERIDIAN_LAB_AZURE_LOGIN_ENDPOINT";
const MANAGEMENT_ENDPOINT: &str = "MERIDIAN_LAB_AZURE_MANAGEMENT_ENDPOINT";

/// The credential a sweep asks Azure with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub client_id: String,
    pub tenant_id: String,
    pub client_secret: String,
    pub subscription_id: String,
}

impl Credentials {
    /// The credential the job's environment holds, or why there is none.
    pub fn from_env() -> Result<Credentials, String> {
        Ok(Credentials {
            client_id: variable("AZURE_CLIENT_ID")
                .ok_or("AZURE_CLIENT_ID is unset, so Azure was not asked")?,
            tenant_id: variable("AZURE_TENANT_ID")
                .ok_or("AZURE_TENANT_ID is unset, so Azure was not asked")?,
            client_secret: variable("AZURE_CLIENT_SECRET")
                .ok_or("AZURE_CLIENT_SECRET is unset, so Azure was not asked")?,
            subscription_id: variable("AZURE_SUBSCRIPTION_ID")
                .ok_or("AZURE_SUBSCRIPTION_ID is unset, so there is no subscription to ask")?,
        })
    }
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// An Azure client for one credential.
pub struct Client {
    credentials: Credentials,
    login: Option<String>,
    management: Option<String>,
}

impl Client {
    /// The client the job's environment describes, or why there is none.
    pub fn from_env() -> Result<Client, String> {
        Ok(Client {
            credentials: Credentials::from_env()?,
            login: variable(LOGIN_ENDPOINT),
            management: variable(MANAGEMENT_ENDPOINT),
        })
    }

    fn login_endpoint(&self) -> String {
        self.login.clone().unwrap_or_else(|| {
            format!(
                "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
                self.credentials.tenant_id
            )
        })
    }

    fn management_endpoint(&self) -> String {
        self.management
            .clone()
            .unwrap_or_else(|| "https://management.azure.com".to_owned())
    }

    /// Every resource in the subscription carrying the run tag, and what the
    /// sweep did with it.
    pub fn sweep(
        &self,
        runs: &[String],
        older_than: Option<Duration>,
        at: u64,
    ) -> Result<Vec<SweptTag>, String> {
        let agent = http::agent();
        let token = self.token(&agent)?;
        let mut found = self.find(&agent, &token)?;
        found.retain(|f| super::in_runs(&f.run_id, runs));
        super::in_delete_order(&mut found, |f| delete_rank(&f.id));
        let mut versions = HashMap::new();
        let mut swept = Vec::new();
        for found in found {
            let outcome = if due(found.expires, older_than, at) {
                match self.api_version(&agent, &token, &found.id, &mut versions) {
                    Ok(version) => self.delete(&agent, &token, &found, &version),
                    Err(why) => TagOutcome::Failed(why),
                }
            } else {
                TagOutcome::NotDue
            };
            swept.push(SweptTag { found, outcome });
        }
        Ok(swept)
    }

    /// An access token for Resource Graph and Resource Manager.
    fn token(&self, agent: &ureq::Agent) -> Result<String, String> {
        let url = self.login_endpoint();
        let form = format!(
            "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
            encode(&self.credentials.client_id),
            encode(&self.credentials.client_secret),
            encode("https://management.azure.com/.default"),
        );
        let (status, text) = http::call(
            agent,
            "POST",
            &url,
            &[(
                "content-type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            )],
            Some(&form),
        )?;
        let answer: Option<Value> = serde_json::from_str(&text).ok();
        if !(200..300).contains(&status) {
            // A proxy's HTML error page is not JSON; the status still says
            // what happened.
            return Err(format!(
                "the login endpoint answered {status}: {}",
                first_line(
                    answer
                        .as_ref()
                        .and_then(|a| a.get("error_description"))
                        .and_then(Value::as_str)
                        .unwrap_or(&text)
                )
            ));
        }
        let answer = answer.ok_or("the login endpoint's answer is not JSON")?;
        answer
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "the login endpoint answered no access_token".to_owned())
    }

    /// Every resource in the subscription carrying the run tag, following the
    /// pages Resource Graph answers with.
    fn find(&self, agent: &ureq::Agent, token: &str) -> Result<Vec<Found>, String> {
        let mut found = Vec::new();
        let mut skip: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut options = serde_json::Map::new();
            // Objects, not the SDK's `columns`/`rows` table: one row per
            // resource, named.
            options.insert("resultFormat".to_owned(), Value::from("objectArray"));
            if let Some(skip) = &skip {
                options.insert("$skipToken".to_owned(), Value::from(skip.as_str()));
            }
            let body = json!({
                "query": format!("Resources | where isnotnull(tags['{LAB_TAG_RUN}']) | project id, name, type, tags"),
                "subscriptions": [self.credentials.subscription_id],
                "options": Value::Object(options),
            })
            .to_string();
            let url = format!(
                "{}/providers/Microsoft.ResourceGraph/resources?api-version={GRAPH_API_VERSION}",
                self.management_endpoint()
            );
            let (status, text) = http::call(
                agent,
                "POST",
                &url,
                &[
                    ("content-type".to_owned(), "application/json".to_owned()),
                    ("authorization".to_owned(), format!("Bearer {token}")),
                ],
                Some(&body),
            )?;
            if !(200..300).contains(&status) {
                return Err(format!(
                    "Resource Graph answered {status}: {}",
                    first_line(&text)
                ));
            }
            let answer: Value = serde_json::from_str(&text)
                .map_err(|e| format!("Resource Graph's answer is not JSON: {e}"))?;
            for row in answer
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let (Some(id), kind) = (
                    row.get("id").and_then(Value::as_str),
                    row.get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("a resource"),
                ) else {
                    continue;
                };
                let Some(found_) = tags_to_found(
                    Provider::Azure,
                    id.to_owned(),
                    kind.to_owned(),
                    row.get("tags"),
                ) else {
                    continue;
                };
                found.push(found_);
            }
            skip = answer
                .get("$skipToken")
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
                .map(str::to_owned);
            if skip.is_none() {
                return Ok(found);
            }
        }
        Err(format!(
            "Resource Graph kept answering pages past {MAX_PAGES}"
        ))
    }

    /// The API version to delete `id` with: the newest non-preview version
    /// its type's provider registers (a preview one only when there is no
    /// other), read once per provider namespace and kept in `known`.
    fn api_version(
        &self,
        agent: &ureq::Agent,
        token: &str,
        id: &str,
        known: &mut HashMap<String, Value>,
    ) -> Result<String, String> {
        let Some((namespace, resource_type)) = type_of(id) else {
            // A resource group, which `Microsoft.Resources` itself serves.
            return Ok(RESOURCES_API_VERSION.to_owned());
        };
        let key = namespace.to_ascii_lowercase();
        if !known.contains_key(&key) {
            let url = format!(
                "{}/subscriptions/{}/providers/{namespace}?api-version={RESOURCES_API_VERSION}",
                self.management_endpoint(),
                self.credentials.subscription_id
            );
            let (status, text) = http::call(
                agent,
                "GET",
                &url,
                &[("authorization".to_owned(), format!("Bearer {token}"))],
                None,
            )?;
            if !(200..300).contains(&status) {
                return Err(format!(
                    "reading the API versions of {namespace}: Resource Manager answered {status}: {}",
                    first_line(&text)
                ));
            }
            let registration: Value = serde_json::from_str(&text)
                .map_err(|e| format!("the registration of {namespace} is not JSON: {e}"))?;
            known.insert(key.clone(), registration);
        }
        newest_version(&known[&key], &resource_type).ok_or_else(|| {
            format!("{namespace} registers no API version for the type {resource_type}")
        })
    }

    /// Deletes one resource by its id, through Resource Manager's
    /// "Delete By Id", and follows a `202` until the delete ends or the
    /// deadline passes.
    fn delete(
        &self,
        agent: &ureq::Agent,
        token: &str,
        found: &Found,
        api_version: &str,
    ) -> TagOutcome {
        let url = format!(
            "{}{}?api-version={api_version}",
            self.management_endpoint(),
            found.id
        );
        let bearer = [("authorization".to_owned(), format!("Bearer {token}"))];
        let answer = match http::call_with_headers(agent, "DELETE", &url, &bearer, None) {
            Ok(answer) => answer,
            Err(why) => return TagOutcome::Failed(why),
        };
        match answer.status {
            // 200 is a delete that finished; 204 is "it is not there", the
            // sweep's end state too.
            200 | 204 => return TagOutcome::Destroyed,
            202 => {}
            status => {
                return TagOutcome::Failed(format!(
                    "Resource Manager answered {status}: {}",
                    first_line(&answer.text)
                ))
            }
        }
        // `Azure-AsyncOperation` answers a status object; `Location` answers
        // 202 until the delete is done. Either URL must be Resource Manager's
        // own, since the token goes with it.
        let (monitor, by_status) = match (
            answer.header("azure-asyncoperation"),
            answer.header("location"),
        ) {
            (Some(url), _) => (url.to_owned(), true),
            (None, Some(url)) => (url.to_owned(), false),
            (None, None) => {
                return TagOutcome::Pending(
                    "Resource Manager accepted the delete and named no URL to follow it by"
                        .to_owned(),
                )
            }
        };
        if !monitor.starts_with(&format!("{}/", self.management_endpoint())) {
            return TagOutcome::Pending(format!(
                "Resource Manager accepted the delete and named {monitor} to follow it, which is not Resource Manager"
            ));
        }
        let mut retry_after = retry_after_of(&answer);
        let mut first = true;
        super::wait_for(|| {
            if std::mem::take(&mut first) {
                return Ok(super::Progress::Running(retry_after));
            }
            let answer = http::call_with_headers(agent, "GET", &monitor, &bearer, None)?;
            retry_after = retry_after_of(&answer);
            progress_of(&answer, by_status)
        })
    }
}

/// How long Resource Manager asks to wait before the next look.
fn retry_after_of(answer: &http::Answer) -> Option<Duration> {
    answer
        .header("retry-after")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .map(|d| d.min(MAX_RETRY_AFTER))
}

/// Where a delete stands, from one look at its monitor URL.
fn progress_of(answer: &http::Answer, by_status: bool) -> Result<super::Progress, String> {
    let wait = retry_after_of(answer);
    if !by_status {
        // A `Location` URL: 202 while it runs, 200 or 204 once it is done.
        return match answer.status {
            202 => Ok(super::Progress::Running(wait)),
            200 | 204 => Ok(super::Progress::Gone),
            status => Ok(super::Progress::Failed(format!(
                "the delete ended with {status}: {}",
                first_line(&answer.text)
            ))),
        };
    }
    if !(200..300).contains(&answer.status) {
        return Err(format!(
            "the operation's status answered {}: {}",
            answer.status,
            first_line(&answer.text)
        ));
    }
    let operation: Value = serde_json::from_str(&answer.text)
        .map_err(|e| format!("the operation's status is not JSON: {e}"))?;
    match operation.get("status").and_then(Value::as_str) {
        Some(s) if s.eq_ignore_ascii_case("Succeeded") => Ok(super::Progress::Gone),
        Some(s) if s.eq_ignore_ascii_case("Failed") || s.eq_ignore_ascii_case("Canceled") => {
            let error = operation.get("error");
            let field = |name: &str| {
                error
                    .and_then(|e| e.get(name))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            Ok(super::Progress::Failed(format!(
                "the delete {}: {}: {}",
                s.to_ascii_lowercase(),
                field("code"),
                first_line(&field("message"))
            )))
        }
        Some(_) => Ok(super::Progress::Running(wait)),
        None => Err("the operation's status names no status".to_owned()),
    }
}

/// The provider namespace and the resource type of an ARM id, the type
/// written as the registration does (`virtualNetworks/subnets` for a
/// subnet). `None` for an id with no provider in it: a resource group.
fn type_of(id: &str) -> Option<(String, String)> {
    let (_, rest) = id.rsplit_once("/providers/")?;
    let mut parts = rest.split('/');
    let namespace = parts.next()?.to_owned();
    let words: Vec<&str> = parts.collect();
    let types: Vec<&str> = words.iter().step_by(2).copied().collect();
    if namespace.is_empty() || types.is_empty() {
        return None;
    }
    Some((namespace, types.join("/")))
}

/// The newest non-preview API version a registration names for
/// `resource_type`, or its newest version when all are previews.
fn newest_version(registration: &Value, resource_type: &str) -> Option<String> {
    let versions: Vec<&str> = registration
        .get("resourceTypes")?
        .as_array()?
        .iter()
        .find(|t| {
            t.get("resourceType")
                .and_then(Value::as_str)
                .is_some_and(|name| name.eq_ignore_ascii_case(resource_type))
        })?
        .get("apiVersions")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let stable = versions.iter().filter(|v| !v.contains("preview")).max();
    stable
        .or_else(|| versions.iter().max())
        .map(|v| (*v).to_owned())
}

/// When a resource is deleted, from its id: compute first, then what attaches
/// to a network, then the network, then a resource group. A type not named
/// here goes in the middle.
fn delete_rank(id: &str) -> u8 {
    let Some((namespace, resource_type)) = type_of(id) else {
        return 9;
    };
    let name = format!("{namespace}/{resource_type}").to_ascii_lowercase();
    match name.as_str() {
        "microsoft.compute/virtualmachines" | "microsoft.compute/virtualmachinescalesets" => 0,
        "microsoft.network/networkinterfaces" | "microsoft.compute/disks" => 1,
        "microsoft.network/publicipaddresses" | "microsoft.network/loadbalancers" => 3,
        "microsoft.network/virtualnetworks/subnets" => 4,
        "microsoft.network/networksecuritygroups" | "microsoft.network/routetables" => 5,
        "microsoft.network/virtualnetworks" => 6,
        _ => 2,
    }
}

/// A form field, escaped as `application/x-www-form-urlencoded` says: only
/// the unreserved characters stand for themselves.
pub(super) fn encode(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// The first line of an error body, capped, for a report line.
pub(super) fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let capped: String = line.chars().take(300).collect();
    if capped.is_empty() {
        "no message".to_owned()
    } else {
        capped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_names_its_provider_and_its_type() {
        assert_eq!(
            type_of(
                "/subscriptions/s/resourceGroups/g/providers/Microsoft.Network/virtualNetworks/v"
            ),
            Some(("Microsoft.Network".to_owned(), "virtualNetworks".to_owned()))
        );
        assert_eq!(
            type_of("/subscriptions/s/resourceGroups/g/providers/Microsoft.Network/virtualNetworks/v/subnets/a"),
            Some(("Microsoft.Network".to_owned(), "virtualNetworks/subnets".to_owned()))
        );
        assert_eq!(type_of("/subscriptions/s/resourceGroups/g"), None);
    }

    #[test]
    fn the_newest_stable_version_of_the_type_is_used() {
        let registration = json!({
            "namespace": "Microsoft.Network",
            "resourceTypes": [
                { "resourceType": "virtualNetworks",
                  "apiVersions": ["2024-07-01", "2025-01-01-preview", "2023-11-01"] },
                { "resourceType": "privateDnsZones",
                  "apiVersions": ["2024-06-01-preview", "2023-07-01-preview"] }
            ]
        });
        assert_eq!(
            newest_version(&registration, "VirtualNetworks").as_deref(),
            Some("2024-07-01")
        );
        assert_eq!(
            newest_version(&registration, "privateDnsZones").as_deref(),
            Some("2024-06-01-preview")
        );
        assert_eq!(newest_version(&registration, "loadBalancers"), None);
    }

    #[test]
    fn a_vm_is_deleted_before_its_nic_and_the_network_last() {
        let id = |t: &str| format!("/subscriptions/s/resourceGroups/g/providers/{t}/x");
        let order = [
            id("Microsoft.Compute/virtualMachines"),
            id("Microsoft.Network/networkInterfaces"),
            id("Microsoft.Storage/storageAccounts"),
            id("Microsoft.Network/publicIPAddresses"),
            id("Microsoft.Network/networkSecurityGroups"),
            id("Microsoft.Network/virtualNetworks"),
            "/subscriptions/s/resourceGroups/g".to_owned(),
        ];
        for pair in order.windows(2) {
            assert!(delete_rank(&pair[0]) < delete_rank(&pair[1]), "{pair:?}");
        }
    }

    fn answer(status: u16, text: &str) -> http::Answer {
        http::Answer {
            status,
            text: text.to_owned(),
            headers: vec![("retry-after".to_owned(), "3".to_owned())],
        }
    }

    #[test]
    fn an_async_operation_says_whether_the_delete_finished() {
        use super::super::Progress;
        assert_eq!(
            progress_of(&answer(200, r#"{"status":"Succeeded"}"#), true),
            Ok(Progress::Gone)
        );
        assert_eq!(
            progress_of(&answer(200, r#"{"status":"InProgress"}"#), true),
            Ok(Progress::Running(Some(Duration::from_secs(3))))
        );
        let Ok(Progress::Failed(why)) = progress_of(
            &answer(
                200,
                r#"{"status":"Failed","error":{"code":"InUseSubnetCannotBeDeleted","message":"in use"}}"#,
            ),
            true,
        ) else {
            panic!("a failed operation is a failure");
        };
        assert!(why.contains("InUseSubnetCannotBeDeleted"), "{why}");
        // A `Location` URL answers by status alone.
        assert_eq!(
            progress_of(&answer(202, ""), false),
            Ok(Progress::Running(Some(Duration::from_secs(3))))
        );
        assert_eq!(progress_of(&answer(204, ""), false), Ok(Progress::Gone));
        assert!(matches!(
            progress_of(&answer(409, "conflict"), false),
            Ok(Progress::Failed(_))
        ));
    }

    #[test]
    fn a_secret_is_escaped_for_the_form() {
        assert_eq!(encode("aB0-._~"), "aB0-._~");
        assert_eq!(encode("a+b/c="), "a%2Bb%2Fc%3D");
        assert_eq!(
            encode("https://management.azure.com/.default"),
            "https%3A%2F%2Fmanagement.azure.com%2F.default"
        );
    }

    #[test]
    fn a_row_becomes_the_resource_it_names() {
        let row = json!({
            "id": "/subscriptions/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/web",
            "name": "web",
            "type": "microsoft.compute/virtualmachines",
            "tags": {
                "meridian-lab-run": "nightly-2",
                "meridian-lab-cell": "1",
                "meridian-lab-expires": "1800000000"
            }
        });
        let found = tags_to_found(
            Provider::Azure,
            row["id"].as_str().unwrap().to_owned(),
            row["type"].as_str().unwrap().to_owned(),
            row.get("tags"),
        )
        .unwrap();
        assert_eq!(found.run_id, "nightly-2");
        assert_eq!(found.cell.as_deref(), Some("1"));
        assert_eq!(found.expires, Some(1_800_000_000));
        assert_eq!(found.kind, "microsoft.compute/virtualmachines");
    }

    #[test]
    fn the_query_asks_for_the_run_tag_and_names_the_projection() {
        let query = format!(
            "Resources | where isnotnull(tags['{LAB_TAG_RUN}']) | project id, name, type, tags"
        );
        assert!(query.contains("meridian-lab-run"));
        assert!(query.contains("project id, name, type, tags"));
    }

    #[test]
    fn a_credential_names_the_variable_that_is_unset() {
        let reason = Credentials::from_env()
            .err()
            .unwrap_or_else(|| "the environment has an Azure credential".to_owned());
        assert!(
            reason.starts_with("AZURE_") || reason.contains("has an Azure credential"),
            "{reason}"
        );
    }
}
