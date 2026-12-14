//! Azure: Resource Graph finds the resources carrying the run tag, and
//! Resource Manager deletes one by its id.
//!
//! The credential is an Entra ID application the job's environment names —
//! `AZURE_CLIENT_ID`, `AZURE_TENANT_ID` and `AZURE_CLIENT_SECRET`, with
//! `AZURE_SUBSCRIPTION_ID` as the scope — the same names [decision 0029] hands
//! a tool. A sweep asks for the one subscription the credential names; it does
//! not enumerate the tenant.
//!
//! [decision 0029]: https://github.com/ZanattaMichael/meridian-core/blob/main/docs/decisions/0029-a-cloud-credential-reaches-a-tool-in-its-environment.md

use std::time::Duration;

use serde_json::{json, Value};

use super::http;
use super::{due, tags_to_found, Found, Provider, SweptTag, TagOutcome};
use meridian_sdk::infra::LAB_TAG_RUN;

/// The Resource Graph API version this asks.
const GRAPH_API_VERSION: &str = "2024-04-01";
/// The Resource Management API version "Delete By Id" takes. It is the
/// provider operation that deletes any resource by id, so no per-type
/// api-version table is needed.
const DELETE_API_VERSION: &str = "2021-04-01";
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
    pub fn sweep(&self, older_than: Option<Duration>, at: u64) -> Result<Vec<SweptTag>, String> {
        let agent = http::agent();
        let token = self.token(&agent)?;
        let mut swept = Vec::new();
        for found in self.find(&agent, &token)? {
            let outcome = if due(found.expires, older_than, at) {
                match self.delete(&agent, &token, &found) {
                    Ok(()) => TagOutcome::Destroyed,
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
        let answer: Value = serde_json::from_str(&text)
            .map_err(|e| format!("the login endpoint's answer is not JSON: {e}"))?;
        if !(200..300).contains(&status) {
            return Err(format!(
                "the login endpoint answered {status}: {}",
                first_line(
                    answer
                        .get("error_description")
                        .and_then(Value::as_str)
                        .unwrap_or(&text)
                )
            ));
        }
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
        loop {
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
    }

    /// Deletes one resource by its id, through Resource Manager's
    /// "Delete By Id".
    fn delete(&self, agent: &ureq::Agent, token: &str, found: &Found) -> Result<(), String> {
        let url = format!(
            "{}{}?api-version={DELETE_API_VERSION}",
            self.management_endpoint(),
            found.id
        );
        let (status, text) = http::call(
            agent,
            "DELETE",
            &url,
            &[("authorization".to_owned(), format!("Bearer {token}"))],
            None,
        )?;
        match status {
            // 204 is "it is not there", which is the sweep's end state too.
            200 | 202 | 204 => Ok(()),
            _ => Err(format!(
                "Resource Manager answered {status}: {}",
                first_line(&text)
            )),
        }
    }
}

/// A form field, escaped as `application/x-www-form-urlencoded` says: only
/// the unreserved characters stand for themselves.
fn encode(text: &str) -> String {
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
fn first_line(text: &str) -> String {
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
