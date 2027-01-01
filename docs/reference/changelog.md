# Changelog

What each release changed. Versions follow [compatibility](compatibility.md); the plugin SDK
and protocol numbers are on that page.

## Unreleased

- `hyperv` gains the types `vmNetworkAdapter` (a second or a third adapter on a machine, with a
  fixed `macAddress` when the document asks for one) and `vmCheckpoint` (`Checkpoint-VM`). Both
  are found by their machine's name and their own, so two with one name on two machines are two
  objects, and `destroy` removes them before the machine they belong to
  ([target: `hyperv`](../targets/hyperv.md); issue 394, part 2).
- `meridian import --from-cloud azure --scope GROUP` reads a live resource group through
  Resource Graph and writes a `bicep` document in which every resource adopts its ARM id:
  plain networks, subnets and addresses as the common types, the rest as Azure's own types
  with their properties. Read-only, with an `azure` credential from `meridian.yaml`, whose
  `spec.credentials` now takes `aws`, `azure` and `gcp`. `import --out --output json` prints
  one object. The cloud transport moved into the new `meridian-cloud` crate (issue 443 part
  1, decision 0117).
- Default tags: `spec.settings.tags` goes on every common infrastructure resource that
  carries tags (AWS tags, Azure tags, Google Cloud labels), under the resource's own, on
  Terraform, OpenTofu, Pulumi, Bicep, ARM and CloudFormation. A Google Cloud tag that is not a
  valid label is refused as `invalid-label` (issue 441, decision 0116).
- Pulumi: the common infrastructure types compile to Google Cloud with the `gcp` package
  (`spec.settings.cloud: gcp`, or a document that uses `gcp:` resources or config), with the
  Terraform `google` column's resources, sizes, images and refusals (issue 435).
- Common `firewall`: a rule with protocol `any` and a `port` is refused on every cloud
  (`invalid-param`); name `tcp` or `udp`, or leave the port out. Google Cloud: a `vm` that a
  `disk` attaches to ignores `attached_disk` (Terraform, OpenTofu) or `attachedDisks`
  (Pulumi) changes, so a refresh does not plan to detach the disk (issue 460).
- Layered data: a [`Data` document](dsl/data.md) lists the layers, least specific first, and
  how each key merges (`replace`, `deep`, `append`, `append` with `unique`), as Datum's
  `Datum.yml` does. `compile`, `plan`, `apply`, `inspect` and `meridian test` merge its layers
  under `--data` and `--set` and check the compile rules beside it.
  [`meridian explain KEY`](cli.md#explain) shows each layer's value. `--hierarchy` on
  `rules check` takes a Data document. Without one, data merges as before (issue 448 part 1,
  decision 0096).
- Layered data merge rules: `prepend`, `mergeByKey` with `key`, `forbid`, `sortBy`,
  `nulls: remove` and `final`, for a top-level key or a dotted path with `*`
  (`services.*.ports`). Layers may hold `$replace`, `$unset`, `$append` and `$prepend`.
  `explain` shows the rule of the path. `hierarchy.yaml` gains `prepend`, `merge-by-key` and
  `forbid`, and `append` merges mappings key by key (issue 448 part 2, decision 0097).
- [`forEach`](dsl/templates.md) repeats a resource once per item of a list or mapping, with
  `each.key`, `each.value` and `each.index`; `when` is decided per item. `file('path')` reads
  text beside the document and `template('path', vars)` renders it with `${{ }}`, `for` and
  `if` blocks. Paths may not leave the document's directory (issue 448 part 3, decision 0098).
- `spec.parameters`: typed values a document asks for, read as `param.<name>`. Each takes
  a `type` and may add a `default`, `enum`, `pattern`, `min`, `max`, `minLength`,
  `maxLength`, `items`, `properties`, `required`, `validate` rules, `final`, `sensitive`
  and `deprecated`. Values are given with `--param`, `MERIDIAN_PARAM_<NAME>` or
  `--param-file`. A name no document declares is an error, and every problem is reported at
  once (issue 448 part 4, decision 0099).
- `spec.functions`: named calculations with `args` and a `result` expression, called like a
  built-in from any expression of the document. Calls that circle are refused at
  `validate`, and one expression makes at most 100,000 calls (issue 448 part 4).
- `kind: Definitions`: parameters, functions, variables, conditions, secrets and credentials
  every document of a run reads. A document's own declaration is used over a shared one,
  with a note; `final` refuses it (issue 448 part 4, decision 0100).
- Variables written in full take `final` and a parameter's checks (`type`, `enum`, `pattern`,
  `min`, `max`, ...), checked on the worked-out value. Named conditions take a long form with
  `value`, `description` and `final`.
- `Data` layers take several files with `paths` (a list, or globs in name order) and a
  condition with `when`, over the command line's values as `input.<key>` (issue 448 part 6, decision 0105).
- `spec.extends`: a document written as an overlay on another of the run. Resources merge by
  `id` (params deep, `remove: true` drops one), declarations by name; a base that is extended
  is not run on its own; a base's `final` declarations cannot be declared again (issue 448
  part 6, decision 0106).
- A parameter nothing gives is looked up in the data as `data.<document>.<name>`, before its
  default. The data never gives a `final` or `sensitive` one (issue 448 part 6, decision 0107).
- `kind: Inventory` and `spec.endpoints`: a ResourceSet runs on each chosen endpoint as an
  instance `<document>@<endpoint>`, reading `endpoint.name`, `.address`, `.labels`, `.vars` and
  `.groups` (issue 448 part 6, decision 0108).
- Data per endpoint: each instance reads the data its endpoint resolves. Layer paths read
  `%{endpoint.name}`, `%{endpoint.labels.<key>}` and `%{endpoint.vars.<key>}`; a layer's `when`
  reads `endpoint.*`. `meridian explain --endpoint NAME` (issue 448 part 6, decision 0109).
- `from:` layers in a `Data` document: `from: env` with a `prefix`, or a plugin's data source
  (a new optional `DataSource` plugin service; `Plugin::with_data_source`) (issue 448,
  decision 0114).
- `apply` destroys an instance its endpoint's data no longer assigns, once the rest of the
  apply succeeds; `plan` names it and `apply --keep-unassigned` leaves it. A configuration
  management document on endpoints now stores a teardown for each instance (issue 448,
  decision 0115).
- `spec.endpoints.assign: data.configurations`: each endpoint's data lists the documents it
  runs, as Datum's `Configurations` (issue 448 part 6, decision 0110).
- Modules ship composites (`composites/`) and functions (`functions/`), named
  `<module>::<name>`: `composite: acme/web::site`, `port_files: {from: acme/web::port_files}`.
  A shipped function reads only its arguments and `meridian` (issue 448 part 5, decision 0103).
- `include`: a resources entry that places the resources an expression, usually one of the
  document's functions, builds. What it gives is placed literally; `when`, `forEach`,
  `runtimeWhen`, `adopt` and `composite` are refused in it (issue 448 part 5, decision 0104).
- `kind: Composite`: a named group of resources with parameters, used in a document as one
  resource with `composite:` and `with:`. Its resources are named `<instance>_<id>`; edges
  to and from the instance reach all of them; a composite reads only its parameters, its
  own functions and `meridian` (issue 448 part 5, decision 0101).
- `spec.requires`: the Meridian version, environment variables, data keys, target plugins,
  a target tool's version range and programs on `PATH` a run must have, checked before
  anything is resolved, everything unmet named at once. Nothing named is run (issue 448
  part 4, decision 0100).
- `meridian describe`: what each document asks for and declares, its parameters with their
  types, defaults and checks, and its functions, variables, conditions, secrets and
  credentials, without reading a secret.
- Layered data and templates are hardened: an id a `forEach` places is letters, digits, `_`,
  `-` and `.`; a `forEach` repeats 10,000 items at most and a template renders 16 MiB at most;
  a layer file is 16 MiB at most and may not be a link out of the repository. A resource that
  names a `forEach` item its `when` left out says so. New tests cover code execution through
  data on every target, path escapes, limits and secrets (issue 448).
- Text placed from data can no longer reach a tool's expressions on three targets. On Pulumi
  every literal `$` is now written `$$`, since Pulumi reads `$$` as `$`, which let `$${` from
  data become a live `${`. On Podman a placed `%` or `$` is doubled for systemd in every setting,
  not only in maps. On Nomad a placed `{{` in a template body is written `{{ "{{" }}`. In a
  Podman map value `%%` and `$$` now mean one `%` and one `$` (issue 448).
- New common infrastructure type `kubernetesCluster`: EKS, AKS and GKE with node pools, a
  version, a subnet and a private API, on Terraform, OpenTofu, CloudFormation, Bicep, ARM and
  Pulumi (AWS, Azure). It promises `endpoint`, `ca`, `name` and `location`
  ([`kubernetesCluster`](dsl/common-infrastructure-types.md#kubernetescluster); issue 438).
- `kubernetes` and `helm` deploy to a cluster another document makes:
  `spec.endpoint: {type: cluster, from: infrastructure, ref, cluster, credential}` with an
  `aws`, `azure` or `gcp` credential. Meridian reads the cluster's address and certificate
  authority from that document's outputs and writes a kubeconfig with no token, whose user is
  `aws eks get-token`, `kubelogin` or `gke-gcloud-auth-plugin`. New plugin capability
  `cluster_credentials` ([credentials](dsl/credentials.md#a-cluster-another-document-makes),
  [decision 0091](../decisions/0091-a-cluster-from-infrastructure-is-reached-as-a-cloud-identity.md)).
- Bicep and ARM: what-if's defaults on a Service Bus queue (`autoDeleteOnIdle`,
  `duplicateDetectionHistoryTimeWindow`, `maxMessageSizeInKilobytes` and the rest) and on a
  storage account's `queueServices` are no change, nor is a removed map that holds only defaults.
- `vsphere` and `hyperv` are marked experimental: neither has run against a real vCenter or
  Hyper-V host yet. Every compile warns so, and the README, target pages and graphics say it.
- Terraform and OpenTofu: an update's plan summary names the top-level attributes it changes,
  such as `update web: azurerm_container_app, changes ingress, template`; a `drift: none`
  failure shows them.
- `meridian test` and `meridian lab`: a false comparison in `assert` shows both sides, as in
  `assert stages.app.outputs.status == '200': false (left "404", right "200")`
  ([assertions](testing.md#assertions)).
- Quick start: `quickstart.sh` (a release file) installs Meridian, uses `terraform` or `tofu` or
  installs OpenTofu, and runs two new commands. [`meridian init`](cli.md#init) writes a starter
  project with one resource that costs nothing on AWS, Azure, Google Cloud or this machine,
  reached with the sign-in the shell already has. [`meridian doctor`](cli.md#doctor) checks each
  target's plugin and tool, the cloud sign-in and the state directory, read-only (issue 218,
  part 1). Both say that logs stay on the machine. `meridian bug-report --show` prints what the
  archive would hold and writes nothing; the archive writes the home directory `~`
  ([quick start](../quickstart/quickstart.md)).
- A plugin that hangs no longer hangs `meridian`: `emit` and `import` have a 120 s deadline,
  `export_schemas` 900 s, `outputs` 60 s, `identifiers` and `inspect` 600 s. Past it the call
  fails with one line naming the call, the target and the seconds waited; a failed `outputs`
  read in `plan` or `apply` is a warning
  ([deadlines](../contributing/writing-a-plugin.md#deadlines),
  [decision 0082](../decisions/0082-every-unary-plugin-call-has-a-deadline.md)).
- New target [`hyperv`](../targets/hyperv.md): an Infrastructure document for a Hyper-V host,
  with the types `vmSwitch`, `vhd` and `virtualMachine`. Meridian plans it from what Hyper-V's
  cmdlets report and applies it through `pwsh`; apply waits for each running machine's address,
  and destroy removes objects last first, keeping a `vhd` the document only uses
  ([decision 0077](../decisions/0077-hyper-v-is-planned-by-meridian-from-its-own-cmdlets.md)).
- The infrastructure as code reference compares the two on-premises targets, `vsphere` and
  `hyperv` ([virtual machines on your own hosts](dsl/infrastructure-as-code.md#virtual-machines-on-your-own-hosts)).
- `meridian lab run`: its first line gives the cell count and `spec.concurrency`
  (`run l1, 3 cells, 1 at a time`); it gave the cell count as the concurrency.
- New target [`vsphere`](../targets/vsphere.md): an Infrastructure document for VMware vSphere,
  compiled for the hashicorp/vsphere provider and run with `tofu`; types are the provider's
  without `vsphere_`. `spec.endpoint` takes the on-premises types `vcenter` and `hyperv`, with a
  new `server` field; plugins declare them with the `onprem_credentials` capability (protocol
  field, additive) and read the server in `ResourceGraph.endpoint`
  ([on-premises endpoints](dsl/credentials.md#reaching-an-on-premises-endpoint),
  [decision 0078](../decisions/0078-an-on-premises-endpoint-is-a-kind-per-vendor-with-a-server.md)).
- New target `nomad` (container orchestration): a `job` resource compiles to Nomad's JSON job
  specification, every field name checked; plan with `nomad job plan`, apply with
  `nomad job run -check-index`, jobs registered one at a time in `dependsOn` order and waited for
  (`wait-timeout`), `restart` notifies run as `nomad job restart`, outputs read from
  `nomad job status -json` ([nomad](../targets/nomad.md),
  [decision 0083](../decisions/0083-nomad-registers-jobs-in-order-and-meridian-restarts-them.md)).
- Terraform and OpenTofu: a data source named as its provider, such as `data.http` or
  `data.external`, is accepted; it was refused as not a Terraform type
  ([Terraform](../targets/terraform.md#what-a-document-looks-like)).
- CloudFormation: `meridian lint` and the language server take `Custom::<Name>` types, as
  compile already did.
- **Breaking:** a credential's `password` or `passphrase` is refused unless the credential says
  `allowPassword: true` (rule `password-not-allowed`,
  [decision 0047](../decisions/0047-credentials-come-from-providers-and-passwords-only-on-request.md)).
  This covers `ssh`, `usernamePassword` and `registry` credentials in documents and in a project
  manifest's registry logins. To keep a password, add `allowPassword: true` to its credential; the
  plan line then names it with a not-best-practice warning
  ([passwords](dsl/credentials.md#passwords-allowpassword)).
- `meridian test`: a lifecycle case's `verify.endpoints` reads the case report each deployed
  service serves, by `url` or by a `command` such as `kubectl exec` or `ssh`, and checks every
  case by name; `require` and `wait` per endpoint. Each case is its own line, JSON entry
  (`endpoints`), JUnit `testcase` and `lab report` row; assertions read `endpoints.<name>`
  ([testing](testing.md#endpoints),
  [decision 0076](../decisions/0076-a-lifecycle-case-reads-each-case-a-deployed-service-reports.md)).
- Bicep and ARM: a common `vm` no longer plans an update on its network interface after a deploy
  (Azure's interface defaults such as `kind` and `allowPort25Out`, and each `ipConfigurations` item's filled-in address, version and
  `primary` are no change; a list change is read item by item). Destroy deletes a resource only
  after everything the deployment record says depends on it, so a vm goes before its interface
  and the interface before its network and firewall, and tries a delete again while Azure says the
  resource is still in use. A vm's OS disk and interface are written with `deleteOption: Delete`
  and go with the vm. A lifecycle drift failure now names the properties that change
  ([Bicep](../targets/bicep.md#running), [ARM](../targets/arm.md)).
- Bicep and ARM: a plan after a deploy no longer reports Azure's defaults on subnets,
  `blobServices` and blob containers, or read-only properties, as updates; an update names the
  properties that change. A subnet is written with `privateEndpointNetworkPolicies: Disabled` and a
  container with `publicAccess: None`, Azure's own settings, which what-if otherwise reads as changes. Destroy deletes a child with its parent, so an `objectStore`'s
  `blobServices/default` no longer fails it ([Bicep](../targets/bicep.md#running),
  [ARM](../targets/arm.md)).
- `lab sweep --by-tag --provider gcp` finds Google Cloud resources by the lab's labels (Cloud
  Asset Inventory) and deletes Compute Engine resources and Cloud Storage buckets; `--project`
  names the projects ([lab](../operations/lab.md#finding-what-a-lost-state-directory-left),
  [decision 0072](../decisions/0072-a-sweep-by-tag-deletes-by-cloud-id-and-never-runs-a-plugin.md)).
- `lab run` destroys what its cells left at its end and exits `1` on any such leak; its JSON
  gains `swept`, `summary.leaks` and `summary.leftUp` ([lab](../operations/lab.md)).
- Fixed: `destroy` on `salt` now finds its inverse state file; it is written to
  `states/<document>/destroy.sls`, the file Salt reads for `<document>.destroy`
  ([Salt](../targets/salt.md)).
- Fixed: `destroy` of a DSC v2 `Registry` resource whose `Key` names the hive in full
  (`HKEY_LOCAL_MACHINE\...`) no longer fails with "Cannot find path"; the inverse writes the hive
  as a drive (`HKLM:\...`) ([DSC](../targets/dsc.md#destroy)).

## 0.2.0 (2026-12-26)

Core `0.2.0`, plugin SDK `0.1.0`, plugin protocol `2`, language `meridian/v1`. A plugin built
for 0.1.0 still loads: every protocol addition is optional.

### Upgrading from 0.1.0

| What changed | What to do |
|---|---|
| `packageRepository`, `cron` and `mount` are shared types on every configuration management target. On Puppet, OpenVox, Chef and Salt the bare word used to be the tool's own type | write `native/cron`, `native/mount` and so on for the tool's own type ([resource types](resource-types.md)) |
| DSC takes its runner settings from `spec.settings`, not from a resource | move them ([DSC](../targets/dsc.md), [decision 0031](../decisions/0031-tool-wide-settings-live-under-spec-settings.md)) |
| A YAML tag is refused, and `08` is read as text | remove the tag; write `8` where a number was meant ([YAML pitfalls](dsl/yaml-pitfalls.md), [decision 0027](../decisions/0027-yaml-tags-are-refused-and-08-is-text.md)) |
| The params of a shared type are checked once, strictly, for their kind | fix the param the compile names ([decision 0024](../decisions/0024-shared-param-kinds-are-checked-once-strictly.md)) |
| `data.meridian` is reserved for the run id | rename a `--data` or `--set` key called `meridian` ([`--run-id`](cli.md#options)) |
| Errors carry fixed codes and refusals one rule name each | match on the code or rule, not the message ([error codes](errors.md), [refusal rules](refusal-rules.md)) |

A Puppet document from 0.1.0 that used Puppet's own `cron`, and the same in 0.2.0:

```text
# 0.1.0                                # 0.2.0
- id: logrotate                         - id: logrotate
  type: cron                              type: native/cron
  params:                                 params:
    command: /usr/sbin/logrotate            command: /usr/sbin/logrotate
    hour: 2                                 hour: 2
```

Or move it to the shared `cron`, which compiles for every configuration management target
and needs a `name` ([`cron`](resource-types.md#cron)). Mixed documents, shared and native
types together: [configuration management](dsl/configuration-management.md#native-types-beside-the-shared-types),
[infrastructure as code](dsl/infrastructure-as-code.md#common-types-beside-the-native-ones).

### Running

- `meridian destroy` removes what was applied, last stage first, on every target that can;
  `plan --destroy` previews it ([destroying](../operations/destroying.md), decision 0048). A
  configuration management target destroys by applying the document's inverse, stored beside
  the applied document and compiled from what the apply compiled (decisions 0061, 0062, 0074).
  An adopted resource is removed like one Meridian made (0067).
- `adopt` on a resource takes an existing thing under management; Docker's `adopt: replace`
  removes a container and makes it again, asking first unless `--yes`
  ([adopting what exists](dsl/resources.md#adopting-what-exists), decisions 0042, 0060).
- `meridian retarget` moves a document to another tool ([retargeting](../operations/retargeting.md), 0043).
- `plan --out` and `apply --plan` apply exactly what was reviewed, on every target. A tool
  that saves no plan is planned again and must match; one that cannot say what it would change
  fails with `plan-unchecked` unless `--accept-unknown`
  ([a saved plan](../operations/pull-requests.md), decisions 0038, 0059).
- `--endpoint HOST` and `--resource ID` (with `--exact`) narrow a plan or apply; a target that
  cannot narrow its tool refuses ([options](cli.md#options), decision 0066).
- `dependsOn` and `notifies` can name a resource in another document with `document:`
  ([across documents](../concepts/dependencies.md#across-documents), decision 0068).
- Meridian runs a notify the tool cannot express, after the stage applies: on AWS through
  `aws`, on Azure through `az`
  ([Meridian-run notifies](../concepts/dependencies.md#meridian-run-notifies), decision 0056).
  Pulumi compiles a `replace` notify to `replacementTrigger`.
- Kubernetes applies `dependsOn` in waves and waits for rollouts, Jobs and CRDs between them;
  Helm installs one release per wave (decision 0057).
- `--tool-debug` asks each step's tool for its own debug output (decision 0046).
- `--run-id` and `meridian.run.id` name and tag what one environment makes (decision 0053).
- Ctrl-C stops a run cleanly, and `--stage-timeout` limits a tool that hangs (decision 0025).
- Every command prints one JSON object with `--output json`; `plan --detailed-exitcode` exits
  `2` when there are changes ([machine-readable output](cli-json.md), decision 0030).
- A run appends its events and is held to scale budgets (decision 0058).
- Cloud credentials reach Terraform, OpenTofu, Pulumi, CloudFormation and Packer from
  providers; Podman, Salt, Puppet, OpenVox and Chef get an SSH agent Meridian starts; Docker,
  Podman, Kubernetes and Helm get secrets ([credentials](dsl/credentials.md), decisions 0022,
  0028, 0029, 0047).
- cloud-init delivers a secret file over SSH, and the user-data waits for it (decision 0065).
- DSC applies a document with one PowerShell and, with a new enough runner, one `Set`.

### When something fails

- A failed resource is named with its machine and a fixed cause word
  ([failure causes](failure-causes.md), decision 0049).
- Each step's tool output is kept, masked: `meridian logs` and `meridian bug-report` (0044).
- `meridian diagnose` says what broke, where, and what to run next; `--against last-good|RUN`
  compares with an earlier run ([troubleshooting](../operations/troubleshooting.md), decisions
  0051, 0070).
- `meridian inspect` reads one resource as its tool sees it now, on every category (0052).

### Testing and labs

- `meridian test` runs `Test` documents; a lifecycle case provisions, verifies and always
  destroys ([testing](testing.md), decisions 0037, 0050).
- `meridian lab` runs a matrix of lifecycle environments side by side, tags what each makes,
  keeps each run in its own directory and reads it back with `lab report`; a cell that fails
  once and passes on rerun is flaky, not failed ([labs](../operations/lab.md), decision 0054).
- `lab sweep --by-tag --provider aws|azure` finds and deletes, by cloud id, what a lost state
  directory left; `--run` is required with `--older-than 0s` (decision 0072).
- `lab fault` proves a `Fault` document against a lifecycle case
  ([fault catalogue](fault-catalogue.md), decision 0063).

### Language and types

- Common infrastructure types `network`, `subnet`, `firewall`, `address`, `vm`, `disk`,
  `objectStore` and `dnsRecord` compile for Terraform and OpenTofu (AWS, Azure, Google Cloud),
  Pulumi (AWS, Azure), CloudFormation, Bicep and ARM
  ([common infrastructure types](dsl/common-infrastructure-types.md), decision 0040).
- Configuration management targets share nine types: `packageRepository`, `cron` and `mount`
  are new; `file` takes `state: link` and a `source` URL with a `sha256`
  ([resource types](resource-types.md)). On Ansible an absent `mount` unmounts and clears
  fstab.
- Ansible takes any module by its full name, and Puppet, OpenVox, Chef, Salt and cloud-init
  their tool's own types, beside the shared ones (decision 0032).
- `spec.settings` holds tool-wide settings; `meridian plugins --settings` lists them
  ([plugin settings](plugin-settings.md), decision 0023).
- `validate --portable` refuses a document that compiles for some targets only (a
  `runtimeWhen`, or a tool's own type, naming the shared type to use); the linter warns about
  a `runtimeWhen` (decision 0069).
- A lint for numbers YAML reads lossily; KYAML is accepted as input.

### Tools around the language

- `--analyze checkov,trivy` scans the compiled files and shows each finding at its document
  line ([analyzers](analyzers.md), decision 0039).
- Compile refusals come from one registry of rules, one name per mistake ([refusal rules](refusal-rules.md), 0034).
- `meridian mcp` serves the language to AI clients, read only ([MCP server](../tooling/mcp-server.md), 0035).
- Signed OCI schema bundles: `schema pack`, `sign`, `push`, `fetch`, and `schema sync` from a
  registry; schema exporters for every target
  ([schema bundles](../tooling/schema-bundles.md), decisions 0036, 0041).
- Inside a pipeline engine Meridian writes annotations and a job summary and checks ambient
  credentials ([running in a pipeline](../operations/running-in-a-pipeline.md), decision 0033).

### For plugin authors

Additions to protocol `2`, each optional ([compatibility](compatibility.md#plugin-protocol)):
`Runner.Destroy`, `Runner.Inspect`, `Runner.Identifiers`, `Runner.Act`, `RunError.failures`,
`Describe.tool_version`, `Describe.debug_levels`, `Capabilities.adopt`,
`Capabilities.narrow_endpoint` and `narrow_resource`, and saved-plan fields. `Runner.Check`
(decision 0064), `Runner.Facts` and `Runner.Probe` (decision 0071) are in the protocol and
SDK, but no command asks them yet ([writing a plugin](../contributing/writing-a-plugin.md)).
Analyzer plugins are a new kind.

### Releases

- A nightly pre-release of `main` ([nightly](../contributing/releasing.md#nightly), decision 0055).
- Homebrew, Scoop and winget manifests are sent from the Actions tab; listings start private
  (decision 0045).

## 0.1.0 (2026-11-18)

The first release: the `meridian/v1` language, eighteen target plugins across configuration
management, infrastructure as code, containerization and container orchestration, `validate`,
`compile`, `plan`, `apply`, `drift`, `rollback`, `import`, modules, plugin signatures, the
language server and the VS Code extension.
