# Credentials

A **credential** is a typed identity for a machine, cloud, cluster or registry. Its
secret fields are [secrets](secrets.md).

```yaml
spec:
  target: ansible
  secrets:
    - name: deploy_key
      from: file
      path: /run/secrets/deploy_key
      keepTrailingNewline: true
  credentials:
    - name: deploy
      type: ssh
      user: deploy
      privateKey: ${{ secret.deploy_key }}
  targetHost:
    from: inline
    host: web01.internal
    credential: deploy
```

The user is plain text (here `ansible_user=deploy` in the inventory). The key reaches
`ansible-playbook` in a user-only file for the run.

> **Status.** Usable through `targetHost.credential` on `ansible`, `chef`, `openvox`,
> `podman`, `puppet`, `salt` and the test target. Every type can be declared and
> checked. Other uses are in [the plan](../../plans/language-expansion.md#12-credentials).

## Contents

- [Declaring a credential](#declaring-a-credential)
- [The types](#the-types)
- [Secret fields](#secret-fields)
- [Plain fields and flags](#plain-fields-and-flags)
- [Passwords: `allowPassword`](#passwords-allowpassword)
- [`from: ambient`](#from-ambient)
- [Reaching a host as a credential](#reaching-a-host-as-a-credential)
- [Reaching a cloud as a credential](#reaching-a-cloud-as-a-credential)
- [What each target does](#what-each-target-does)
- [Handing a credential to a tool](#handing-a-credential-to-a-tool)
- [What each command does](#what-each-command-does)
- [Errors](#errors)
- [Examples](#examples)

## Declaring a credential

`spec.credentials` is a list, in either kind of document. Each entry:

| Field | Required | Value |
|---|---|---|
| `name` | yes | the name it is used by: letters, digits and underscores, not starting with a digit. Unique within the document |
| `type` | yes | one of [the types](#the-types) |
| `from` | no | `ambient`: the tool finds the credential for itself. See [`from: ambient`](#from-ambient) |
| the type's fields | by type | text for a plain field, a secret for a secret field, `true` or `false` for a flag |

Secret material is always a reference to a declared secret ([secret fields](#secret-fields)).

A credential must be **complete** unless `from: ambient`: an `ssh` credential needs a
`privateKey`, a `password` or `agent: true`; an `aws` one needs `accessKeyId` and
`secretAccessKey`, a `profile`, or a `roleArn`. `validate` says what is missing.

## The types

A fixed list; a misspelt field is a validation error.

| Type | Plain fields | Secret fields | Flags | Complete with | Used for |
|---|---|---|---|---|---|
| `ssh` | `user`, `certificate` | `privateKey`, `password`, `passphrase` | `agent`, `allowPassword` | `privateKey`, or `password`, or `agent: true` | hosts over SSH |
| `usernamePassword` | `user`, `domain` | `password` | `allowPassword` | `password` | WinRM hosts, registries, basic authentication |
| `token` | `scheme` | `token` | | `token` | APIs, notification sinks, secret stores |
| `certificate` | `certificate`, `ca` | `privateKey` | | `certificate` and `privateKey` | mutual TLS, DSC |
| `aws` | `accessKeyId`, `profile`, `region`, `roleArn` | `secretAccessKey`, `sessionToken` | | `accessKeyId` and `secretAccessKey`, or `profile`, or `roleArn` | cloud endpoints on AWS, AWS secret providers |
| `azure` | `clientId`, `tenantId`, `subscriptionId` | `clientSecret`, `certificate` | `managedIdentity` | `clientId` and `clientSecret`, or `clientId` and `certificate`, or `managedIdentity: true` | cloud endpoints on Azure, Key Vault |
| `gcp` | `project`, `impersonate` | `serviceAccountKey` | | `serviceAccountKey`, or `impersonate` | cloud endpoints on Google Cloud, Secret Manager |
| `kubeconfig` | `server`, `context`, `ca` | `kubeconfig`, `token` | | `kubeconfig`, or `server` and `token` | cluster endpoints |
| `registry` | `server`, `user` | `password` | `allowPassword` | `password` | daemon endpoints, image pulls, module registries |

`certificate` is plain in `ssh` and `certificate` credentials and secret in `azure`.

`registry`, `token` and `usernamePassword` can also be declared in a project manifest for
a module registry ([registry logins](../modules.md#registry-logins)).

## Secret fields

A secret field is exactly `${{ secret.<name> }}`.

```yaml
secrets:
  - name: win_admin
    from: keyring
    key: meridian:win_admin
credentials:
  - name: admin
    type: usernamePassword
    user: Administrator
    allowPassword: true
    password: ${{ secret.win_admin }}
```

Refused at validation:

- **A literal.** `spec.credentials[0].password: a password is written in the
  document; declare a secret and read it with ${{ secret.<name> }}`. The error
  does not repeat what was written. A number or a list there is refused the
  same way.
- **A secret the document does not declare.** `password reads
  secret.root_password, which spec.secrets does not declare (declared:
  win_admin)`.
- **Anything but the one secret**: a secret joined with text, two secrets, a
  value from data or a variable. `password is one declared secret, read as it
  is: ${{ secret.<name> }} and nothing more, so that the whole of it is
  protected`. Store a composed password whole, or build it with `exec`.

The field then follows the [secret rules](secrets.md#where-a-secret-cannot-be-used) and is
fetched only by `plan`, `apply` and `rollback`.

An `optional` secret that is not found stops the stage: `spec.credentials[0].password:
password reads a secret, and the expression gives null`.

## Plain fields and flags

A plain field (user, region, server, certificate path) reaches the tool in the open.

- It may be [interpolated](interpolation.md): `user: ${{ data.deploy_user }}`.
- A secret cannot go in it: `spec.credentials[0].user: a secret cannot be used
  here` at check time; a value that only becomes secret once resolved is
  refused then, as `user is not secret: it reaches the tool in the open, so a
  secret cannot be placed in it`.
- Targets check what they can write; Ansible refuses a user name it cannot put on an
  inventory line.

A flag is `true` or `false` (default `false`). `agent: yes` is refused.

## Passwords: `allowPassword`

A `password` or a `passphrase` is used only when its credential says `allowPassword: true`
([0047](../../decisions/0047-credentials-come-from-providers-and-passwords-only-on-request.md)).
Without it, `validate` refuses the document (rule `password-not-allowed`), as does a
project manifest's registry login:

```
spec.credentials[0].password: the ssh credential "deploy" has a password, and a password is used only when the credential says allowPassword: true (password-not-allowed); a key, a token or a federated login is better practice
```

A password is not best practice. Prefer a `privateKey` or `agent: true` for a host, a
`token` for an API or registry, and a federated login (`aws` `roleArn`, `azure`
`managedIdentity`, `gcp` `impersonate`) for a cloud.

With the flag, the plan line names the credential and a warning follows:

```
site (ResourceSet, target ansible on web01 as admin (usernamePassword, user admin), by password (allowPassword), not best practice)
  warning: ansible: the credential "admin" uses a password (allowPassword): not best practice; a key, a token or a federated login is better
```

`allowPassword` is a flag of `ssh`, `usernamePassword` and `registry` only. A `passphrase`
that unlocks an `ssh` `privateKey` needs it too.

## `from: ambient`

The tool finds the credential itself (environment, profile, agent, default key), as when
no credential is named. Meridian holds no value.

```yaml
credentials:
  - name: ops
    type: ssh
    from: ambient
    user: ops
```

[`meridian secret check`](../cli.md#secret-check) reports whether it would be found,
without reading a value
([in a pipeline](../../operations/running-in-a-pipeline.md#checking-the-jobs-identity-first)).

An ambient credential needs no secret field. Its plain fields are still written
(`ansible_user=ops` above). `from` takes no other value.

## Reaching a host as a credential

`targetHost.credential` names the credential the host is reached as:

```yaml
targetHost:
  from: inline
  host: web01.internal
  credential: deploy
```

- It is a literal name, not interpolated.
- The credential must be declared in the same document's `spec.credentials`.
- A host takes an `ssh` or a `usernamePassword` credential. Any other type is
  refused: `spec.targetHost.credential: a host takes an ssh or
  usernamePassword credential; "cloud" is aws`.
- Left out, the tool's own identity is used.

A declared credential the host does not name is checked, not fetched.

## Reaching a cloud as a credential

An infrastructure document is applied to an account, a subscription or a
project rather than to a host. `spec.endpoint` names what kind of place that
is and the credential it is reached as:

```yaml
spec:
  target: terraform
  endpoint:
    type: cloud
    credential: prod
  credentials:
    - name: prod
      type: aws
      accessKeyId: AKIAIOSFODNN7EXAMPLE
      secretAccessKey: ${{ secret.aws_secret_key }}
      region: eu-west-1
```

| Field | Required | Value |
|---|---|---|
| `type` | yes | `cloud`: an account, subscription or project, reached as an `aws`, `azure` or `gcp` credential. `cluster`: a Kubernetes API another document makes, reached as an `aws`, `azure` or `gcp` credential ([below](#a-cluster-another-document-makes)); a `kubeconfig` credential is declared for one Meridian did not make, and no target takes it yet. `vcenter`, `hyperv`: [on the premises](#reaching-an-on-premises-endpoint) |
| `server` | for `vcenter` and `hyperv` | the endpoint's address; refused for `cloud` and `cluster` |
| `credential` | yes | the name of a credential in `spec.credentials`, of a type the endpoint's kind takes |
| `from` | no | `infrastructure`, on a `cluster` only: the cluster is made by another document |
| `ref`, `cluster` | with `from` | the Infrastructure document, and the id of its `kubernetesCluster` |

- The name is written as it is, not interpolated, as for a host.
- The type must fit: `spec.endpoint.credential: a cloud takes an aws, azure
  or gcp credential; "prod" is ssh`.
- `endpoint` is a field of both kinds of document. A ResourceSet names one
  identity: `targetHost.credential` or `endpoint.credential`, not both.
- Left out, the tool reaches its cloud as whatever login it finds on the
  machine, as before.

A cloud credential is handed to the tool differently from a host's: the
providers take a login from their environment, so that is where it goes,
and the plan line says so. See [below](#handing-a-credential-to-a-tool).

## A cluster another document makes

A `kubernetes` or `helm` document is applied to a [`kubernetesCluster`](common-infrastructure-types.md#kubernetescluster)
by naming it, with the cloud credential the cluster's token is minted from
([decision 0091](../../decisions/0091-a-cluster-from-infrastructure-is-reached-as-a-cloud-identity.md)):

```yaml
spec:
  target: kubernetes
  endpoint:
    type: cluster
    from: infrastructure
    ref: cluster-aws
    cluster: k8s
    credential: aws
  credentials:
    - name: aws
      type: aws
      from: ambient
      profile: ci
```

- Meridian adds the outputs `meridian_k8s_endpoint`, `meridian_k8s_ca`,
  `meridian_k8s_name` and `meridian_k8s_location` to `cluster-aws`, reads them
  after its apply, and defers the document while they are unknown, as for a
  [`targetHost`](infrastructure-as-code.md). Nothing is copied. On Terraform,
  OpenTofu and CloudFormation every cluster gets them, so applying
  `cluster-aws` alone keeps them; on Bicep, ARM and Pulumi only a cluster a
  loaded document names does.
- The target writes `kubeconfig.json` beside its artifact: the cluster's
  address and certificate authority, and a user whose token the cloud's sign-in
  tool mints at each connection. It holds no token.

| Credential | Sign-in tool the kubeconfig runs | It must be on the machine |
|---|---|---|
| `aws` | `aws eks get-token --cluster-name <name> --region <location>` | AWS CLI v2 |
| `azure` with `clientSecret` or `certificate` | `kubelogin get-token --login spn --use-azurerm-env-vars` | `kubelogin` |
| `azure` with `managedIdentity: true` | `kubelogin get-token --login msi --use-azurerm-env-vars` | `kubelogin` |
| `azure`, ambient | `kubelogin get-token --login workloadidentity` (reads `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_FEDERATED_TOKEN_FILE`) | `kubelogin`, and a federated token in a file: AKS workload identity sets one in a pod; a GitHub Actions job signed in by OIDC (`azure/login`) has none, so write its OIDC token to a file and name it in `AZURE_FEDERATED_TOKEN_FILE` first. Untested |
| `gcp` | `gke-gcloud-auth-plugin --use_application_default_credentials` | `gke-gcloud-auth-plugin` |

- The credential reaches the sign-in tool in the environment of `kubectl` or
  `helm`, as it reaches a cloud provider ([below](#handing-a-credential-to-a-tool)).
  `kubelogin` never runs in `azurecli` mode.
- `kubelogin` caches an Entra ID token for `spn` and `workloadidentity` in the
  operating system's credential store, and cannot be told not to. Meridian
  writes no token anywhere.
- The identity needs a role on the cluster. Terraform and OpenTofu give the
  identity that applies an AKS cluster *Azure Kubernetes Service RBAC Cluster
  Admin*, and EKS makes it the first administrator; on GKE it needs a
  Kubernetes Engine role in the project.
- On Bicep, ARM and Pulumi with Azure the cluster's certificate authority is not
  readable, and on Pulumi with AWS its location is not: the document is refused
  there (`... did not produce the ca of the cluster "k8s"`). Make the cluster
  with Terraform or OpenTofu.

| Refusal | Cause |
|---|---|
| `spec.endpoint.ref: no Infrastructure document named "nowhere" is loaded` | `ref` names no document |
| `spec.endpoint.cluster: "net" of Infrastructure "cluster-aws" is a network, not a kubernetesCluster` | `cluster` names another type |
| `a cluster from infrastructure takes an aws, azure or gcp credential` | a `kubeconfig` or host credential |
| `the output name "meridian_k8s_ca" is the one Meridian adds for the cluster "k8s"` | a declared output with that name |
| `a document cannot be applied to a cluster it makes itself` | `ref` is the document itself |
| `the credential "gcp": the cluster's sign-in tool takes no account to impersonate` | a `gcp` credential with `impersonate` |
| `the cluster resource names a kubeconfig or a context, and spec.endpoint says the cluster comes from infrastructure` | `kubernetes` with both |

## Reaching an on-premises endpoint

A vCenter or a Hyper-V host is located by an address. Its endpoint type names
the vendor, and `server` names the address ([decision 0078](../../decisions/0078-an-on-premises-endpoint-is-a-kind-per-vendor-with-a-server.md)):

```yaml
spec:
  target: vsphere
  endpoint:
    type: vcenter
    server: vcenter.lab.example
    credential: vcenter
  credentials:
    - name: vcenter
      type: usernamePassword
      user: meridian
      password: ${{ secret.vcenter_password }}
      allowPassword: true
      domain: vsphere.local
```

| `type` | `server` | Credential types | Target |
|---|---|---|---|
| `vcenter` | a vCenter Server | `usernamePassword` (needs `allowPassword: true`) | [`vsphere`](../../targets/vsphere.md) |
| `hyperv` | a Hyper-V host | `usernamePassword`, `certificate` | none yet: the [`hyperv`](../../targets/hyperv.md#reaching-the-host) target refuses an endpoint and reaches a host by its `host` setting, as the identity Meridian runs as (issue 394) |

- `server` is a host name or an IP address, optionally `:port`, with no
  scheme. It is written as is, never interpolated, and required for these
  types: `spec.endpoint.server: missing required field: the address of the
  vcenter, such as vcenter.example.com`.
- `cloud` and `cluster` take no `server`: `spec.endpoint.server: a cloud is
  located by its credential and takes no server`.
- A target takes an on-premises endpoint only with the `onprem_credentials`
  capability; for any other the document is refused, as for a cloud.
- The credential reaches the tool in its environment, as a cloud one does;
  the plan line says so. What each target does is on its page.

## What each target does

Targets with the `credentials` capability ([capability matrix](../capability-matrix.md))
take one. For any other target the document is refused:

```
spec.targetHost names the credential "deploy", and target "dsc" does not take one: it has no way to reach its host as that identity, so the document would be applied as whoever the tool is configured to be. Leave the credential out to use the tool's own; targets that do: ansible, chef, openvox, podman, puppet, salt
```

| Target | What the artifact holds | How the secret fields reach the tool | What it refuses |
|---|---|---|---|
| `ansible` | `ansible_user=<user>` after the host in `inventory.ini`, when the credential has a user | a `privateKey` in a file only the user can read, passed as `--private-key <path>`; a `password` as `ansible_password` in the same extra-vars file that carries the document's [secrets](secrets.md#handing-a-secret-to-a-tool), passed as `--extra-vars @<path>`. Both are removed when the run ends. Password authentication over SSH needs `sshpass` on the machine that runs `ansible-playbook`, as it does for Ansible itself | a `passphrase` (add the key to an agent and set `agent: true`), a `certificate` (put it beside the key in the agent), a `domain` (for WinRM hosts, which the plugin does not reach), a user name that cannot be written on an inventory line; rule `unsupported-credential` |
| `chef` | nothing: `chef-run` is given the user as `--user` at run time | a `privateKey` through an SSH agent Meridian starts for the stage (`ssh-agent -D -a <socket>`, loaded with `ssh-add -` from standard input, the `passphrase` answered from a file only the user can read), the tool told the socket in `SSH_AUTH_SOCK` and nothing else; stopped and removed when the stage ends | a `password` (`chef-run` takes one on its command line only), a `certificate`, a `domain`, a user name with a space or line break; rule `unsupported-credential`. A credential for this machine is refused at run time: `chef-client` runs as you |
| `openvox` | nothing: OpenBolt reads an inventory written for the run | the user and a `password` in a Bolt inventory only the user can read, passed as `--inventoryfile <path>` and removed when the run ends; a `privateKey` through an SSH agent Meridian starts for the stage (`ssh-agent -D -a <socket>`, loaded with `ssh-add -` from standard input, the `passphrase` answered from a file only the user can read), the tool told the socket in `SSH_AUTH_SOCK` and nothing else; stopped and removed when the stage ends | a `certificate`, a `domain`, a user name with a space or line break; rule `unsupported-credential`. A credential for this machine is refused at run time: `puppet apply` runs as you |
| `podman` | nothing: `ssh` is given the user as `-l` at run time | a `privateKey` through an SSH agent Meridian starts for the stage (`ssh-agent -D -a <socket>`, loaded with `ssh-add -` from standard input, the `passphrase` answered from a file only the user can read), the tool told the socket in `SSH_AUTH_SOCK` and nothing else; stopped and removed when the stage ends | a `password` (`ssh` asks for one on a terminal, which a run has not), a `certificate`, a `domain`, a user name with a space or line break; rule `unsupported-credential`. A credential for this machine is refused at run time: the scripts run as you |
| `puppet` | nothing: Bolt reads an inventory written for the run | as `openvox` | as `openvox` |
| `salt` | nothing: `salt-ssh` reads a roster written for the run | the user as the roster's `user:`; a `password` as its `passwd:`, the roster then written to a file only the user can read, passed as `--roster-file <path>` and removed when the run ends; a `privateKey` as `priv: agent-forwarding` in the roster, the key itself through an SSH agent Meridian starts for the stage (`ssh-agent -D -a <socket>`, loaded with `ssh-add -` from standard input, the `passphrase` answered from a file only the user can read), the tool told the socket in `SSH_AUTH_SOCK` and nothing else; stopped and removed when the stage ends | a `certificate`, a `domain`, a user name with a space or line break; rule `unsupported-credential`. A credential for this machine is refused at run time: `salt-call` runs as you |
| `fake`, the test target | `credential.txt`: the name, type, user and the names of the secret fields | one JSON file only the user can read, and a record of the delivery that names the fields and never a value | nothing |
| any other target (`cloud-init`, `dsc`, and the infrastructure and containers targets but `podman`) | the document is refused, as above | | |

A target that reaches its cloud as a credential declares the `cloud`
capability. The core refuses a document that names a cloud credential for a
target that does not, the same way:

```
spec.endpoint names the credential "prod" for a cloud, and target "bicep" does not take one: it has no way to hand its tool that identity, so the document would be applied as whatever login the tool finds on this machine. Leave the endpoint out to use the tool's own; targets that do: cloudformation, opentofu, packer, pulumi, terraform
```

| Target | Takes | How the credential reaches the tool | What it refuses |
|---|---|---|---|
| `terraform`, `opentofu` | `aws`, `azure`, `gcp` | in the environment of every call of the stage: `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_PROFILE`, `AWS_REGION` and `AWS_DEFAULT_REGION`; `ARM_CLIENT_ID`, `ARM_CLIENT_SECRET`, `ARM_TENANT_ID`, `ARM_SUBSCRIPTION_ID`, `ARM_USE_MSI`; `GOOGLE_PROJECT`, `CLOUDSDK_CORE_PROJECT`, `GOOGLE_IMPERSONATE_SERVICE_ACCOUNT`. A `gcp` `serviceAccountKey` and an `azure` `certificate` are written to a file only the user can read, named in `GOOGLE_APPLICATION_CREDENTIALS` and `ARM_CLIENT_CERTIFICATE_PATH`, and removed when the stage ends | an `aws` `roleArn` (declare the profile that assumes it), a plain field with a line break; rule `unsupported-credential` |
| `pulumi` | `aws`, `azure`, `gcp` | as `terraform`: the providers read the same variables | as `terraform` |
| `cloudformation` | `aws` | as `terraform`, for the `aws` variables, in every `aws cloudformation` call | `azure` and `gcp`: CloudFormation is AWS only |
| `packer` | `aws`, `gcp` | as `terraform`, for the `aws` and `gcp` variables, in `packer init`, `validate` and `build` | `azure` (the Azure plugin reads its login from the template), a `gcp` `impersonate` |
| `bicep`, `arm` | nothing yet | the document is refused, as above: `az login --service-principal` takes a secret on its command line only | |
| `fake`, the test target | `aws`, `azure`, `gcp` | as a host's: one JSON file only the user can read, and a record of the delivery | nothing |
| any other target | the document is refused, as above | | |

The compiled files hold nothing of a cloud credential: the providers read even
the plain fields from the environment.

Except on `ansible`, the compiled artifact holds nothing of the credential, not even the
user. Each target page has a `Credentials` section, including any login the tool caches.

## Handing a credential to a tool

Secret fields follow the [secret route](secrets.md#handing-a-secret-to-a-tool):

- In no file Meridian keeps. The run record names the credential only.
- Never on the command line, and in the environment only for a cloud. An SSH key goes
  into an SSH agent Meridian starts for the stage, through `ssh-add`'s stdin; the tool
  gets `SSH_AUTH_SOCK`
  ([0028](../../decisions/0028-a-key-reaches-a-host-through-an-agent-meridian-starts.md)).
  A cloud credential goes into the tool's process environment as it is spawned, rank 4
  of the [channels](secrets.md#handing-a-secret-to-a-tool), because the providers take a
  login no other way that Meridian could use; it is copied nowhere else
  ([0029](../../decisions/0029-a-cloud-credential-reaches-a-tool-in-its-environment.md)).
- Fetched at the stage's turn and wiped when it ends.

A plan prints the name, type and the plain fields that say who and where (`user`,
`profile`, `region`, `project`, `subscriptionId`), never a value; for a cloud credential,
also that it goes in the tool's environment:

```
web (ansible) on web01.internal as deploy (ssh, user deploy)
net (Infrastructure, target terraform as prod (aws, region eu-west-1), in the tool's environment)
```

See [secrets in memory](../../concepts/secrets-in-memory.md#a-credential-in-a-run).

## What each command does

| Command | Credentials |
|---|---|
| `validate` | checks every declaration against its type, and `targetHost.credential` and `endpoint.credential` against the declarations. Fetches nothing |
| `compile` | writes what the target knows of the credential: a user in an inventory, a name in a file. Fetches nothing: the artifact never holds a secret field |
| `plan` | fetches the secret fields of the credential the host or the endpoint names, hands them to the tool by its channel, and prints the credential's name, type and plain fields with the stage, and for a cloud that it goes in the tool's environment |
| `apply` | the same |
| `rollback` | fetches them again, at the stage's turn |
| `secret check` | reports each declared secret, including the ones credentials read |

## Errors

| Error | Meaning |
|---|---|
| `a credential needs a name; it is used by that name` | `name` is missing |
| `"has-dash" is not a usable name` | the name is not letters, digits and underscores |
| `the credential "deploy" is declared twice (first at site.yaml:12:7)` | two entries share a name |
| `a credential needs a type: one of aws, azure, ...` | `type` is missing |
| `"vault" is not a credential type this version has; type is one of ...` | an unknown type |
| `from is ambient, or left out: ambient means the tool finds the credential for itself, as it does when none is named` | `from` is something else |
| `region is not a field of an ssh credential; its fields are agent, allowPassword, certificate, passphrase, password, privateKey, user` | a field another type has |
| `unknown field "port"` | a field no type has, refused when the file is read |
| `a password is written in the document; declare a secret and read it with ${{ secret.<name> }}` | a literal in a secret field |
| `password reads secret.root_password, which spec.secrets does not declare` | an undeclared secret |
| `password is one declared secret, read as it is: ${{ secret.<name> }} and nothing more` | an expression in a secret field |
| `the ssh credential "deploy" has a password, and a password is used only when the credential says allowPassword: true (password-not-allowed)` | a `password` or `passphrase` without `allowPassword: true` |
| `agent is true or false` | a flag that is not |
| `user is text, found a list` | a plain field that is not text |
| `a secret cannot be used here` | a secret read by a plain field |
| `an ssh credential needs privateKey, or password, or agent: true; or from: ambient, for one the tool finds itself` | an incomplete credential |
| `no credential named "deploy" is declared in spec.credentials` | `targetHost.credential` names no declaration |
| `a host takes an ssh or usernamePassword credential; "cloud" is aws` | the wrong type for a host |
| `a credential is named as written ... it is not interpolated` | an interpolation in `targetHost.credential` |
| `spec.targetHost names the credential "deploy", and target "dsc" does not take one` | a target without the capability, at `compile`, `plan` and `apply` |
| `a cloud takes an aws, azure or gcp credential; "prod" is ssh` | the wrong type for an endpoint; `a cluster takes a kubeconfig credential` |
| `unknown endpoint type "daemon" (expected cloud, cluster, hyperv or vcenter)` | a type the language does not have; `host` says to use `targetHost` |
| `the document already names a credential for its host in spec.targetHost.credential; a document is applied as one identity` | a ResourceSet naming both |
| `spec.endpoint names the credential "prod" for a cloud, and target "bicep" does not take one` | a target without the `cloud` capability, at `compile`, `plan` and `apply` |
| `the credential "prod": terraform takes no roleArn from Meridian: the AWS SDK assumes a role through a profile that names it ...; declare that profile instead` | a cloud plugin's refusals, rule `unsupported-credential` |
| `the credential "prod": aws cloudformation reaches AWS only, as an aws credential, not azure` | a credential for another cloud; `packer reaches a cloud, as an aws or gcp credential, not azure` |
| `the credential "deploy": ansible-playbook takes no passphrase for a private key` | the Ansible plugin's refusals, rule `unsupported-credential` |
| `the credential "deploy": ssh takes no password for a host: ssh asks for a password on a terminal, which a run has not; give the credential a privateKey instead` | a plugin whose tool has no private way to take a password (`podman`, `chef`), rule `unsupported-credential` |
| `the credential "deploy": salt-ssh takes no certificate for a key from Meridian; put it beside the key in an SSH agent of your own and set agent: true` | a certificate, on any target reached over SSH |
| `the document names the credential "deploy" for its host, and the host is this machine, which salt-call configures as the user running Meridian; leave the credential out, or name another host` | a credential for `localhost`, at `plan` and `apply` |
| `ssh-add could not add the credential's key to the agent` | the key is not one `ssh-add` reads, or its passphrase is wrong; what `ssh-add` said follows |

## Examples

| Example | Shows |
|---|---|
| [`credential-for-a-host.yaml`](../../../examples/language/credential-for-a-host.yaml) | Ansible reaching a host as the deploy user with a private key from a file: the user in the inventory, the key in a private file passed as `--private-key`, and the plan line that names the identity |
| [`credential-for-a-cloud.yaml`](../../../examples/language/credential-for-a-cloud.yaml) | Terraform reaching AWS as an access key whose secret half is a secret: nothing of it in the configuration, the login in the providers' environment for the length of the stage, and the plan line that says so |

```
meridian plan examples/language/credential-for-a-host.yaml
```
