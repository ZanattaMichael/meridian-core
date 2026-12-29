//! A cluster another document of the workflow makes, reached as a cloud
//! identity (decision 0091): the kubeconfig a `kubernetes` or `helm` target
//! writes for it, and the check of the credential it names.
//!
//! The kubeconfig holds the cluster's address and certificate authority, and
//! a user whose token the cloud's own sign-in tool mints each time `kubectl`
//! or `helm` connects: `aws eks get-token`, `kubelogin get-token`, or
//! `gke-gcloud-auth-plugin`. No token is in the file, in Meridian's state or
//! anywhere else Meridian writes. The sign-in tool reads the credential from
//! the environment the runner gives the tool ([`crate::CloudHandover`]).

use serde_json::json;

use crate::{CloudTakes, Credential, Endpoint};

/// The cloud credentials a cluster's sign-in tools take. `kubelogin` reads a
/// certificate from `ARM_CLIENT_CERTIFICATE_PATH`; the Google plugin reads
/// Application Default Credentials, which name no account to impersonate.
pub const CLUSTER_TAKES: CloudTakes = CloudTakes {
    tool: "the cluster's sign-in tool",
    providers: &["aws", "azure", "gcp"],
    azure_certificate: Ok(()),
    gcp_impersonation: Err(
        "gke-gcloud-auth-plugin signs in with Application Default Credentials, which \
         impersonate no account",
    ),
};

/// The application id of the AKS API server, which an Entra ID token for an
/// AKS cluster is issued to.
pub const AKS_SERVER_ID: &str = "6dae42f8-4368-4678-94ff-3960e28e3630";

/// The name the kubeconfig gives its cluster, user and context.
const NAME: &str = "meridian";

/// The kubeconfig file a target writes beside its artifact.
pub const KUBECONFIG_PATH: &str = "kubeconfig.json";

/// How `credential`'s token is minted for the cluster `endpoint` names: the
/// program and its arguments. Nothing in them is secret.
pub fn exec(endpoint: &Endpoint, credential: &Credential) -> Result<(String, Vec<String>), String> {
    let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    match credential.kind.as_str() {
        "aws" => Ok((
            "aws".to_owned(),
            args(&[
                "eks",
                "get-token",
                "--cluster-name",
                &endpoint.cluster,
                "--region",
                &endpoint.location,
                "--output",
                "json",
            ]),
        )),
        "azure" => {
            // Never `azurecli`: the token would come from whoever is signed
            // in to the Azure CLI, not the credential the document names.
            let mode = if credential.flag("managedIdentity") {
                "msi"
            } else if credential.has_secret("clientSecret") || credential.has_secret("certificate")
            {
                "spn"
            } else {
                "workloadidentity"
            };
            let mut list = args(&["get-token", "--login", mode, "--server-id", AKS_SERVER_ID]);
            if mode == "workloadidentity" {
                // Read from AZURE_CLIENT_ID, AZURE_TENANT_ID and
                // AZURE_FEDERATED_TOKEN_FILE, which the federation sets;
                // a client or tenant the credential names wins.
                for (flag, field) in [("--client-id", "clientId"), ("--tenant-id", "tenantId")] {
                    if let Some(value) = credential.text(field) {
                        list.extend([flag.to_owned(), value.to_owned()]);
                    }
                }
            } else {
                // ARM_CLIENT_ID, ARM_TENANT_ID, ARM_CLIENT_SECRET and
                // ARM_CLIENT_CERTIFICATE_PATH, as the handover sets them.
                list.push("--use-azurerm-env-vars".to_owned());
            }
            Ok(("kubelogin".to_owned(), list))
        }
        "gcp" => Ok((
            "gke-gcloud-auth-plugin".to_owned(),
            args(&["--use_application_default_credentials"]),
        )),
        other => Err(format!(
            "a cluster from infrastructure is reached as an aws, azure or gcp credential, \
             not {other}"
        )),
    }
}

/// The kubeconfig for the cluster `endpoint` names, reached as
/// `credential`: JSON, which `kubectl` and `helm` read as they read YAML.
pub fn kubeconfig(endpoint: &Endpoint, credential: &Credential) -> Result<String, String> {
    let (command, args) = exec(endpoint, credential)?;
    let config = json!({
        "apiVersion": "v1",
        "kind": "Config",
        "clusters": [{
            "name": NAME,
            "cluster": {
                "server": endpoint.server,
                "certificate-authority-data": endpoint.ca,
            },
        }],
        "users": [{
            "name": NAME,
            "user": {
                "exec": {
                    "apiVersion": "client.authentication.k8s.io/v1beta1",
                    "command": command,
                    "args": args,
                    "interactiveMode": "Never",
                    "provideClusterInfo": false,
                },
            },
        }],
        "contexts": [{
            "name": NAME,
            "context": {"cluster": NAME, "user": NAME},
        }],
        "current-context": NAME,
    });
    serde_json::to_string_pretty(&config).map_err(|e| e.to_string())
}

/// Whether the graph's endpoint is a cluster another document makes.
pub fn is_cluster(endpoint: Option<&Endpoint>) -> bool {
    endpoint.is_some_and(|e| e.r#type == "cluster" && !e.server.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn endpoint() -> Endpoint {
        Endpoint {
            r#type: "cluster".to_owned(),
            server: "https://k8s.example.com".to_owned(),
            ca: "Q0E=".to_owned(),
            cluster: "web".to_owned(),
            location: "eu-west-1".to_owned(),
        }
    }

    fn credential(kind: &str, text: &[(&str, &str)], secrets: &[&str]) -> Credential {
        Credential {
            name: "cloud".to_owned(),
            kind: kind.to_owned(),
            text: text
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            secret_fields: secrets.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn each_cloud_mints_its_token_with_its_own_tool_and_no_token_is_written() {
        let aws = kubeconfig(&endpoint(), &credential("aws", &[], &["secretAccessKey"])).unwrap();
        assert!(aws.contains("\"aws\""), "{aws}");
        assert!(aws.contains("\"--cluster-name\""), "{aws}");
        assert!(aws.contains("eu-west-1"));
        assert!(aws.contains("\"certificate-authority-data\": \"Q0E=\""));
        assert!(!aws.contains("token\":"), "{aws}");

        let (cmd, args) = exec(&endpoint(), &credential("azure", &[], &["clientSecret"])).unwrap();
        assert_eq!(cmd, "kubelogin");
        assert!(args.windows(2).any(|w| w == ["--login", "spn"]));
        assert!(args.contains(&"--use-azurerm-env-vars".to_owned()));

        let mut msi = credential("azure", &[("clientId", "id")], &[]);
        msi.flags.insert("managedIdentity".to_owned(), true);
        let (_, args) = exec(&endpoint(), &msi).unwrap();
        assert!(args.windows(2).any(|w| w == ["--login", "msi"]));

        let ambient = credential("azure", &[("tenantId", "t")], &[]);
        let (_, args) = exec(&endpoint(), &ambient).unwrap();
        assert!(args
            .windows(2)
            .any(|w| w == ["--login", "workloadidentity"]));
        assert!(args.windows(2).any(|w| w == ["--tenant-id", "t"]));
        assert!(!args.iter().any(|a| a == "azurecli"));

        let (cmd, _) = exec(&endpoint(), &credential("gcp", &[], &[])).unwrap();
        assert_eq!(cmd, "gke-gcloud-auth-plugin");

        assert!(exec(&endpoint(), &credential("kubeconfig", &[], &[])).is_err());
    }
}
