# A cluster from infrastructure is reached as a cloud identity

| | |
|---|---|
| Area | Language |
| Status | **proposed**: from the owner's acceptance criteria on issue 438 (2026-12-29) |
| Made in | the work on the `kubernetesCluster` common type (issue 438) |
| Where it shows | [Credentials: a cluster another document makes](../reference/dsl/credentials.md#a-cluster-another-document-makes), [Common infrastructure types: `kubernetesCluster`](../reference/dsl/common-infrastructure-types.md#kubernetescluster), [Target: `kubernetes`](../targets/kubernetes.md), [Target: `helm`](../targets/helm.md) |

## Context

`kubernetesCluster` makes an EKS, AKS or GKE cluster. A `kubernetes` or `helm` document applied
to it needed a kubeconfig the author copied from the cloud, with a token or a client
certificate in it. Decision 0047 says Meridian stores no credential; a kubeconfig with a token
is one.

## The choice

- **`spec.endpoint` names the cluster**, as `targetHost` names a host:

  ```yaml
  endpoint:
    type: cluster
    from: infrastructure
    ref: cluster-aws        # the Infrastructure document
    cluster: k8s            # its kubernetesCluster
    credential: aws         # an aws, azure or gcp credential
  ```

  `ref` must be an Infrastructure document of the workflow, `cluster` one of its
  `kubernetesCluster` resources, and the credential a cloud one. `from` is refused on any other
  endpoint type. The document runs after the one it names (`needs`), and a narrowed run keeps it.
- **Meridian adds the outputs it reads**: `meridian_<id>_endpoint`, `meridian_<id>_ca`,
  `meridian_<id>_name` and `meridian_<id>_location`. On Terraform, OpenTofu and
  CloudFormation, which read all four, every `kubernetesCluster` gets them, so applying the
  cluster's document alone keeps them. On Bicep, ARM and Pulumi, only a cluster a loaded
  document names gets them, and the target refuses the one it cannot read (the AKS
  certificate authority; the location on Pulumi with AWS): there the hand-off needs Terraform
  or OpenTofu. A declared output of one of those names is refused.
- **The core reads them as it reads a `targetHost`**: from the last apply, deferring the
  document while they are unknown. Each is checked before a tool sees it: an `https://`
  address, a base64 certificate authority, a name and a location of plain characters that
  does not start with `-`.
- **Capability `cluster_credentials`** (proto field 11). The server, certificate authority,
  name and location reach the target in `ResourceGraph.endpoint`. `kubernetes` and `helm`
  declare it; the core refuses the document for any other target.
- **The kubeconfig holds no token.** The target writes `kubeconfig.json` beside the artifact:
  the cluster and a user whose token the cloud's own sign-in tool mints each time `kubectl`
  or `helm` connects:

  | Credential | Command |
  |---|---|
  | `aws` | `aws eks get-token --cluster-name <name> --region <location>` |
  | `azure`, `clientSecret` or `certificate` | `kubelogin get-token --login spn --use-azurerm-env-vars` |
  | `azure`, `managedIdentity: true` | `kubelogin get-token --login msi --use-azurerm-env-vars` |
  | `azure`, ambient | `kubelogin get-token --login workloadidentity` (needs `AZURE_FEDERATED_TOKEN_FILE`) |
  | `gcp` | `gke-gcloud-auth-plugin --use_application_default_credentials` |

  `kubelogin` is never run in `azurecli` mode: the token would be whoever is signed in to the
  Azure CLI. The credential reaches the sign-in tool in the environment `kubectl` and `helm`
  are given, as decision 0029 hands it to a provider. A Google account to `impersonate` is
  refused: Application Default Credentials name none.
- **Where the token lives.** In the memory of the process that asked for it. `kubelogin`
  keeps an Entra ID token for `spn` and `workloadidentity` in the operating system's credential
  store (its own cache, which it cannot be told to skip); Meridian writes none to its state,
  its artifact or a file.

## Alternatives

- Copy the cluster's kubeconfig into a `kubeconfig` credential. Rejected: the owner asked for no
  copied values, and the token would be written down.
- A token minted by Meridian and passed as `--token`. Rejected: it would sit on a command line
  and expire mid-apply.
- One sign-in tool for every cloud. Rejected: none reaches all three; each cloud documents its
  own.
