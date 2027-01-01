# Capability matrix

What each target can express, as each plugin itself declares it. This page is
generated: `crates/meridian-cli/tests/capability_matrix.rs` writes it from the
plugins and fails when it is out of date, so it cannot drift from the code.

A cell that says **no** is not a missing feature waiting to be papered over.
A document that asks a target for something it cannot do is refused when it is
compiled, with the reason. Each target's own page says how it does what it can.

- **notifies** is *native* when the tool has its own way to react to a change,
  and *synthetic* when Meridian builds the reaction out of something else the
  tool has. A synthetic notify shows up in the tool's own output, and the
  target's page says what it looks like. *Meridian-run* means the plugin
  performs the action after the stage applies, when the tool can do neither.
  See [Meridian-run notifies](../concepts/dependencies.md#meridian-run-notifies).
- **runtimeWhen** is a condition the tool checks on the node at the moment it
  applies a resource.
- **plan** asks the tool what an apply would change, without changing it.
- **saved plan** is how `meridian apply --plan` holds the target to its
  plan, after checking the artifact hash: *yes*, the tool saves its own plan
  and applies exactly that; *guarded* (Meridian-run), the target is planned
  again and the apply refused when the changes differ. See
  [a saved plan](../operations/pull-requests.md).
- **outputs** are values a later stage of a workflow can read.
- **destroy** says `meridian destroy` removes what the stage applied. *yes*
  means the plugin compiles and applies the tool's own teardown; a plugin that
  answers **no** keeps its stages in place, because the tool keeps no record of
  what it made. See [Destroying what was applied](../operations/destroying.md).
- **inspect** says `meridian inspect` can read one resource of the target as
  it is now, without changing it. See [`meridian inspect`](cli.md#inspect).
- **inputs** says the target hands its tool the values a document's
  `spec.imports` brings from other documents, as the tool's own variables or
  parameters.
- **secrets** says a param may hold a secret: the target compiles a
  reference to it, never the value, and hands the value to its tool by a
  private channel when it runs. See
  [Secrets](dsl/secrets.md#handing-a-secret-to-a-tool).
- **credentials** says the target reaches its host as the credential
  `spec.targetHost.credential` names: it compiles the credential's plain
  fields, such as the user, and hands its secret fields to the tool by a
  private channel when it runs. See
  [Credentials](dsl/credentials.md).
- **cloud** says the target reaches its cloud as the credential
  `spec.endpoint.credential` names (an `aws`, `azure` or `gcp` credential):
  it hands the credential to its tool in the tool's own environment, the
  one way the providers take a login, and the plan line says so. See
  [Reaching a cloud as a credential](dsl/credentials.md#reaching-a-cloud-as-a-credential).
  *on-premises* says it reaches an on-premises endpoint instead (`vcenter`,
  `hyperv`), named by `spec.endpoint.server`, the same way. See
  [Reaching an on-premises endpoint](dsl/credentials.md#reaching-an-on-premises-endpoint).
  *cluster* says it is applied to a cluster another document makes, its token
  minted at run time from the cloud credential the document names. See
  [A cluster another document makes](dsl/credentials.md#a-cluster-another-document-makes).
- **adopt** is what the target does with a resource's `adopt`: *import*
  compiles it into the tool's own import, so the tool takes the existing
  thing into its state; *converge* means the tool keeps no state and makes
  the thing what the document says whether it existed or not, so `adopt`
  changes nothing; *replace* (the author writes `adopt: replace`) means the
  tool cannot take the existing thing as it is, so Meridian removes it and
  makes it again from the document; *no* refuses it. See
  [Adopting what exists](dsl/resources.md#adopting-what-exists).
- **import** is what `meridian import` can read of the tool's existing
  configuration and turn into a document for the target. See
  [Importing existing configuration](../operations/importing.md).
- **schemas** says the plugin exports its tool's own resource schemas, so
  `meridian schema sync` can cache them for the editor tools. See
  [Tool schemas](../tooling/schema-sync.md).

| Target | Category | Resource types | notifies | runtimeWhen | plan | saved plan | apply | destroy | outputs | inspect | inputs | secrets | credentials | cloud | adopt | import | schemas |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| [ansible](../targets/ansible.md) | configuration-management | `‹namespace›.‹collection›.‹module›`, `cron`, `exec`, `file`, `group`, `mount`, `package`, `packageRepository`, `service`, `user` | native | yes | yes | guarded | yes | yes | no | yes | yes | yes | yes | no | converge | Ansible playbooks and task files | yes |
| [arm](../targets/arm.md) | infrastructure-as-code | `‹Namespace›/‹type›`, `address`, `deployment`, `disk`, `dnsRecord`, `firewall`, `kubernetesCluster`, `network`, `objectStore`, `parameter`, `subnet`, `vm` | Meridian-run | no | yes | guarded | yes | yes | yes | yes | yes | yes | no | no | converge | no | yes |
| [bicep](../targets/bicep.md) | infrastructure-as-code | `‹Namespace›/‹type›@‹api-version›`, `address`, `deployment`, `disk`, `dnsRecord`, `firewall`, `kubernetesCluster`, `network`, `objectStore`, `subnet`, `vm` | Meridian-run | no | yes | guarded | yes | yes | yes | yes | no | yes | no | no | converge | no | yes |
| [chef](../targets/chef.md) | configuration-management | `‹resource›`, `cron`, `exec`, `file`, `group`, `mount`, `package`, `packageRepository`, `service`, `user` | native | yes | yes | guarded | yes | yes | no | yes | no | yes | yes | no | converge | no | yes |
| [cloud-init](../targets/cloud-init.md) | configuration-management | `‹module›`, `cron`, `exec`, `file`, `group`, `mount`, `package`, `packageRepository`, `service`, `user` | synthetic | no | yes | guarded | yes | no | yes | no | no | yes | no | no | no | no | yes |
| [cloudformation](../targets/cloudformation.md) | infrastructure-as-code | `‹Vendor›::‹Service›::‹Type›`, `Custom::‹Name›`, `address`, `disk`, `dnsRecord`, `firewall`, `kubernetesCluster`, `network`, `objectStore`, `stack`, `subnet`, `vm` | Meridian-run | no | yes | yes | yes | yes | yes | yes | no | yes | no | yes | no | no | yes |
| [docker](../targets/docker.md) | containerization | `config`, `network`, `project`, `secret`, `service`, `volume` | native and synthetic | no | yes | guarded | yes | yes | yes | yes | no | yes | no | no | replace | Compose files | yes |
| [dsc](../targets/dsc.md) | configuration-management | `‹Module›/‹Resource›`, `runner` | native | yes | yes | guarded | yes | yes | no | yes | no | no | no | no | converge | PowerShell DSC configurations; DSC v3 configuration documents and DscPipelineRunner projects | yes |
| [helm](../targets/helm.md) | container-orchestration | `‹apiVersion›/‹Kind›`, `chart`, `kustomization`, `release`, `values` | synthetic | no | yes | guarded | yes | yes | yes | yes | no | yes | no | cluster | no | no | yes |
| [hyperv](../targets/hyperv.md) | infrastructure-as-code | `vhd`, `virtualMachine`, `vmCheckpoint`, `vmNetworkAdapter`, `vmSwitch` | no | no | yes | guarded | yes | yes | yes | no | no | no | no | no | converge | no | no |
| [kubernetes](../targets/kubernetes.md) | container-orchestration | `‹apiVersion›/‹Kind›`, `cluster` | synthetic | no | yes | guarded | yes | yes | yes | yes | no | yes | no | cluster | converge | Kubernetes manifests | yes |
| [nomad](../targets/nomad.md) | container-orchestration | `job` | Meridian-run | no | yes | guarded | yes | no | yes | no | no | no | no | no | converge | no | no |
| [opentofu](../targets/opentofu.md) | infrastructure-as-code | `‹provider›_‹type›`, `address`, `backend`, `data.‹type›`, `disk`, `dnsRecord`, `encryption`, `ephemeral.‹type›`, `firewall`, `kubernetesCluster`, `local`, `module`, `network`, `objectStore`, `provider`, `subnet`, `variable`, `vm` | synthetic | no | yes | yes | yes | yes | yes | yes | yes | yes | no | yes | import | OpenTofu configuration files; OpenTofu configuration files in the JSON syntax | yes |
| [openvox](../targets/openvox.md) | configuration-management | `‹module›::‹type›`, `‹type›`, `cron`, `exec`, `file`, `group`, `mount`, `package`, `packageRepository`, `service`, `user` | native | no | yes | guarded | yes | yes | no | yes | no | yes | yes | no | converge | no | yes |
| [packer](../targets/packer.md) | infrastructure-as-code | `data.‹type›`, `error-cleanup-provisioner.‹type›`, `local`, `plugin`, `post-processor.‹type›`, `provisioner.‹type›`, `source.‹builder›`, `variable` | no | no | yes | guarded | yes | no | yes | no | yes | yes | no | yes | no | no | no |
| [podman](../targets/podman.md) | containerization | `build`, `container`, `image`, `kube`, `network`, `pod`, `volume` | native | no | yes | guarded | yes | yes | yes | yes | no | yes | yes | no | no | no | no |
| [pulumi](../targets/pulumi.md) | infrastructure-as-code | `‹package›:‹module›:‹Type›`, `address`, `config`, `disk`, `dnsRecord`, `firewall`, `invoke.‹function›`, `kubernetesCluster`, `network`, `objectStore`, `stack`, `subnet`, `vm` | synthetic and Meridian-run | no | yes | yes | yes | yes | yes | yes | yes | yes | no | yes | import | no | yes |
| [puppet](../targets/puppet.md) | configuration-management | `‹module›::‹type›`, `‹type›`, `cron`, `exec`, `file`, `group`, `mount`, `package`, `packageRepository`, `service`, `user` | native | no | yes | guarded | yes | yes | no | yes | no | yes | yes | no | converge | no | yes |
| [salt](../targets/salt.md) | configuration-management | `‹module›.‹function›`, `cron`, `exec`, `file`, `group`, `mount`, `package`, `packageRepository`, `service`, `user` | native | yes | yes | guarded | yes | yes | no | yes | no | yes | yes | no | converge | no | yes |
| [terraform](../targets/terraform.md) | infrastructure-as-code | `‹provider›_‹type›`, `address`, `backend`, `data.‹type›`, `disk`, `dnsRecord`, `firewall`, `kubernetesCluster`, `local`, `module`, `network`, `objectStore`, `provider`, `subnet`, `variable`, `vm` | synthetic | no | yes | yes | yes | yes | yes | yes | yes | yes | no | yes | import | Terraform configuration files; Terraform configuration files in the JSON syntax | yes |
| [vsphere](../targets/vsphere.md) | infrastructure-as-code | `‹type›`, `backend`, `data.‹type›`, `encryption`, `local`, `module`, `provider`, `variable` | synthetic | no | yes | yes | yes | yes | yes | yes | yes | yes | no | on-premises | import | no | no |

## `--tool-debug`

What each level of [`--tool-debug`](cli.md#asking-a-tool-for-more-output)
adds to the target's tool. A level above the last one a target has uses its
last; *none* means the target has no debug output and the flag is warned
about.

| Target | 1 | 2 | 3 |
|---|---|---|---|
| [ansible](../targets/ansible.md) | `-v` | `-vvv` | `-vvvv` |
| [arm](../targets/arm.md) | `--verbose` | `--debug` | as 2 |
| [bicep](../targets/bicep.md) | `--verbose` | `--debug` | as 2 |
| [chef](../targets/chef.md) | `-l info; chef-run: [log] level info` | `-l debug; chef-run: [log] level debug` | `-l trace; chef-run: [log] level debug` |
| [cloud-init](../targets/cloud-init.md) | `--debug` | as 1 | as 1 |
| [cloudformation](../targets/cloudformation.md) | `--debug` | as 1 | as 1 |
| [docker](../targets/docker.md) | `--log-level debug` | as 1 | as 1 |
| [dsc](../targets/dsc.md) | `$VerbosePreference = 'Continue'` | `$VerbosePreference = 'Continue' $DebugPreference = 'Continue'` | as 2 |
| [helm](../targets/helm.md) | `--debug` | as 1 | as 1 |
| [hyperv](../targets/hyperv.md) | none | none | none |
| [kubernetes](../targets/kubernetes.md) | `-v=4` | `-v=6` | `-v=8` |
| [nomad](../targets/nomad.md) | none | none | none |
| [opentofu](../targets/opentofu.md) | `TF_LOG=INFO` | `TF_LOG=DEBUG` | `TF_LOG=TRACE` |
| [openvox](../targets/openvox.md) | `--evaltrace; bolt: --log-level info` | `--debug; bolt: --log-level debug` | `--debug --trace; bolt: --log-level trace` |
| [packer](../targets/packer.md) | `PACKER_LOG=1` | as 1 | as 1 |
| [podman](../targets/podman.md) | `100 journal lines of a unit that fails` | `100 journal lines and systemctl status of a unit that fails` | `100 journal lines and systemctl status of a unit that fails, and every unit Quadlet generates` |
| [pulumi](../targets/pulumi.md) | `-v=3 --logtostderr` | `-v=6 --logtostderr` | `-v=9 --logtostderr` |
| [puppet](../targets/puppet.md) | `--evaltrace; bolt: --log-level info` | `--debug; bolt: --log-level debug` | `--debug --trace; bolt: --log-level trace` |
| [salt](../targets/salt.md) | `-l info` | `-l debug` | `-l trace` |
| [terraform](../targets/terraform.md) | `TF_LOG=INFO` | `TF_LOG=DEBUG` | `TF_LOG=TRACE` |
| [vsphere](../targets/vsphere.md) | `TF_LOG=INFO` | `TF_LOG=DEBUG` | `TF_LOG=TRACE` |
