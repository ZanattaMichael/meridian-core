# Conformance matrix for the common infrastructure types

What happens to the same document on each target, and each cloud, that maps
the [common infrastructure types](dsl/common-infrastructure-types.md)
(`network`, `subnet`, `firewall`, `address`, `vm`, `disk`, `objectStore`, `dnsRecord`,
`kubernetesCluster`). This page is generated:
`crates/meridian-cli/tests/infra_conformance.rs` compiles one small document
per row for every column and writes down how each compile came out, and it
fails when this page is out of date. So the page cannot drift from the code,
and a target cannot start accepting or refusing something without the change
showing here.

How to read a cell:

- **ok**: the document compiled.
- **ok, warns**: it compiled, with a warning the plan shows.
- a name such as `unsupported-param`: the target refused the document, and that
  is the rule the refusal carries, one of the [refusal rules](refusal-rules.md).
  The message names the resource, the line, and what the cloud does instead.

The **same** column says whether the columns are allowed to differ. A row
marked *yes* is a part of the vocabulary that must come out the same on every
cloud, and the test fails if one column breaks ranks. A row marked *no* is a
place where the clouds themselves differ; the cells say how, and
[the vocabulary's page](dsl/common-infrastructure-types.md) says why.

The configuration management types have [their own matrix](conformance-matrix.md).

## `network`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| a cidr | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| name and tags | no | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | ok |
| a location | no | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | ok |
| no cidr | yes | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` |
| a param outside the vocabulary (`dns`) | yes | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` | `unsupported-param` |
| `cidr` is a list | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| a tag that is not text | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| state `absent` | yes | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` | `unsupported-state` |

## `subnet`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| in a network | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| `public: true` | no | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` |
| two public subnets in one network | no | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` |
| a location (availability zone) | no | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | `unsupported-param` |
| tags | no | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` |
| `network` is a name, not a reference | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| `network` refers to nothing | yes | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` | `invalid-reference` |
| no network | yes | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` |
| `public` is text | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |

## `firewall`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| inbound rules | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| an outbound rule | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| icmp and any protocol | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| no rules | no | ok | ok | `missing-param` | ok | ok | `missing-param` | ok | ok | `missing-param` | ok | ok | ok |
| a rule with no cidr | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| a port with protocol `any` | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| a port range backwards | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| a direction no cloud has (`both`) | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| an icmp rule with a port | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |

## `address`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| no params | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| a name | no | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok |
| tags | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |

## `vm`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| size and image by name, with a key | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| the cloud's own size and image as text | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| an address and a firewall | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| two firewalls | no | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | `unsupported-param` |
| no ssh key | no | ok | `missing-param` | ok | ok | `missing-param` | ok | ok | `missing-param` | ok | ok | `missing-param` | `missing-param` |
| a user | no | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok |
| bigger than any size in the table | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| an image family the vocabulary lacks (`windows`) | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| a size with no memory | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| no subnet | yes | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` | `missing-param` |

## `reads`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `publicAddress` of a vm with an address | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| `publicAddress` of a vm with no address | no | ok | `invalid-reference` | `invalid-reference` | ok | `invalid-reference` | `invalid-reference` | ok | `invalid-reference` | `invalid-reference` | ok | `invalid-reference` | `invalid-reference` |
| `privateAddress` and `id` of a vm | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| `address` of an address | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| an id taken by what a common type adds (`vm_nic`) | no | ok | `duplicate-resource` | ok | ok | `duplicate-resource` | ok | ok | `duplicate-resource` | ok | ok | `duplicate-resource` | `duplicate-resource` |

## `disk`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| two disks on a vm | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| no vm and no location | no | `missing-param` | ok | ok | `missing-param` | ok | ok | `missing-param` | ok | ok | `missing-param` | ok | ok |
| a size of zero | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| a vm that is not a reference | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |

## `objectStore`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| a store with versioning | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| a location | no | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok | `unsupported-param` | ok | ok |
| versioning that is not true or false | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |

## `dnsRecord`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| an A record for an address | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| a TXT record at the zone, with a ttl | yes | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok | ok |
| a CNAME with two values | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| an MX record | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |

## `kubernetesCluster`

| Document | same | terraform (aws) | terraform (azure) | terraform (gcp) | opentofu (aws) | opentofu (azure) | opentofu (gcp) | pulumi (aws) | pulumi (azure) | pulumi (gcp) | cloudformation | bicep | arm |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| one pool and no subnet | no | `missing-param` | ok | ok | `missing-param` | ok | ok | `missing-param` | ok | `unsupported-resource-type` | `missing-param` | ok | ok |
| one subnet, private, a version and tags | no | `missing-param` | ok | ok | `missing-param` | ok | ok | `missing-param` | ok | `unsupported-resource-type` | `missing-param` | ok | ok |
| two subnets and two pools, one that scales | no | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-param` | ok | `unsupported-param` | `unsupported-resource-type` | ok | `unsupported-param` | `unsupported-param` |
| the API's endpoint and certificate authority as outputs | no | `missing-param` | ok | ok | `missing-param` | ok | ok | `missing-param` | `invalid-reference` | `unsupported-resource-type` | `missing-param` | `invalid-reference` | `invalid-reference` |
| no pools | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| a pool name with an underscore | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| min without max | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |
| a version that is not a minor version | yes | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` | `invalid-param` |

