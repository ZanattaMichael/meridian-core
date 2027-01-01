//! `meridian import --from-cloud`: what exists in a cloud in, a document
//! that adopts it out (decision 0117).
//!
//! The cloud is read by Meridian itself, through `meridian-cloud`'s
//! read-only reader, with a credential the project declares in
//! `meridian.yaml`. Nothing is created, changed or deleted in the cloud, and
//! no plugin is run: the document is written for the `bicep` target and
//! checked as `meridian validate` would.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use clap::ValueEnum;
use meridian_cloud::azure::{self, Endpoints, Login, Reader};
use meridian_import::azure::{arm_parts, azure_group, version_key, AzureGroup};
use meridian_secret::{Credential, CredentialDeclaration};

use crate::{import, Failure};

/// The clouds `--from-cloud` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Cloud {
    /// Amazon Web Services: not read yet
    Aws,
    /// Microsoft Azure: a resource group, through Resource Graph
    Azure,
    /// Google Cloud: not read yet
    Gcp,
}

/// The tests point the reader at a local server with these; each replaces
/// the endpoint it names, and only a loopback address is taken.
const LOGIN_ENDPOINT: &str = "MERIDIAN_CLOUD_AZURE_LOGIN_ENDPOINT";
const MANAGEMENT_ENDPOINT: &str = "MERIDIAN_CLOUD_AZURE_MANAGEMENT_ENDPOINT";
const IMDS_ENDPOINT: &str = "MERIDIAN_CLOUD_AZURE_IMDS_ENDPOINT";

pub(crate) struct Request<'a> {
    pub cloud: Cloud,
    pub scope: &'a str,
    pub credential: Option<&'a str>,
    /// Where the documents go, and how strictly: `paths` and `from` unused.
    pub write: import::Request<'a>,
}

pub(crate) fn run(request: &Request) -> Result<(), Failure> {
    let kind = match request.cloud {
        Cloud::Azure => "azure",
        Cloud::Aws | Cloud::Gcp => {
            return Err(Failure::Message(format!(
                "--from-cloud {} is not built yet: Azure is the first cloud read (issue 443), \
                 and Google Cloud and AWS follow",
                match request.cloud {
                    Cloud::Aws => "aws",
                    _ => "gcp",
                }
            )))
        }
    };
    let declared = project_credentials()?;
    let credential = choose(&declared, kind, request.credential)?;
    let credential = meridian_secret::resolve_credential(&declared, &credential.name)
        .map_err(|e| Failure::Message(format!("the credential {}: {e}", credential.name)))?;
    let reader = sign_in(&credential)?;
    let group = request.scope;
    let label = format!(
        "azure:subscriptions/{}/resourceGroups/{group}",
        reader.subscription()
    );
    let failed = |why: String| Failure::Message(format!("reading {label}: {why}"));

    if reader.group(group).map_err(failed)?.is_none() {
        return Err(Failure::Message(format!(
            "the subscription {} has no resource group {group}, or the credential {} cannot \
             read it",
            reader.subscription(),
            credential.name
        )));
    }
    let rows = reader.resources(group).map_err(failed)?;
    let versions = versions(&reader, &rows).map_err(failed)?;
    let name = request
        .write
        .name
        .map(str::to_owned)
        .unwrap_or_else(|| meridian_import::slug(group, '-'));
    let imported = azure_group(&AzureGroup {
        name: &name,
        group,
        rows: &rows,
        versions: &versions,
    });
    import::finish(
        &imported,
        &label,
        "from Azure Resource Graph",
        &request.write,
    )
}

/// The credentials `meridian.yaml` in the current directory declares; none
/// without one.
fn project_credentials() -> Result<Vec<CredentialDeclaration>, Failure> {
    let dir = Path::new(".");
    if !dir.join(meridian_module::MANIFEST_FILE).is_file() {
        return Ok(Vec::new());
    }
    meridian_module::Manifest::load(dir)
        .map(|manifest| manifest.credentials)
        .map_err(|e| Failure::Message(e.to_string()))
}

/// The credential to read with: the one named, which must be of the cloud's
/// type, or the only one of that type.
fn choose<'a>(
    declared: &'a [CredentialDeclaration],
    kind: &str,
    named: Option<&str>,
) -> Result<&'a CredentialDeclaration, Failure> {
    let of_kind: Vec<&CredentialDeclaration> = declared.iter().filter(|c| c.kind == kind).collect();
    let hint = || {
        format!(
            "declare one under spec.credentials in {} with type: {kind}; the secret comes from \
             a provider, never the command line",
            meridian_module::MANIFEST_FILE
        )
    };
    match named {
        Some(name) => match declared.iter().find(|c| c.name == name) {
            None => Err(Failure::Message(format!(
                "no credential named {name} is declared; {}",
                hint()
            ))),
            Some(c) if c.kind != kind => Err(Failure::Message(format!(
                "the credential {name} is a {} credential, and --from-cloud {kind} reads with \
                 an {kind} credential",
                c.kind
            ))),
            Some(c) => Ok(c),
        },
        None => match of_kind.as_slice() {
            [one] => Ok(one),
            [] => Err(Failure::Message(format!(
                "there is no {kind} credential to read the cloud with; {}",
                hint()
            ))),
            many => Err(Failure::Message(format!(
                "more than one {kind} credential is declared ({}); say which with --credential",
                many.iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        },
    }
}

/// An endpoint a test moved: only to this machine, so a variable set in a
/// job cannot send the client secret anywhere else.
fn endpoint(name: &str) -> Result<Option<String>, Failure> {
    let Some(url) = std::env::var(name).ok().filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if loopback(&url) {
        Ok(Some(url))
    } else {
        Err(Failure::Message(format!(
            "{name} moves an Azure endpoint for tests and may name only this machine \
             (127.0.0.1, localhost or [::1]); it names {url:?}, so nothing was sent"
        )))
    }
}

/// Whether `url`'s host is this machine.
fn loopback(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme, "http" | "https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Signs in to Azure with the credential, before any listing is asked for.
fn sign_in(credential: &Credential) -> Result<Reader, Failure> {
    let name = &credential.name;
    let refuse = |why: String| Failure::Message(format!("the credential {name}: {why}"));
    let subscription = credential
        .text("subscriptionId")
        .ok_or_else(|| refuse("it needs a subscriptionId: the subscription to read".to_owned()))?;
    let mut endpoints = Endpoints {
        login: endpoint(LOGIN_ENDPOINT)?,
        ..Endpoints::default()
    };
    if let Some(management) = endpoint(MANAGEMENT_ENDPOINT)? {
        endpoints.management = management;
    }
    if let Some(imds) = endpoint(IMDS_ENDPOINT)? {
        endpoints.imds = imds;
    }
    let client_id = credential.text("clientId");
    let signed_in = if credential.text("managedIdentity") == Some("true") {
        Reader::sign_in(
            endpoints,
            &Login::ManagedIdentity { client_id },
            subscription,
        )
    } else if let Some(secret) = credential.secret("clientSecret") {
        let tenant_id = credential.text("tenantId").ok_or_else(|| {
            refuse("a client secret signs in to a tenant: it needs a tenantId".to_owned())
        })?;
        let client_id = client_id.unwrap_or_default();
        secret.expose(|bytes| match std::str::from_utf8(bytes) {
            Ok(client_secret) => Reader::sign_in(
                endpoints,
                &Login::ClientSecret {
                    tenant_id,
                    client_id,
                    client_secret,
                },
                subscription,
            ),
            Err(_) => Err("its clientSecret is not text".to_owned()),
        })
    } else {
        return Err(refuse(
            "a certificate login is not read by --from-cloud yet; use clientSecret or \
             managedIdentity: true"
                .to_owned(),
        ));
    };
    signed_in.map_err(|why| refuse(format!("signing in to Azure: {why}")))
}

/// The newest stable API version of each type the rows hold, read from the
/// registration of each provider namespace once.
fn versions(
    reader: &Reader,
    rows: &[serde_json::Value],
) -> Result<BTreeMap<String, String>, String> {
    let mut wanted: BTreeMap<String, BTreeSet<Vec<String>>> = BTreeMap::new();
    for row in rows {
        if let Some((namespace, types, _)) = row
            .get("id")
            .and_then(serde_json::Value::as_str)
            .and_then(arm_parts)
        {
            wanted.entry(namespace).or_default().insert(types);
        }
    }
    let mut versions = BTreeMap::new();
    for (namespace, types) in wanted {
        let registration = reader.registration(&namespace)?;
        for types in types {
            if let Some(version) = azure::newest_version(&registration, &types.join("/")) {
                versions.insert(version_key(&namespace, &types), version);
            }
        }
    }
    Ok(versions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(name: &str, kind: &str) -> CredentialDeclaration {
        CredentialDeclaration {
            name: name.to_owned(),
            kind: kind.to_owned(),
            ..CredentialDeclaration::default()
        }
    }

    #[test]
    fn a_moved_endpoint_is_taken_only_on_this_machine() {
        for good in [
            "http://127.0.0.1:8080/token",
            "http://localhost:1",
            "http://[::1]:9/x",
        ] {
            assert!(loopback(good), "{good}");
        }
        for bad in [
            "https://evil.example/token",
            "http://127.0.0.1.evil.example/",
            "http://user@evil.example",
            "http://localhost@evil.example/",
            "ftp://localhost/",
            "127.0.0.1",
        ] {
            assert!(!loopback(bad), "{bad}");
        }
    }

    #[test]
    fn the_only_credential_of_the_clouds_type_is_chosen() {
        let all = [declared("corp", "registry"), declared("prod", "azure")];
        assert_eq!(
            choose(&all, "azure", None).ok().map(|c| c.name.as_str()),
            Some("prod")
        );
    }

    #[test]
    fn a_choice_that_is_not_one_is_refused_by_name() {
        let all = [
            declared("a", "azure"),
            declared("b", "azure"),
            declared("r", "registry"),
        ];
        let message = |r: Result<&CredentialDeclaration, Failure>| match r {
            Err(Failure::Message(m)) => m,
            _ => panic!("refused"),
        };
        assert!(message(choose(&all, "azure", None)).contains("a, b"));
        assert!(message(choose(&all, "azure", Some("r"))).contains("registry credential"));
        assert!(message(choose(&all, "azure", Some("zz"))).contains("no credential named zz"));
        assert!(message(choose(&[], "azure", None)).contains("spec.credentials"));
    }
}
