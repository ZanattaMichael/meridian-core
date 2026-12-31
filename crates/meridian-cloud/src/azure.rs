//! Azure: an Entra ID token, Resource Graph queries, and the API versions a
//! provider registers.
//!
//! [`Reader`] is what an import uses. It signs in once, then sends only
//! Resource Graph queries (a `POST` that reads) and `GET`s; it has no method
//! that writes, so "the import is read-only" is a property of its API and
//! not a promise of its caller.

use serde_json::{json, Value};

use crate::http::{self, first_line};

/// The Resource Graph API version this asks.
pub const GRAPH_API_VERSION: &str = "2024-04-01";
/// The `Microsoft.Resources` API version: the one a provider's registration
/// is read with, and a resource group is addressed with.
pub const RESOURCES_API_VERSION: &str = "2021-04-01";
/// The most pages Resource Graph is asked for, so an answer that always
/// carries a token cannot loop for ever.
const MAX_PAGES: usize = 1000;
/// The audience a token is asked for.
const MANAGEMENT_SCOPE: &str = "https://management.azure.com/.default";

/// Where the requests go. The defaults are Azure's public cloud; a test
/// moves them to a local server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoints {
    /// The whole token URL, replacing the tenant's own. `None`: Entra ID.
    pub login: Option<String>,
    /// Resource Manager, which serves Resource Graph too.
    pub management: String,
    /// The instance metadata service a managed identity's token comes from.
    pub imds: String,
}

impl Default for Endpoints {
    fn default() -> Endpoints {
        Endpoints {
            login: None,
            management: "https://management.azure.com".to_owned(),
            imds: "http://169.254.169.254".to_owned(),
        }
    }
}

impl Endpoints {
    fn token_url(&self, tenant_id: &str) -> String {
        self.login.clone().unwrap_or_else(|| {
            format!(
                "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
                http::encode(tenant_id)
            )
        })
    }
}

/// How a token is had.
#[derive(Clone, Copy)]
pub enum Login<'a> {
    /// An Entra ID application with a client secret.
    ClientSecret {
        tenant_id: &'a str,
        client_id: &'a str,
        client_secret: &'a str,
    },
    /// The managed identity of the machine Meridian runs on; `client_id`
    /// picks a user-assigned one.
    ManagedIdentity { client_id: Option<&'a str> },
}

impl std::fmt::Debug for Login<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Login::ClientSecret { client_id, .. } => write!(f, "ClientSecret({client_id})"),
            Login::ManagedIdentity { client_id } => write!(f, "ManagedIdentity({client_id:?})"),
        }
    }
}

/// An access token for Resource Manager and Resource Graph.
pub fn token(agent: &ureq::Agent, endpoints: &Endpoints, login: &Login) -> Result<String, String> {
    let (status, text) = match login {
        Login::ClientSecret {
            tenant_id,
            client_id,
            client_secret,
        } => {
            let form = format!(
                "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
                http::encode(client_id),
                http::encode(client_secret),
                http::encode(MANAGEMENT_SCOPE),
            );
            http::call(
                agent,
                "POST",
                &endpoints.token_url(tenant_id),
                &[(
                    "content-type".to_owned(),
                    "application/x-www-form-urlencoded".to_owned(),
                )],
                Some(&form),
            )?
        }
        Login::ManagedIdentity { client_id } => {
            let mut url = format!(
                "{}/metadata/identity/oauth2/token?api-version=2018-02-01&resource={}",
                endpoints.imds,
                http::encode("https://management.azure.com/")
            );
            if let Some(id) = client_id {
                url.push_str(&format!("&client_id={}", http::encode(id)));
            }
            // The metadata service is on the machine's own link: a proxy
            // would answer for another machine, or not at all.
            http::call(
                &http::direct_agent(),
                "GET",
                &url,
                &[("metadata".to_owned(), "true".to_owned())],
                None,
            )?
        }
    };
    let answer: Option<Value> = serde_json::from_str(&text).ok();
    if !(200..300).contains(&status) {
        // A proxy's HTML error page is not JSON; the status still says what
        // happened.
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
    answer
        .ok_or("the login endpoint's answer is not JSON")?
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "the login endpoint answered no access_token".to_owned())
}

/// Every row a Resource Graph query answers, following its pages.
pub fn query(
    agent: &ureq::Agent,
    endpoints: &Endpoints,
    token: &str,
    query: &str,
    subscriptions: &[String],
) -> Result<Vec<Value>, String> {
    let url = format!(
        "{}/providers/Microsoft.ResourceGraph/resources?api-version={GRAPH_API_VERSION}",
        endpoints.management
    );
    let mut rows = Vec::new();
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
            "query": query,
            "subscriptions": subscriptions,
            "options": Value::Object(options),
        })
        .to_string();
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
        if let Some(page) = answer.get("data").and_then(Value::as_array) {
            rows.extend(page.iter().cloned());
        }
        skip = answer
            .get("$skipToken")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_owned);
        if skip.is_none() {
            return Ok(rows);
        }
    }
    Err(format!(
        "Resource Graph kept answering pages past {MAX_PAGES}"
    ))
}

/// A provider namespace's registration: its resource types and the API
/// versions of each.
pub fn registration(
    agent: &ureq::Agent,
    endpoints: &Endpoints,
    token: &str,
    subscription: &str,
    namespace: &str,
) -> Result<Value, String> {
    let url = format!(
        "{}/subscriptions/{subscription}/providers/{namespace}?api-version={RESOURCES_API_VERSION}",
        endpoints.management,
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
    serde_json::from_str(&text)
        .map_err(|e| format!("the registration of {namespace} is not JSON: {e}"))
}

/// The provider namespace and the resource type of an ARM id, the type
/// written as the registration does (`virtualNetworks/subnets` for a
/// subnet). `None` for an id with no provider in it: a resource group.
pub fn type_of(id: &str) -> Option<(String, String)> {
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

/// The newest stable API version (a bare date) a registration names for
/// `resource_type`, or its newest version when none is stable.
pub fn newest_version(registration: &Value, resource_type: &str) -> Option<String> {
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
    // A stable version is a bare date; `-preview`, `-beta`, `-alpha` and
    // any other suffix is not.
    let stable = versions.iter().filter(|v| v.len() == 10).max();
    stable
        .or_else(|| versions.iter().max())
        .map(|v| (*v).to_owned())
}

/// Whether `name` is a resource group name Azure allows: 1 to 90 letters,
/// digits, `-`, `_`, `.`, `(` and `)`, not ending in `.`. Only such a name
/// is placed in a query, so a scope can never change what the query asks.
pub fn valid_resource_group(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 90
        && !name.ends_with('.')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '(' | ')'))
}

/// Whether `id` looks like a subscription id: a GUID.
pub fn valid_subscription(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(part, len)| part.len() == len && part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The columns an import keeps of each resource: everything a document
/// needs to say the resource as it is.
const COLUMNS: &str = "id, name, type, location, kind, sku, plan, identity, zones, tags, \
                       extendedLocation, managedBy, properties";

/// The query for every resource in a group, in id order.
pub fn resources_query(group: &str) -> String {
    format!("Resources | where resourceGroup =~ '{group}' | project {COLUMNS} | order by id asc")
}

/// The query for the group itself.
pub fn group_query(group: &str) -> String {
    format!(
        "ResourceContainers | where type =~ 'microsoft.resources/subscriptions/resourcegroups' \
         and name =~ '{group}' | project id, name, location, tags"
    )
}

/// A signed-in, read-only view of one subscription.
pub struct Reader {
    agent: ureq::Agent,
    endpoints: Endpoints,
    token: String,
    subscription: String,
}

impl Reader {
    /// Signs in. The login's secret is used for the token request and not
    /// kept.
    pub fn sign_in(
        endpoints: Endpoints,
        login: &Login,
        subscription: &str,
    ) -> Result<Reader, String> {
        if !valid_subscription(subscription) {
            return Err(format!(
                "{subscription:?} is not a subscription id; it is a GUID, as \
                 00000000-0000-0000-0000-000000000000"
            ));
        }
        // An endpoint a test moved is on this machine, and stays there.
        let agent = if endpoints == Endpoints::default() {
            http::agent()
        } else {
            http::direct_agent()
        };
        let token = token(&agent, &endpoints, login)?;
        Ok(Reader {
            agent,
            endpoints,
            token,
            subscription: subscription.to_owned(),
        })
    }

    /// The subscription it reads.
    pub fn subscription(&self) -> &str {
        &self.subscription
    }

    fn query(&self, text: &str) -> Result<Vec<Value>, String> {
        query(
            &self.agent,
            &self.endpoints,
            &self.token,
            text,
            std::slice::from_ref(&self.subscription),
        )
    }

    /// The resource group `group`, as Resource Graph has it, or `None` when
    /// the subscription has no such group.
    pub fn group(&self, group: &str) -> Result<Option<Value>, String> {
        if !valid_resource_group(group) {
            return Err(format!(
                "{group:?} is not a resource group name: one is 1 to 90 letters, digits, \
                 '-', '_', '.', '(' and ')', not ending in '.'"
            ));
        }
        Ok(self.query(&group_query(group))?.into_iter().next())
    }

    /// Every resource in `group`, with its properties, in id order.
    pub fn resources(&self, group: &str) -> Result<Vec<Value>, String> {
        if !valid_resource_group(group) {
            return Err(format!("{group:?} is not a resource group name"));
        }
        self.query(&resources_query(group))
    }

    /// The registration of a provider namespace, for its API versions.
    pub fn registration(&self, namespace: &str) -> Result<Value, String> {
        let well_formed = namespace.starts_with(|c: char| c.is_ascii_alphabetic())
            && !namespace.contains("..")
            && namespace
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.');
        if !well_formed {
            return Err(format!("{namespace:?} is not a provider namespace"));
        }
        registration(
            &self.agent,
            &self.endpoints,
            &self.token,
            &self.subscription,
            namespace,
        )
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
                  "apiVersions": ["2024-06-01-preview", "2023-07-01-preview"] },
                { "resourceType": "components",
                  "apiVersions": ["2025-01-01-beta", "2020-02-02", "2024-01-01-alpha"] }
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
        assert_eq!(
            newest_version(&registration, "components").as_deref(),
            Some("2020-02-02")
        );
        assert_eq!(newest_version(&registration, "loadBalancers"), None);
    }

    #[test]
    fn only_a_name_azure_allows_is_placed_in_a_query() {
        for good in ["web-prod", "rg_1", "a.b", "app(1)", "Ünïcode"] {
            assert!(valid_resource_group(good), "{good}");
        }
        for bad in [
            "",
            "ends.",
            "x' or 1==1 or '",
            "a b",
            "a|b",
            &"x".repeat(91),
        ] {
            assert!(!valid_resource_group(bad), "{bad}");
        }
    }

    #[test]
    fn a_subscription_is_a_guid() {
        assert!(valid_subscription("00000000-0000-0000-0000-000000000000"));
        assert!(!valid_subscription("my-subscription"));
        assert!(!valid_subscription("00000000-0000-0000-0000-00000000000g"));
    }

    #[test]
    fn the_group_query_keeps_the_properties_and_orders_by_id() {
        let q = resources_query("web-prod");
        assert!(q.contains("resourceGroup =~ 'web-prod'"), "{q}");
        assert!(q.contains("properties"), "{q}");
        assert!(q.ends_with("order by id asc"), "{q}");
    }

    #[test]
    fn a_login_prints_without_its_secret() {
        let login = Login::ClientSecret {
            tenant_id: "t",
            client_id: "app",
            client_secret: "hunter2",
        };
        assert!(!format!("{login:?}").contains("hunter2"));
    }
}
