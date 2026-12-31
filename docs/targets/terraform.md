# Target: `terraform`

<img src="../branding/logos/meridian-terraform.svg" width="72" alt="Meridian Terraform plugin logo">

Compiles an Infrastructure document into a Terraform configuration and runs it
with `terraform`. OpenTofu's `tofu` takes the same commands.

## What it does and does not support

| | |
|---|---|
| Resource types | Terraform's own: any `<provider>_<type>`, plus `data.<type>`, `module`, `variable`, `local`, `provider` and `backend`. Also the [common infrastructure types](#common-infrastructure-types), on AWS, Azure and Google Cloud |
| Import | Yes: `*.tf` and `*.tf.json`. See [Importing](#importing) |
| `dependsOn` | Yes, as `depends_on`, unless a reference already implies the order |
| `notifies` | Synthetic, and blunt: the action `replace` only. See [Notifications](#notifications) |
| `runtimeWhen` | No. Refused |
| `adopt` | Yes: an `import` block. See [Adopting what exists](#adopting-what-exists) |
| `state: absent` | No. Terraform removes what the configuration no longer declares, so remove the resource from the document |
| Plan | Yes: Terraform's own plan |
| Outputs | Yes |
| Destroy | Yes: `plan -destroy`, then that plan applied. See [Destroying](../operations/destroying.md) |

## What a document looks like

`type` is the Terraform type; `params` are its arguments as the provider documents them.

| `type` | Becomes |
|---|---|
| `aws_instance`, `azurerm_resource_group`, any `<provider>_<type>` | a `resource` block named by the resource's id |
| `data.<type>` | a `data` block. A provider's one data source named as the provider itself, such as `data.http`, is taken too |
| `module` | a `module` block |
| `provider` | a `provider` block; `source` and `version` go to `required_providers` |
| `backend` | the `backend` block, whose type is the resource's id |
| `variable` | a `variable` block named by the resource's id. Its params are Terraform's: `type`, `default`, `description`, `sensitive`, `nullable`, `validation` |
| `local` | an entry of `locals` named by the resource's id. Its one param is `value` |

Variables come from `TF_VAR_<id>`. `${region}` becomes `var.region` or `local.region`.

```yaml
    - id: region
      type: variable
      params:
        type: string
        default: eu-west-1

    - id: name_prefix
      type: local
      params:
        value: web-${region}
```

### Values from other documents

An [import](../reference/dsl/outputs-and-hand-offs.md#imports) sets the same-named
variable (non-strings as JSON), never written into `main.tf.json`.

```yaml
spec:
  target: terraform
  imports:
    - name: user_data
      from: artifact
      ref: bootstrap
      file: user-data
      sensitive: true
  resources:
    - id: user_data
      type: variable
      params: {type: string, sensitive: true}
    - id: web
      type: aws_instance
      params:
        ami: ami-0abcdef1234567890
        instance_type: t3.micro
        user_data: ${user_data}
```

[`examples/workflow/bootstrap-then-machine.yaml`](../../examples/workflow/bootstrap-then-machine.yaml)
creates a machine with the user-data a cloud-init document compiles to.

## Common infrastructure types

`network`, `subnet`, `firewall`, `address`, `vm`, `disk`, `objectStore`, `dnsRecord` and `kubernetesCluster` are Meridian's own types,
and this target turns each into the resources of the AWS, Azure or Google provider
([the common infrastructure types](../reference/dsl/common-infrastructure-types.md)
has every param and mapping). They are mixed freely with Terraform's own
types. The cloud is the one named in `spec.settings`, or the one whose provider
the document configures:

```yaml
spec:
  target: terraform
  settings:
    cloud: azure            # or aws, gcp; optional when only one provider is configured
    location: westeurope    # Azure: where a common resource goes unless it says
    resourceGroup: web-prod # Azure: required
```

| Common type | AWS | Azure | Google Cloud |
|---|---|---|---|
| `network` | `aws_vpc` | `azurerm_virtual_network` | `google_compute_network` |
| `subnet` | `aws_subnet`; when public, an internet gateway, a route table and a route | `azurerm_subnet` | `google_compute_subnetwork` |
| `firewall` | `aws_security_group` and one rule resource per rule | `azurerm_network_security_group` and one `azurerm_network_security_rule` per rule | one `google_compute_firewall` per rule, plus a deny-all egress rule when there are out rules |
| `address` | `aws_eip` | `azurerm_public_ip` | `google_compute_address` |
| `vm` | `aws_instance`, an `aws_key_pair`, a `data.aws_ami` lookup, an `aws_eip_association` | `azurerm_linux_virtual_machine`, an `azurerm_network_interface` and its firewall association | `google_compute_instance`, tagged for its firewalls. Its `name`, given or not, has `_` changed to `-`; other types use a given `name` as written. With a `disk` attached, `lifecycle.ignore_changes = [attached_disk]` |
| `disk` | `aws_ebs_volume` and an `aws_volume_attachment` | `azurerm_managed_disk` and an `azurerm_virtual_machine_data_disk_attachment` | `google_compute_disk` and a `google_compute_attached_disk` |
| `objectStore` | `aws_s3_bucket`, and `aws_s3_bucket_versioning` | `azurerm_storage_account` and an `azurerm_storage_container` | `google_storage_bucket` |
| `dnsRecord` | `aws_route53_record` and a `data.aws_route53_zone` lookup | `azurerm_dns_<type>_record` | `google_dns_record_set` and a `data.google_dns_managed_zone` lookup |
| `kubernetesCluster` | `aws_eks_cluster`, two `aws_iam_role`s with their policies, and an `aws_eks_node_group` per pool | `azurerm_kubernetes_cluster`, an `azurerm_kubernetes_cluster_node_pool` per pool after the first, and an admin `azurerm_role_assignment` | `google_container_cluster` and a `google_container_node_pool` per pool |

The rules and routes are separate resources rather than the inline
`ingress`, `route` or `security_rule` blocks. Those are "attributes as blocks"
in the providers, which Terraform's JSON syntax would need written out in full.
Examples: [`examples/common/web-aws.yaml`](../../examples/common/web-aws.yaml)
[`web-azure.yaml`](../../examples/common/web-azure.yaml) and [`web-gcp.yaml`](../../examples/common/web-gcp.yaml). The OpenTofu target
takes the common types too, with the same mapping and settings.

## References

`${web_vm.public_ip}` becomes `aws_instance.web_vm.public_ip` (`data.aws_ami.ubuntu.id` for
a data source). Unknown ids are compile errors.

## Why the output is JSON

The output is Terraform's JSON syntax (`main.tf.json`), not HCL, so blocks and map arguments
compile correctly without the provider's schema.

## Notifications

Only `replace` on a managed resource, compiled to `replace_triggered_by`, with a warning.
The plan shows "must be replaced".

```yaml
- id: launch_config
  type: aws_launch_template
  params: {...}
  notifies:
    - resource: web_vm
      action: replace
```

## Example

[`examples/terraform/web-vm.yaml`](../../examples/terraform/web-vm.yaml) compiles to
[`web-vm.main_tf_json`](../../plugins/terraform/testdata/web-vm.main_tf_json). The instance:

```yaml
- id: web_vm
  type: aws_instance
  params:
    ami: ${ubuntu.id}
    instance_type: t3.small
    vpc_security_group_ids: ["${web_sg.id}"]
```

```json
"aws_instance": {
  "web_vm": {
    "ami": "${data.aws_ami.ubuntu.id}",
    "instance_type": "t3.small",
    "vpc_security_group_ids": ["${aws_security_group.web_sg.id}"]
  }
}
```

## Adopting what exists

A resource's `adopt` is the provider's own import identifier of a thing that
already exists. The target compiles it to an `import` block, so Terraform takes the
thing into its state on the next apply instead of creating it:

```yaml
    - id: logs
      type: aws_s3_bucket
      adopt: example-logs
      params:
        bucket: example-logs
```

```json
"import": [
  { "id": "example-logs", "to": "aws_s3_bucket.logs" }
]
```

- `meridian plan` reports the resource as `adopt`, or as `update` with
  `adopted` in its summary when the params differ from what exists. After the
  apply the block does nothing, so it can stay.
- Only a managed resource can be adopted. `adopt` on a provider, a backend, a
  `data.<type>`, a module, a variable or a local is refused with
  `invalid-adopt`.
- The identifier is the one `terraform import` takes for that type, as the
  provider's documentation gives it. It may be placed from data:
  `adopt: "${{ data.bucket }}"`.
- Import blocks need Terraform 1.5 or later.

See [`examples/terraform/adopt.yaml`](../../examples/terraform/adopt.yaml).

### Moving to another tool

The plugin reports what it manages, read from `terraform show -json`: each
managed resource's `id`, by resource id. [`meridian retarget`](../operations/retargeting.md)
uses it to write `adopt:` when a document moves to another tool.

## Importing

`meridian import --from terraform DIR` reads `*.tf` and `*.tf.json` into one document
([guide](../operations/importing.md)). `*.tfvars` are reported, not read. `--from` picks
Terraform or OpenTofu.

| In the configuration | In the document |
|---|---|
| `resource "aws_instance" "web"` | a resource of type `aws_instance` with the id `web` |
| `data "aws_ami" "ubuntu"` | type `data.aws_ami` |
| `module "vpc"` | type `module` |
| `variable "region"` | type `variable`; its `type`, `default`, `description`, `sensitive`, `nullable` and `validation` are its params |
| `locals { a = 1, b = 2 }` | one resource of type `local` for each value, with the param `value` |
| `provider "aws"` | type `provider`. `source` and `version` come from `required_providers`. A provider with an `alias` gets the id `<name>_<alias>` |
| `terraform { backend "s3" {} }` | type `backend`, with the id `s3` |
| `output "address"` | an entry of `spec.outputs` |
| `depends_on = [aws_vpc.main]` | `dependsOn`, unless a reference already implies the order |
| `lifecycle { replace_triggered_by = [...] }` | `notifies` with the action `replace`, on the resource that triggers |
| `aws_vpc.main.id`, `var.region`, `local.tags`, `module.vpc.id`, written as a value or inside a string | `${main.id}`, `${region}`, `${tags}`, `${vpc.id}`: a reference to the document's resource of that id |
| The same addresses inside a larger expression, such as `merge(local.tags, {...})` or a conditional | kept as Terraform's own addresses inside `${...}`, which the compiled configuration carries unchanged. A renamed resource is renamed there too |
| `count`, `for_each`, `dynamic` blocks, functions, `each.key`, `count.index` | kept as written. They are Terraform expressions and the compiled configuration carries them unchanged |

Nested blocks become mappings; repeatable ones lists of mappings. Reported:

| In the configuration | What happens | Level |
|---|---|---|
| Two things with the same name, such as `aws_instance.web` and `aws_eip.web` | A document's ids are unique, so the second is renamed `web_aws_eip` and every reference follows. The note gives the `terraform state mv` command that tells an existing state about the new address; without it the resource is destroyed and created again | changed |
| `moved`, `import`, `removed` and `check` blocks | Left out. The first three change what the state records and are done once with the tool; a check has no counterpart | not translated |
| `terraform { required_version }` | Left out. Pin the binary Meridian runs instead | not translated |
| `terraform { cloud {} }` | Left out. Meridian runs the tool itself | not translated |
| An output's `description` and `sensitive` | Left out: a document's output is a name and a value. Without `sensitive` the value is shown in plans and logs unless what it reads is itself sensitive | not translated |
| A template directive, `%{ if ... }` | The string is carried as written and marked: check it | not translated |
| An override file, `override.tf` or `*_override.tf` | Read as an ordinary file, so a block it overrides appears twice. Merge it by hand | changed |
| A provider required and never configured | A `provider` resource with only its source and version | note |
| `.terraform.lock.hcl` | Not read. The tool writes a new lock file where Meridian runs it | note |

Round-trip test: [`web-vm/`](../../plugins/terraform/testdata/import/web-vm),
[`web-vm.expected.tf.json`](../../plugins/terraform/testdata/import/web-vm.expected.tf.json),
[`web-vm.meridian.yaml`](../../plugins/terraform/testdata/import/web-vm.meridian.yaml),
[`web-vm.notes`](../../plugins/terraform/testdata/import/web-vm.notes).

## Running

| | |
|---|---|
| Plan | `terraform init`, then `terraform plan -json -out=meridian.tfplan`, then `terraform show -json` to read it. An update's summary names the top-level attributes it changes (`azurerm_container_app, changes ingress, template`), never their values |
| Apply | the same plan, then `terraform apply -json meridian.tfplan`, then `terraform output -json` |
| Destroy | `terraform init`, `terraform plan -json -destroy -out=meridian.tfplan`, `terraform show -json`, then `terraform apply -json meridian.tfplan`; `plan --destroy` stops after `show` |
| `MERIDIAN_TERRAFORM` | the program to run, when it is not `terraform` on `PATH`; set it to `tofu` for OpenTofu |
| `MERIDIAN_TERRAFORM_ARGS` | arguments added to `init`, `plan` and `apply`, split like a shell command line (quotes hold a word together): `-parallelism=4`, `-lock-timeout=30s`. The calls that read the saved plan and the outputs get none |

Settings can also go in `meridian.yaml` under `spec.settings.terraform`; the environment
wins. See the [plugin settings reference](../reference/plugin-settings.md#terraform).

The apply applies exactly the plan shown. State lives in the `backend`, or a local file
under the state directory; keep it. Sensitive outputs are never printed.

A [secret](../reference/dsl/secrets.md#handing-a-secret-to-a-tool) compiles to
`${var.meridian_secret_<name>}`, declared `sensitive`. The value goes in a private
variables file passed as `-var-file`, removed after planning; the plan file is removed after
use. A [saved plan](../operations/pull-requests.md) keeps no plan file for such a stage, so
apply plans again. State holds the arguments, so use a `backend` that protects it.

[`--tool-debug`](../reference/cli.md#asking-a-tool-for-more-output) sets `TF_LOG` to `INFO`, `DEBUG` or `TRACE` on every `terraform` call; the log goes to standard error, beside the JSON.

## Reading a failure

`plan` and `apply` run with `-json`. The terminal shows each line's message;
an error diagnostic becomes a [resource failure](../reference/state.md#resource-failures):

| From the diagnostic | Becomes |
|---|---|
| `address` | the resource: `aws_s3_bucket.logs` is `logs`; a module, data source or indexed address is kept whole |
| `summary` | the summary |
| `detail` | the detail |
| words in either | the cause: `unreachable` (no such host, connection refused), `auth-failed` (credentials, 401/403), `dependency-missing` (provider or module not installed), `timed-out`; otherwise `resource-failed` with an address, `invalid-config` in a plan without one, `unknown` |

## Credentials

`spec.endpoint` names the [credential](../reference/dsl/credentials.md#reaching-a-cloud-as-a-credential)
the cloud is reached as. The AWS, Azure and Google providers read their login from the environment, so an `aws`, `azure` or `gcp` credential reaches each of `terraform init`, `plan`, `show`, `apply` and `output` there:

```yaml
spec:
  target: terraform
  endpoint:
    type: cloud
    credential: prod
  secrets:
    - name: aws_secret_key
      from: env
      key: PROD_AWS_SECRET_KEY
  credentials:
    - name: prod
      type: aws
      accessKeyId: AKIAIOSFODNN7EXAMPLE
      secretAccessKey: ${{ secret.aws_secret_key }}
      region: eu-west-1
  resources:
    - id: logs
      type: aws_s3_bucket
      params:
        bucket: shop-logs
```

| Credential | Plain fields, as variables | Secret fields |
|---|---|---|
| `aws` | `accessKeyId` as `AWS_ACCESS_KEY_ID`, `profile` as `AWS_PROFILE`, `region` as `AWS_REGION` and `AWS_DEFAULT_REGION` | `secretAccessKey` as `AWS_SECRET_ACCESS_KEY`, `sessionToken` as `AWS_SESSION_TOKEN` |
| `azure` | `clientId` as `ARM_CLIENT_ID`, `tenantId` as `ARM_TENANT_ID`, `subscriptionId` as `ARM_SUBSCRIPTION_ID`, `managedIdentity: true` as `ARM_USE_MSI=true` | `clientSecret` as `ARM_CLIENT_SECRET`; `certificate` in a private file named by `ARM_CLIENT_CERTIFICATE_PATH` |
| `gcp` | `project` as `GOOGLE_PROJECT` and `CLOUDSDK_CORE_PROJECT`, `impersonate` as `GOOGLE_IMPERSONATE_SERVICE_ACCOUNT` | `serviceAccountKey` in a private file named by `GOOGLE_APPLICATION_CREDENTIALS` |

- **In the tool's environment, and nowhere else.** The providers take a login from
  the environment, from their own files under your home directory, or from the
  machine's metadata service; Meridian holds the credential in protected memory and
  writes nothing under your home, so the environment is the way: rank 4 of the plan's
  [channels](../reference/dsl/secrets.md#handing-a-secret-to-a-tool), the last it
  allows, taken because the providers take a value no other way. The value goes from
  protected memory into the process's environment as it is spawned, and is copied
  nowhere else by Meridian. It is never on the command line, in the compiled files or
  in a file Meridian keeps. The plan line says so: `as prod (aws, region eu-west-1),
  in the tool's environment`.
- **What that means.** Another process of yours can read a running tool's environment
  (`/proc/<pid>/environ`), and everything the tool starts, such as a provider plugin,
  inherits it. That is the same exposure as exporting the variables in a shell before
  running the tool by hand, and no more.
- **A file where a provider reads one.** A `gcp` `serviceAccountKey` and an `azure`
  `certificate` are written to a file only you can read, held in memory where the
  system allows, and the environment names its path (`GOOGLE_APPLICATION_CREDENTIALS`,
  `ARM_CLIENT_CERTIFICATE_PATH`). The file is removed when the stage ends.
- **`from: ambient`** names the identity without Meridian holding any of it: the
  tool finds the login as it does today. The plain fields are still told, so an
  ambient `aws` credential with a `profile` sets `AWS_PROFILE` for the run.
- **Refused at compile**, rule `unsupported-credential`: a credential of a type the
  tool does not reach a cloud as, an `aws` `roleArn` (the SDKs assume a role through
  a profile that names it; declare that profile), and a plain field with a line break
  in it.

The compiled files hold nothing of the credential, and the plan and the run record
name it (`prod (aws, region eu-west-1)`) and nothing more. Outputs read on their own
(`meridian outputs`) are read with no credential; a backend that needs the cloud's
login to read the state is read right after the apply, inside it.


## Editor schemas

`meridian schema sync` writes a configuration requiring the documents' providers (each
`provider`'s `source` and `version`, or `hashicorp/<name>`), runs
`terraform init -backend=false` and reads `terraform providers schema -json`
([Tool schemas](../tooling/schema-sync.md)).

| | |
|---|---|
| Described in full | the `<provider>_<type>` and `data.<type>` types the documents use: every attribute with its type, whether it is required, optional or set by the provider, sensitive or deprecated; every nested block; and Terraform's meta-arguments `count`, `for_each`, `provider`, `lifecycle`, `provisioner` and `connection` |
| Listed by name | every other resource and data source of those providers, with its description, and `terraform_data` |
| Pinned | each provider's version, from the `.terraform.lock.hcl` that `init` writes in the work directory |

Optional-and-computed attributes may be written; computed-only ones such as `arn` are read
with `${id.arn}`.

CI runs the runner against `terraform` 1.13 and `tofu`: plan, apply, in-sync, update,
replace, outputs, a refused configuration and a secret. They use `terraform_data` and local
state; cloud providers are untested. See [Real-tool tests](../contributing/real-tool-tests.md).

## Inspecting one resource

[`meridian inspect`](../reference/cli.md#inspect) reads the resource named by its id:

| Answer | From |
|---|---|
| actual | `terraform show -json`: the recorded values of the root-module resource of that name; a value the state marks sensitive is `(sensitive)` |
| as declared | `terraform plan -target=ADDR -detailed-exitcode -lock=false` of the compiled configuration: exit 0 yes, 2 no. `-target` includes what the resource depends on |

It writes the configuration as a plan does, and never the state. A resource with `count` or
`for_each` is not found by its id.
