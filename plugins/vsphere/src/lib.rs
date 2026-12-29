//! Compiles a Meridian infrastructure document for VMware vSphere and runs
//! it with `tofu`, through the hashicorp/vsphere provider.
//!
//! # What a document looks like to this target
//!
//! A resource's `type` is the provider's own type without its `vsphere_`
//! prefix, and its `params` are that type's arguments, as the provider
//! documents them:
//!
//! | `type` | Becomes |
//! |---|---|
//! | `virtual_machine`, `folder`, `tag`, any provider type | `vsphere_<type>`, a `resource` block named by the resource's id |
//! | `data.<type>` | `data.vsphere_<type>`, a data source, such as `data.datacenter` |
//! | `provider`, `variable`, `local`, `module`, `backend`, `encryption` | as on the `opentofu` target |
//!
//! Everything else is the `opentofu` target's: the configuration, its
//! references, `dependsOn`, outputs, secrets, `adopt` by import, the saved
//! plan and destroy. This crate maps the types, writes the provider block
//! and refuses what vSphere cannot take; it compiles and runs through
//! [`meridian_target_opentofu`].
//!
//! # Where the document is applied
//!
//! `spec.endpoint` of type `vcenter` names the vCenter Server and the
//! credential it is reached as (decision 0078):
//!
//! - `server` becomes the provider's `vsphere_server`, in the compiled
//!   configuration, where a reviewer sees it;
//! - the credential is a `usernamePassword` with `allowPassword: true`,
//!   since the provider logs in with a password only. Its user (as
//!   `user@domain` when a domain is given) and its password reach `tofu` as
//!   `VSPHERE_USER` and `VSPHERE_PASSWORD`, in the tool's environment and
//!   never in a file or on a command line (decision 0029).
//!
//! A document without an endpoint is applied as whatever the provider finds
//! in the environment (`VSPHERE_SERVER`, `VSPHERE_USER`, `VSPHERE_PASSWORD`).

// A refusal carries its position and resource by value, as the SDK's does.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;

use meridian_sdk::rules::{self, Rule};
use meridian_sdk::{
    Capabilities, Category, CloudHandover, CompileError, Credential, Data, Emitted, Emitter,
    HeldCredential, Position, Resource, ResourceGraph, RunError, Value, Warning,
};
use meridian_target_opentofu::{OpenTofu, OpenTofuRunner};

pub use meridian_target_opentofu::CONFIG_PATH;

/// The target name a document selects with `spec.target`.
pub const NAME: &str = "vsphere";

/// The prefix every type of the provider has, which a document leaves out.
pub const TYPE_PREFIX: &str = "vsphere_";

/// The provider, as `required_providers` names it.
pub const PROVIDER_SOURCE: &str = "hashicorp/vsphere";

/// The endpoint type this target is applied to.
pub const ENDPOINT_TYPE: &str = "vcenter";

/// The credential type a vCenter takes.
pub const CREDENTIAL_TYPE: &str = "usernamePassword";

/// The variables the provider reads its login from.
pub const USER_VARIABLE: &str = "VSPHERE_USER";
pub const PASSWORD_VARIABLE: &str = "VSPHERE_PASSWORD";

/// The provider argument the endpoint's server is written to.
pub const SERVER_ARGUMENT: &str = "vsphere_server";

/// The warning every compile carries until the target has run against a
/// real vCenter: its tests run against vcsim, VMware's simulator, only.
pub const EXPERIMENTAL: &str = "experimental: tested against VMware's vCenter simulator (vcsim) only, not yet against a real vCenter; review the plan before you apply it";

/// The id the provider block is given when the document declares none.
const PROVIDER_ID: &str = "vsphere_provider";

/// The types of Meridian's own that are not the provider's, and so keep
/// their name.
const MERIDIAN_TYPES: &[&str] = &[
    "backend",
    "encryption",
    "local",
    "module",
    "provider",
    "variable",
];

/// A refusal of one resource, stamped with this target.
fn refuse(r: &Resource, rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        ..CompileError::for_resource(r, rule, msg)
    }
}

/// A refusal of the whole document.
fn refuse_document(rule: &Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        resource: String::new(),
        rule: rule.name.to_owned(),
        hint: rule.hint.to_owned(),
        msg,
        pos: Position::default(),
    }
}

/// Why a credential cannot reach a vCenter, if it cannot.
pub fn check_credential(credential: &Credential) -> Result<(), String> {
    if credential.kind != CREDENTIAL_TYPE {
        return Err(format!(
            "the hashicorp/vsphere provider logs in to a vCenter with a user and a \
             password, as a {CREDENTIAL_TYPE} credential, not {}",
            credential.kind
        ));
    }
    Ok(())
}

/// The vCenter login prepared for `tofu`: the user and the password in the
/// variables the provider reads, the password from protected memory.
pub fn handover(credential: Option<&HeldCredential>) -> Result<Option<CloudHandover>, RunError> {
    let Some(credential) = credential else {
        return Ok(None);
    };
    check_credential(&credential.declared)
        .map_err(|msg| RunError::new(format!("the credential {:?}: {msg}", credential.name())))?;
    let mut plain = Vec::new();
    if let Some(user) = credential.text("user") {
        plain.push((
            USER_VARIABLE.to_owned(),
            login(user, credential.text("domain")),
        ));
    }
    CloudHandover::with_variables(credential, plain, &[("password", PASSWORD_VARIABLE)]).map(Some)
}

/// The user as vCenter's single sign-on reads it: `user@domain` when the
/// credential names a domain and the user does not already carry one.
pub fn login(user: &str, domain: Option<&str>) -> String {
    match domain.filter(|d| !d.is_empty()) {
        Some(domain) if !user.contains(['@', '\\']) => format!("{user}@{domain}"),
        _ => user.to_owned(),
    }
}

/// Runs a compiled configuration with `tofu`, told the vCenter login.
///
/// It is the `opentofu` target's runner, configured by the same settings
/// (`MERIDIAN_TOFU`, `MERIDIAN_TOFU_ARGS`), with the credential handed over
/// as the vSphere provider reads it.
pub struct VSphereRunner;

impl VSphereRunner {
    /// The runner as the environment configures it.
    #[allow(clippy::new_ret_no_self)]
    pub fn from_env() -> OpenTofuRunner {
        OpenTofuRunner {
            handover,
            ..OpenTofuRunner::from_env()
        }
    }
}

/// Refuses a credential or an endpoint this target cannot be applied to.
fn check_endpoint(graph: &ResourceGraph) -> Result<(), CompileError> {
    let rule = &rules::UNSUPPORTED_CREDENTIAL;
    match (&graph.endpoint, &graph.credential) {
        (Some(endpoint), _) if endpoint.r#type != ENDPOINT_TYPE => Err(refuse_document(
            rule,
            format!(
                "target {NAME:?} is applied to a vCenter Server (spec.endpoint.type: \
                 {ENDPOINT_TYPE}), not a {}",
                endpoint.r#type
            ),
        )),
        (None, Some(credential)) => Err(refuse_document(
            rule,
            format!(
                "the credential {:?} is named for a cloud, a cluster or a host; target \
                 {NAME:?} is reached through spec.endpoint of type {ENDPOINT_TYPE}, with its \
                 server and a {CREDENTIAL_TYPE} credential",
                credential.name
            ),
        )),
        (_, Some(credential)) => check_credential(credential).map_err(|msg| {
            refuse_document(rule, format!("the credential {:?}: {msg}", credential.name))
        }),
        _ => Ok(()),
    }
}

/// The provider's type for a resource's `type`, or a refusal.
fn provider_type(r: &Resource) -> Result<String, CompileError> {
    let t = r.r#type.as_str();
    if MERIDIAN_TYPES.contains(&t) {
        return Ok(t.to_owned());
    }
    if meridian_sdk::infra::is_common_type(t) {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_RESOURCE_TYPE,
            format!(
                "the common type {t:?} is not mapped to vSphere yet (issue 151); write the \
                 provider's own type, such as virtual_machine"
            ),
        ));
    }
    let (prefix, inner) = match ["data.", "ephemeral."]
        .into_iter()
        .find_map(|p| t.strip_prefix(p).map(|inner| (p, inner)))
    {
        Some(found) => found,
        None => ("", t),
    };
    if let Some(bare) = inner.strip_prefix(TYPE_PREFIX) {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_RESOURCE_TYPE,
            format!(
                "a type on target {NAME:?} is written without the provider's prefix: \
                 {prefix}{bare}, not {t}"
            ),
        ));
    }
    if inner.is_empty() || inner.contains('.') {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_RESOURCE_TYPE,
            format!(
                "{t:?} is not a type of the vSphere provider: write the provider's type \
                 without {TYPE_PREFIX}, such as virtual_machine or data.datacenter"
            ),
        ));
    }
    Ok(format!("{prefix}{TYPE_PREFIX}{inner}"))
}

/// The name a provider resource configures: its `name` param, or its id.
fn provider_name(r: &Resource) -> &str {
    match r.params.get("name") {
        Some(Value::String(name)) => name,
        _ => &r.id,
    }
}

/// The graph as the `opentofu` target compiles it: the provider's types,
/// the vSphere provider configured with the endpoint's server, and no
/// credential, which this target checks and hands over itself.
fn lowered(graph: &ResourceGraph) -> Result<ResourceGraph, CompileError> {
    let mut out = graph.clone();
    out.credential = None;
    out.endpoint = None;
    for r in &mut out.resources {
        r.r#type = provider_type(r)?;
    }
    let server = graph.endpoint.as_ref().map(|e| e.server.as_str());
    let providers: Vec<usize> = out
        .resources
        .iter()
        .enumerate()
        .filter(|(_, r)| r.r#type == "provider" && provider_name(r) == "vsphere")
        .map(|(i, _)| i)
        .collect();
    if providers.is_empty() {
        if out.resources.iter().any(|r| r.id == PROVIDER_ID) {
            return Err(refuse_document(
                &rules::INVALID_PARAM,
                format!(
                    "the id {PROVIDER_ID:?} is the one target {NAME:?} gives the provider \
                     block; give the resource another id, or declare the provider yourself \
                     as a provider resource named vsphere"
                ),
            ));
        }
        let mut params = BTreeMap::from([
            ("name".to_owned(), Value::from("vsphere")),
            ("source".to_owned(), Value::from(PROVIDER_SOURCE)),
        ]);
        if let Some(server) = server {
            params.insert(SERVER_ARGUMENT.to_owned(), Value::from(server));
        }
        // First, so the configuration reads provider then resources.
        out.resources.insert(
            0,
            Resource {
                id: PROVIDER_ID.to_owned(),
                r#type: "provider".to_owned(),
                params,
                ..Resource::default()
            },
        );
        return Ok(out);
    }
    let sourced = providers
        .iter()
        .any(|&i| out.resources[i].params.contains_key("source"));
    for (n, &i) in providers.iter().enumerate() {
        let r = &mut out.resources[i];
        if n == 0 && !sourced {
            r.params
                .insert("source".to_owned(), Value::from(PROVIDER_SOURCE));
        }
        let Some(server) = server else {
            continue;
        };
        match r.params.get(SERVER_ARGUMENT) {
            None => {
                r.params
                    .insert(SERVER_ARGUMENT.to_owned(), Value::from(server));
            }
            Some(Value::String(own)) if own == server => {}
            Some(_) => {
                return Err(refuse(
                    r,
                    &rules::INVALID_PARAM,
                    format!(
                        "{SERVER_ARGUMENT} is spec.endpoint.server ({server}) on target \
                         {NAME:?}; leave it out of the provider, so the document names its \
                         vCenter once"
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// Restamps a refusal the `opentofu` stages made as this target's.
fn ours(mut e: CompileError) -> CompileError {
    e.target = NAME.to_owned();
    e
}

/// The vSphere emitter.
pub struct VSphere;

impl Emitter for VSphere {
    fn name(&self) -> &str {
        NAME
    }

    fn supported_resource_types(&self) -> Vec<String> {
        [
            "<type>",
            "backend",
            "data.<type>",
            "encryption",
            "local",
            "module",
            "provider",
            "variable",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    /// The `opentofu` target's, but reached through an on-premises endpoint
    /// and not a cloud one.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            cloud_credentials: false,
            onprem_credentials: true,
            cluster_credentials: false,
            ..OpenTofu.capabilities()
        }
    }

    fn category(&self) -> Category {
        Category::InfrastructureAsCode
    }

    fn emit(&self, graph: &ResourceGraph, data: &Data) -> Result<Emitted, CompileError> {
        check_endpoint(graph)?;
        let lowered = lowered(graph)?;
        let mut emitted = OpenTofu.emit(&lowered, data).map_err(ours)?;
        for warning in &mut emitted.warnings {
            warning.target = NAME.to_owned();
        }
        emitted.warnings.insert(
            0,
            Warning {
                target: NAME.to_owned(),
                resource: String::new(),
                msg: EXPERIMENTAL.to_owned(),
            },
        );
        Ok(emitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_is_the_providers_without_its_prefix() {
        let r = |t: &str| Resource {
            id: "x".into(),
            r#type: t.into(),
            ..Resource::default()
        };
        assert_eq!(
            provider_type(&r("virtual_machine")).unwrap(),
            "vsphere_virtual_machine"
        );
        assert_eq!(
            provider_type(&r("data.datacenter")).unwrap(),
            "data.vsphere_datacenter"
        );
        assert_eq!(provider_type(&r("provider")).unwrap(), "provider");
        let prefixed = provider_type(&r("data.vsphere_datacenter")).unwrap_err();
        assert!(prefixed
            .msg
            .contains("data.datacenter, not data.vsphere_datacenter"));
        assert!(provider_type(&r("vm"))
            .unwrap_err()
            .msg
            .contains("issue 151"));
        assert!(provider_type(&r("data.")).is_err());
    }

    #[test]
    fn a_domain_joins_the_user_unless_the_user_has_one() {
        assert_eq!(login("svc", Some("vsphere.local")), "svc@vsphere.local");
        assert_eq!(login("svc@corp", Some("vsphere.local")), "svc@corp");
        assert_eq!(login("CORP\\svc", Some("vsphere.local")), "CORP\\svc");
        assert_eq!(login("svc", None), "svc");
        assert_eq!(login("svc", Some("")), "svc");
    }
}
