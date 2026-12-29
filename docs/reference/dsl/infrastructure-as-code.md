# The infrastructure as code flavour

How the [Meridian language](index.md) is written for tools that create things through an
API.

| | |
|---|---|
| Category, as `meridian plugins` prints it | `infrastructure-as-code` |
| Kind of document | `Infrastructure`. A `ResourceSet` is refused: these tools create things, and are not pointed at one machine |
| `type` and `params` | the tool's own, passed through; or one of the [common infrastructure types](common-infrastructure-types.md) on `terraform`, `opentofu`, `pulumi`, `cloudformation`, `bicep` and `arm` |
| Outputs | yes |

## Targets

| Target | `type` is | Example | Settings resource | Page |
|---|---|---|---|---|
| `terraform` | the Terraform type | `aws_instance` | `provider`, `backend` | [terraform](../../targets/terraform.md) |
| `cloudformation` | the CloudFormation type | `AWS::EC2::Instance` | `stack` (optional) | [cloudformation](../../targets/cloudformation.md) |
| `bicep` | the Azure type and API version | `Microsoft.Network/publicIPAddresses@2023-09-01` | `deployment` (required) | [bicep](../../targets/bicep.md) |
| `opentofu` | the OpenTofu type | `aws_instance` | `provider`, `backend`, `encryption` | [opentofu](../../targets/opentofu.md) |
| `pulumi` | the Pulumi type token | `aws:ec2:Instance` | `stack`, `config` | [pulumi](../../targets/pulumi.md) |
| `arm` | the Azure type, with the API version in the `apiVersion` param | `Microsoft.Network/publicIPAddresses` | `deployment`, `parameter` | [arm](../../targets/arm.md) |
| `packer` | the part of a build and its Packer type | `source.amazon-ebs`, `provisioner.shell` | `variable`, `local`, `plugin` | [packer](../../targets/packer.md) |
| `vsphere` | the hashicorp/vsphere type without `vsphere_` | `virtual_machine`, `data.datacenter` | `provider`, `backend`, `encryption` | [vsphere](../../targets/vsphere.md) |
| `hyperv` | a Hyper-V object; params are the cmdlets' parameters | `vmSwitch`, `vhd`, `virtualMachine` | none | [hyperv](../../targets/hyperv.md) |

## Virtual machines on your own hosts

Two targets make machines on premises; `packer` makes the images they start from. Both are
experimental: neither has run against a real vCenter or Hyper-V host yet, and every compile warns so.

| | `vsphere` | `hyperv` |
|---|---|---|
| Applied to | a vCenter Server | one Hyper-V host, this machine or the `host` setting |
| Runs | `tofu` with the hashicorp/vsphere provider | `pwsh` and Hyper-V's cmdlets |
| Tested against | vcsim, VMware's simulator | stand-in Hyper-V cmdlets |
| Who plans | OpenTofu | Meridian, against what the host reports |
| Types | the provider's: `virtual_machine`, `folder`, `tag`, `distributed_virtual_switch`, ... | `vmSwitch`, `vhd`, `virtualMachine` |
| Endpoint and login | `spec.endpoint` of type `vcenter`, a `usernamePassword` credential with `allowPassword: true`, or `from: ambient` | none yet: the identity Meridian runs as |
| A machine's address | `${web.default_ip_address}` | `${web.privateAddress}`, after apply waits for it |
| `adopt` | an `import` block | the object of the same name is made what the document says |
| Destroy | `tofu` destroy | last first; a `vhd` the document only uses is kept |
| Common `vm` type | not yet (issue 151) | not yet (issue 394) |

A machine's address is handed to a `ResourceSet`'s `targetHost` as on a cloud, so
configuration management runs on it next. The
[on-premises endpoints](credentials.md#reaching-an-on-premises-endpoint) section covers
`vcenter` and `hyperv` endpoints.
[`examples/vsphere/lab-web.yaml`](../../../examples/vsphere/lab-web.yaml) and
[`examples/hyperv/lab-web.yaml`](../../../examples/hyperv/lab-web.yaml) each make one machine.

<p align="center"><img src="../../graphics/meridian-virtualization.svg" alt="vSphere and Hyper-V documents: what each compiles to, what runs it, and where the machine's address goes" width="860"></p>

## Native passthrough

`type` is the tool's own type; `params` are its arguments in the tool's spelling
(`instance_type` for Terraform, `InstanceType` for CloudFormation). A document is written
for one tool, except with the [common types](#common-types-beside-the-native-ones).

```yaml
apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: machine
spec:
  target: terraform
  resources:
    - id: aws
      type: provider
      params:
        region: eu-west-1

    - id: web_sg
      type: aws_security_group
      params:
        name: web

    - id: web
      type: aws_instance
      params:
        ami: ami-0abcdef1234567890
        instance_type: t3.micro
        vpc_security_group_ids: ["${web_sg.id}"]

  outputs:
    - name: address
      value: ${web.public_ip}
```

[`examples/flavours/infrastructure-as-code.yaml`](../../../examples/flavours/infrastructure-as-code.yaml).
Longer ones:
[`examples/terraform/web-vm.yaml`](../../../examples/terraform/web-vm.yaml),
[`examples/cloudformation/web-vm.yaml`](../../../examples/cloudformation/web-vm.yaml),
[`examples/bicep/web-vm.yaml`](../../../examples/bicep/web-vm.yaml).

## Common types beside the native ones

Nine resource types are Meridian's own and mean the same on every cloud:
`network`, `subnet`, `firewall`, `address`, `vm`, `disk`, `objectStore`, `dnsRecord` and `kubernetesCluster`. On
`terraform` and `opentofu` (AWS, Azure, Google Cloud), `pulumi` (AWS, Azure),
`cloudformation`, `bicep` and `arm`, each becomes the cloud's own resources, and the same
document compiles for each. They are used beside the tool's own types where a common type
falls short. A native resource reads a common one's [outputs](common-infrastructure-types.md#outputs-every-target-promises)
as `${id.output}`:

```yaml
    - id: vm
      type: vm                           # common: compiles for every cloud
      params:
        subnet: ${web}
        size: {cpus: 2, memoryGb: 4}
        image: {family: ubuntu, version: "24.04"}
        sshKey: ssh-ed25519 AAAA...
    - id: logs
      type: aws_s3_bucket                # Terraform's AWS type: this tool and cloud only
      params:
        bucket_prefix: web-logs-
    - id: cpu_alarm
      type: aws_cloudwatch_metric_alarm  # reads the common vm's id
      params:
        alarm_name: web-cpu
        namespace: AWS/EC2
        metric_name: CPUUtilization
        statistic: Average
        period: 300
        evaluation_periods: 2
        threshold: 80
        comparison_operator: GreaterThanThreshold
        dimensions: {InstanceId: "${vm.id}"}
```

The whole document is [`examples/common/web-aws.yaml`](../../../examples/common/web-aws.yaml).

Every param, what each type becomes on each cloud, the size and image tables,
and what each cloud refuses are on
[the common infrastructure types page](common-infrastructure-types.md). The
[conformance matrix for them](../infra-conformance-matrix.md) shows what each
target and cloud does with about forty small documents.

## The settings resource

A resource with a fixed type name that says where and how the rest is deployed: a
Terraform `provider` and `backend`, a CloudFormation `stack`, a Bicep `deployment`. See
the target's page.

## `state`

Left out. What the document declares exists. What it no longer declares is
removed, except that a Bicep resource group or ARM deployment leaves it alone
and Packer never removes anything (a build only creates images). `state:
absent` is refused on every target in the segment but `hyperv`, where it removes the
object; elsewhere remove the resource from the document instead.

## References

| You write | Terraform | CloudFormation | Bicep |
|---|---|---|---|
| `${web}` | the resource's address | `Ref` | the symbolic name |
| `${web.attribute}` | an attribute | `Fn::GetAtt` | a property |
| a reference inside longer text | interpolation | `Fn::Sub` | interpolation |
| something that is not a path | Terraform's expression language | pseudo parameters such as `${AWS::Region}` | Bicep's expression language, such as `${resourceGroup().location}` |

Other targets, in their tool's spelling:

| Target | A reference becomes |
|---|---|
| `opentofu`, `vsphere` | the same as Terraform. On `vsphere`, `${dc.id}` becomes `${data.vsphere_datacenter.dc.id}` |
| `pulumi` | Pulumi YAML's own `${web.property}`, carried over unchanged. Nothing computed is accepted inside `${}`; use Pulumi's `fn::` functions |
| `arm` | `resourceId(...)` for the resource, `reference(...)` for its state, and `format(...)` inside longer text. ARM's own expressions are written in square brackets |
| `packer` | a read of a `variable`, a `local` or a `data.<type>`. A source's results are read only by an output |
| `hyperv` | `${lan}` in `switch`, `vhd` or `parentPath`: that object's name or path. `${id.param}` reads what the document declares. An output reads what the host reports |

The first name must be a resource of the document. What follows is whatever the tool
exposes.

## Order

`dependsOn` becomes the tool's keyword (`depends_on`, `DependsOn`, `dependsOn`), except
where a reference already implies the order. Two targets differ:

| Target | Difference |
|---|---|
| `arm` | Resource Manager infers no order from a resource id, so every reference is also written as a `dependsOn` |
| `hyperv` | Meridian runs the steps in order; a reference orders too, and removal runs last first |
| `packer` | a build has a fixed shape. `dependsOn` orders provisioners and chains post-processors inside it, and a dependency that contradicts the shape is refused |

## `notifies`

No handlers. Instead:

| Target | Notify |
|---|---|
| `terraform`, `opentofu`, `vsphere` | synthetic: the action `replace` only, aimed at a managed resource. It becomes `replace_triggered_by`, so the notified resource is destroyed and created again. The compile warns |
| `cloudformation` | refused. There is no way to react to a change in another resource |
| `bicep`, `arm`, `pulumi` | refused, for the same reason |
| `packer` | refused. A build runs each step once on a machine it then discards |
| `hyperv` | refused. Hyper-V has no way to react to a change |

## `runtimeWhen`

Refused.

## `adopt`

The tool's own identifier of a thing that already exists, so the tool takes it
into its state instead of creating it. See
[adopting what exists](resources.md#adopting-what-exists).

| Target | `adopt` is |
|---|---|
| `terraform`, `opentofu`, `vsphere` | an `import` block. Only on a managed resource |
| `pulumi` | the resource's `import` option |
| `bicep`, `arm` | accepted with a warning, and changes nothing: Resource Manager updates a resource of the same name in place |
| `hyperv` | accepted with a warning: an object of the same name is made what the document says |
| `cloudformation`, `packer` | refused |

## Outputs

A value the tool reports after apply:

```yaml
outputs:
  - name: address
    value: ${web.public_ip}
```

It becomes the tool's own output and is handed to stages that use it, such as a
ResourceSet's `targetHost`:

```yaml
targetHost:
  from: infrastructure
  ref: machine
  output: address
```

Sensitive values show as `(sensitive)`. Bicep and ARM report outputs as text. Pulumi keeps
types. A Packer output reads the build manifest, such as `${image.id}`.

## Plan and apply

`meridian plan` is the tool's preview: a Terraform plan, a discarded CloudFormation change
set, an Azure `what-if`. If the tool cannot analyse a resource, the plan is unknown.
Meridian stores no tool state or credentials.
