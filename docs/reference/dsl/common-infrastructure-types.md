# The common infrastructure types

Nine resource types, `network`, `subnet`, `firewall`, `address`, `vm`, `disk`,
`objectStore`, `dnsRecord` and `kubernetesCluster`, compile to each
cloud's own resources on the targets below.

| Type | What it is |
|---|---|
| [`network`](#network) | a private network with its own address range |
| [`subnet`](#subnet) | a range of addresses inside a network, where machines are placed |
| [`firewall`](#firewall) | which traffic may reach, or leave, the machines it is attached to |
| [`address`](#address) | a fixed public IP address |
| [`vm`](#vm) | a virtual machine in a subnet, from an image, of a size, reachable with a key |
| [`disk`](#disk) | a data disk, attached to a vm |
| [`objectStore`](#objectstore) | a store of files reached over HTTPS |
| [`dnsRecord`](#dnsrecord) | an A, AAAA, CNAME or TXT record in a zone the cloud already hosts |
| [`kubernetesCluster`](#kubernetescluster) | a managed Kubernetes cluster with its node pools: EKS, AKS, GKE |

The vocabulary is defined once, in the SDK. A param outside it is refused. What a cloud
cannot express is refused at compile time with what to write instead. The
[infra conformance matrix](../infra-conformance-matrix.md) is generated from what the
targets do.

<p align="center"><img src="../../graphics/meridian-common-types.svg" alt="One document with network, subnet, firewall, address, vm, disk, objectStore, dnsRecord and kubernetesCluster on the left; four columns on the right showing what each becomes on Terraform for AWS, CloudFormation, Terraform for Azure, and Bicep and ARM" width="100%"></p>

## Where they compile

| Target | Clouds | How the cloud is chosen |
|---|---|---|
| `terraform` | AWS (`aws` provider), Azure (`azurerm` provider), Google Cloud (`google` provider) | `spec.settings.cloud`, or the one cloud whose provider the document configures |
| `opentofu` | AWS, Azure, Google Cloud | the same as `terraform`: the two read the same providers, and compile a common resource to the same blocks |
| `pulumi` | AWS (`aws` package), Azure (`azure-native` package), Google Cloud (`gcp` package) | `spec.settings.cloud`, or the one cloud whose package the document already uses, in a resource type or a `config` name such as `aws:region` or `gcp:project` |
| `cloudformation` | AWS | always AWS, in the stack's region |
| `bicep` | Azure | always Azure |
| `arm` | Azure | always Azure: the same resources as Bicep, written as an ARM template |

Other targets refuse them as `unsupported-resource-type`. The
on-premises targets `vsphere` and `hyperv` refuse them for now: a `vm` there is written in the
tool's own types (`virtual_machine`, `virtualMachine`) until issues 151 and 394 map it.

Pulumi makes the Terraform column's resources with Pulumi's tokens and property names
(`aws:ec2:Vpc` with `cidrBlock`, `gcp:compute:Network` with `autoCreateSubnetworks`); see the
[Pulumi page](../../targets/pulumi.md#common-infrastructure-types). On Azure it uses
`spec.settings.location`, else the resource group's location. On Google Cloud it takes
the Terraform column's sizes, image families, names, labels and refusals. ARM writes the same
resources as the Bicep column below, except the API version is `apiVersion` and a subnet
is named `<network>/<subnet>` instead of taking a `parent`.

## Beside the tool's own types

A document can mix them with the tool's own types (a `vm` next to an `aws_s3_bucket`).
It then compiles for that one tool. [`web-aws.yaml`](../../../examples/common/web-aws.yaml)
ends with two: a bucket, and an alarm that reads `${vm.id}`
([the snippet](infrastructure-as-code.md#common-types-beside-the-native-ones)).

`${net}` and `dependsOn: [{resource: net}]` work on every target. A read of an attribute
not listed under [outputs](#outputs-every-target-promises), such as `${vm.arn}`, is passed
to the tool as written and works only on the cloud that has it.

## A first document

```yaml
apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: web-aws
spec:
  target: terraform
  settings:
    cloud: aws
  resources:
    - id: aws
      type: provider
      params: {source: hashicorp/aws, version: "~> 5.0", region: eu-west-1}
    - id: net
      type: network
      params: {cidr: 10.0.0.0/16}
    - id: web
      type: subnet
      params: {network: "${net}", cidr: 10.0.1.0/24, public: true}
    - id: web_fw
      type: firewall
      params:
        network: ${net}
        rules:
          - {port: "22", cidr: 203.0.113.0/24}
          - {port: "80", cidr: 0.0.0.0/0}
    - id: web_ip
      type: address
    - id: vm
      type: vm
      params:
        subnet: ${web}
        firewalls: ["${web_fw}"]
        address: ${web_ip}
        size: {cpus: 2, memoryGb: 4}
        image: {family: ubuntu, version: "24.04"}
        sshKey: ssh-rsa AAAA... admin@example.com
  outputs:
    - name: address
      value: ${vm.publicAddress}
```

Full documents:
[`web-aws.yaml`](../../../examples/common/web-aws.yaml),
[`web-azure.yaml`](../../../examples/common/web-azure.yaml),
[`web-bicep.yaml`](../../../examples/common/web-bicep.yaml),
[`web-arm.yaml`](../../../examples/common/web-arm.yaml) and
[`web-cloudformation.yaml`](../../../examples/common/web-cloudformation.yaml). They differ
in settings, provider, stack and deployment, and AWS's public subnet
(see [`subnet`](#subnet)).

## State

Left out, or `present`. `state: absent` is refused: the tools remove what the document
no longer declares.

## Outputs every target promises

Read as `${id.output}`; each target rewrites it to the tool's expression. A
`ResourceSet` can take its `targetHost` from a `vm` on any cloud.

| Type | Reads |
|---|---|
| `network`, `subnet`, `firewall` | `id`: the cloud's own id |
| `address` | `id`; `address`: the IP address |
| `disk` | `id` |
| `objectStore` | `id`: the bucket, or the Azure storage account |
| `dnsRecord` | `id` |
| `kubernetesCluster` | `id`; `endpoint`: the API's `https://` URL; `ca`: its certificate authority, base64-encoded PEM; `name`: the cluster's name; `location`: its region, location or zone |
| `vm` | `id`; `privateAddress`: the address inside the network; `publicAddress`: the machine's address from the internet |

`publicAddress` is the attached `address`. On AWS a vm in a public subnet has one
without it. On Azure, reading `publicAddress` of a vm with no `address` is refused as
`invalid-reference`. A `kubernetesCluster` on Bicep, ARM and Pulumi on Azure gives no
`ca`, and on Pulumi on AWS no `location`; reading them there is refused the same way.

## `network`

| Param | Kind | |
|---|---|---|
| `cidr` | text, required | the address range, such as `10.0.0.0/16` |
| `name` | text | the name in the cloud; the id unless given |
| `location` | text | an Azure location. Refused on AWS, where the provider's or the stack's region decides |
| `tags` | mapping of text | labels on the resource, over the [default tags](#default-tags). A [lab](../../operations/lab.md#tags) cell adds its own |

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_vpc` with DNS host names on | `AWS::EC2::VPC` with DNS host names on | `azurerm_virtual_network` | `Microsoft.Network/virtualNetworks` |

## `subnet`

| Param | Kind | |
|---|---|---|
| `network` | reference, required | the network it is in: `${net}` |
| `cidr` | text, required | its range, inside the network's |
| `public` | true or false | whether machines in it get a public address and a route to the internet; off unless given |
| `location` | text | on AWS, the availability zone |
| `name`, `tags` | | as on `network` |

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_subnet`. With `public: true`, also one `aws_internet_gateway` per network, and a route table with a route to it | `AWS::EC2::Subnet`. With `public: true`, also one `AWS::EC2::InternetGateway` per network and its attachment, and a route table with a route to it, ordered after the attachment | `azurerm_subnet` | `Microsoft.Network/virtualNetworks/subnets`, with the network as its `parent` |

On Azure `public: true`, `location` and `tags` are refused as `unsupported-param`;
attach an `address` to the vm instead of `public`.

## `firewall`

| Param | Kind | |
|---|---|---|
| `network` | reference, required | the network the firewall belongs to |
| `rules` | list | the traffic allowed, one mapping per rule (below) |
| `name`, `location`, `tags` | | as on `network` |

Each rule:

| Key | |
|---|---|
| `cidr` | required: where the traffic comes from (`in`) or goes to (`out`); `0.0.0.0/0` for anywhere |
| `direction` | `in` (the default) or `out` |
| `protocol` | `tcp` (the default), `udp`, `icmp` or `any` |
| `port` | one port (`"80"`) or a range (`"8000-9000"`); every port when left out. Only `tcp` and `udp` take one: an `icmp` or `any` rule with a port is refused |

Other rule fields are refused. With no `out` rule, everything may go out.

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_security_group`, with one `aws_vpc_security_group_ingress_rule` or `..._egress_rule` per rule. With no `out` rule, an egress rule that allows everything is added, because Terraform removes the one AWS gives a new group | `AWS::EC2::SecurityGroup`, with the rules inside it. With no `out` rule AWS keeps its allow-all rule; an `out` rule replaces it | `azurerm_network_security_group`, with one `azurerm_network_security_rule` per rule | `Microsoft.Network/networkSecurityGroups`, with the rules inside it |

On Azure, rules get priorities in document order from 100. Terraform places the
security group at the network's location, Bicep at the resource group's, unless the
firewall gives one.

## `address`

| Param | Kind | |
|---|---|---|
| `name`, `location`, `tags` | | as on `network` |

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_eip` in the VPC domain | `AWS::EC2::EIP` in the VPC domain | `azurerm_public_ip`, Standard, static | `Microsoft.Network/publicIPAddresses`, Standard, static |

On AWS `name` is refused; the `Name` tag is the id unless `tags.Name` is given.

## `vm`

| Param | Kind | |
|---|---|---|
| `subnet` | reference, required | the subnet it is in |
| `size` | required | `{cpus, memoryGb}`, or the cloud's own size as text |
| `image` | required | `{family, version}`, or the cloud's own image as text |
| `sshKey` | text or secret | the public key that may log in. Required on Azure, where it must be an RSA (`ssh-rsa`) key, because Azure Linux VMs accept no other kind |
| `user` | text | the login the key is for. Azure only; `azureuser` unless given |
| `address` | reference | an `address` to attach |
| `firewalls` | list of references | the firewalls that apply. Azure takes one |
| `name`, `location`, `tags` | | as on `network` |

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_instance`; an `aws_key_pair` for the key, a `data.aws_ami` lookup for an image by name, an `aws_eip_association` for an address | `AWS::EC2::Instance`; an `AWS::EC2::KeyPair` for the key, an `AWS::EC2::EIPAssociation` for an address | `azurerm_linux_virtual_machine`, an `azurerm_network_interface` (`<id>_nic`), and an association with the firewall | `Microsoft.Compute/virtualMachines` and a `Microsoft.Network/networkInterfaces` (`<id>_nic`) |

On AWS `user` is refused: the image decides it (`ubuntu`, `admin` on Debian). On Azure
`sshKey` is required (`missing-param`).

### Google Cloud

On Terraform and OpenTofu with `cloud: gcp`, a network is global, a subnet
and an address are in a region, and a vm is in a zone.

| Common type | Becomes |
|---|---|
| `network` | `google_compute_network` with no automatic subnets. `cidr` is required as on every cloud, but a Google Cloud network has no range of its own, so it is written as the network's `description`; its subnets' ranges are the real ones. `location` and `tags` are refused |
| `subnet` | `google_compute_subnetwork` in the region of its `location` or `spec.settings.location`. `public: true` and `tags` are refused, as on Azure |
| `firewall` | one `google_compute_firewall` per rule (`<fw>_rule_<n>` after the first), applied to the machines that carry the tag `meridian-<fw>`. With an `out` rule, a deny-all egress rule (`<fw>_out_deny`) below it for the same machines. A firewall with no rules is refused as `missing-param`, since a Google Cloud firewall is its rules |
| `address` | `google_compute_address`, regional, `tags` as labels |
| `vm` | `google_compute_instance` in the zone of its `location`, or zone `b` of the region (`europe-west1-b`). The firewalls' tags, an `access_config` for an `address`, and `sshKey` as the `ssh-keys` metadata of `user` (`gceuser` unless given) |
| `disk` | `google_compute_disk`, pd-balanced, in the vm's zone; a `google_compute_attached_disk` (`<id>_attachment`) |

Names on Google Cloud are lower case with hyphens, so an id's `_` becomes
`-` (`web_ip` is named `web-ip`). `spec.settings.resourceGroup` is refused on
Google Cloud, where the google provider's `project` decides where resources
go.

### Sizes

`{cpus, memoryGb}` becomes the smallest size below with at least that much; larger is
refused. Text, such as `t3.small`, is passed through.

| Processors | Memory (GB) | AWS | Azure | Google Cloud |
|---|---|---|---|---|
| 2 | 0.5 | `t3.nano` | | |
| 1 | 1 | | `Standard_B1s` | |
| 2 | 1 | `t3.micro` | | `e2-micro` |
| 1 | 2 | | `Standard_B1ms` | |
| 2 | 2 | `t3.small` | | `e2-small` |
| 2 | 4 | `t3.medium` | `Standard_B2s` | `e2-medium` |
| 2 | 8 | `t3.large` | `Standard_B2ms` | `e2-standard-2` |
| 4 | 16 | `t3.xlarge` | `Standard_B4ms` | `e2-standard-4` |
| 8 | 32 | `t3.2xlarge` | `Standard_B8ms` | `e2-standard-8` |
| 16 | 64 | `m6i.4xlarge` | `Standard_D16s_v5` | `e2-standard-16` |
| 32 | 128 | `m6i.8xlarge` | `Standard_D32s_v5` | `e2-standard-32` |

### Images

`{family, version}` must be one of these. Quote the version (`"24.04"`).

| Family | Version | AWS | Azure | Google Cloud |
|---|---|---|---|---|
| `ubuntu` | `"24.04"` | newest AMI owned by Canonical (`099720109477`) named `ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*` | `Canonical` / `ubuntu-24_04-lts` / `server` | family `ubuntu-os-cloud/ubuntu-2404-lts-amd64` |
| `ubuntu` | `"22.04"` | the same owner, `ubuntu/images/hvm-ssd/ubuntu-jammy-22.04-amd64-server-*` | `Canonical` / `0001-com-ubuntu-server-jammy` / `22_04-lts-gen2` | family `ubuntu-os-cloud/ubuntu-2204-lts` |
| `debian` | `"12"` | newest AMI owned by Debian (`136693071363`) named `debian-12-amd64-*` | `Debian` / `debian-12` / `12-gen2` | family `debian-cloud/debian-12` |
| `debian` | `"11"` | the same owner, `debian-11-amd64-*` | `Debian` / `debian-11` / `11-gen2` | family `debian-cloud/debian-11` |

Terraform, OpenTofu and Pulumi look up the AMI in the publisher's own account. CloudFormation reads the
vendor's public SSM parameter as `{{resolve:ssm:...}}`:
`/aws/service/debian/release/<version>/latest/amd64` or
`/aws/service/canonical/ubuntu/server/<version>/stable/current/amd64/hvm/ebs-gp3/ami-id`
(`ebs-gp2` for 22.04). Other images are text: an AMI id, an Azure image id, or a Google Cloud image or family path.

## `disk`

| Param | Kind | |
|---|---|---|
| `sizeGb` | whole number, required | the size in gigabytes |
| `vm` | reference | the vm it is attached to. A vm's disks are attached in document order |
| `location` | text | AWS: the availability zone, needed only without `vm`. Azure: as on `network`. Google Cloud: the zone; the vm's zone unless given |
| `name`, `tags` | | as on `network` |

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_ebs_volume`, gp3, in the vm's zone; an `aws_volume_attachment` (`<id>_attachment`) as `/dev/sdf`, `/dev/sdg`, ... | `AWS::EC2::Volume`, gp3, in the vm's zone; an `AWS::EC2::VolumeAttachment` (`<id>_attachment`) | `azurerm_managed_disk`, StandardSSD_LRS; an `azurerm_virtual_machine_data_disk_attachment` (`<id>_attachment`) at LUN 0, 1, ... | `Microsoft.Compute/disks`, StandardSSD_LRS, listed in the vm's `dataDisks` at LUN 0, 1, ... |

Pulumi writes the same as Terraform with its own types (`aws:ebs:Volume` and
`aws:ec2:VolumeAttachment`; `azure-native:compute:Disk` in the vm's `dataDisks`;
`gcp:compute:Disk` and `gcp:compute:AttachedDisk`). AWS
names at most 11 data disks per vm (`/dev/sdf` to `/dev/sdp`); a twelfth is refused as
`invalid-param`. On AWS a disk with neither `vm` nor `location` is refused as
`missing-param`.

## `objectStore`

| Param | Kind | |
|---|---|---|
| `versioning` | true or false | keep an overwritten or deleted file as an older version; off unless given |
| `name` | text | the store's name, unique across the cloud. The id unless given; on Azure, the id with only its lower-case letters and digits |
| `location` | text | Azure: as on `network`. Google Cloud: the bucket's location; `spec.settings.location` unless given. Refused on AWS |
| `tags` | | as on `network` |

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_s3_bucket`; an `aws_s3_bucket_versioning` (`<id>_versioning`) with `versioning` | `AWS::S3::Bucket` with `VersioningConfiguration` | `azurerm_storage_account` (Standard, LRS, `blob_properties.versioning_enabled`) and an `azurerm_storage_container` named `objects` (`<id>_objects`) | `Microsoft.Storage/storageAccounts` (StorageV2, Standard_LRS), its `blobServices` (`<id>_blobs`, `isVersioningEnabled`) and a container named `objects` (`<id>_objects`) |

Pulumi writes the same with `aws:s3:BucketV2` and `aws:s3:BucketVersioningV2`, or
`azure-native:storage:StorageAccount`, `BlobContainer` and, with `versioning`,
`BlobServiceProperties` (`<id>_versioning`), or `gcp:storage:Bucket`. Google Cloud:
`google_storage_bucket` with uniform bucket-level access and `tags` as labels.

## `dnsRecord`

The zone is not created: it must already exist in the account, subscription or project.

| Param | Kind | |
|---|---|---|
| `zone` | text, required | the zone's domain (`example.com`) on AWS and Azure; its managed zone name (`example-com`) on Google Cloud |
| `name` | text, required | the name inside the zone (`www`); `@` for the zone itself |
| `type` | text, required | `A`, `AAAA`, `CNAME` or `TXT` |
| `values` | list of text, required | the answers. A CNAME takes one. A reference works: `["${vm.publicAddress}"]` |
| `ttl` | whole number | seconds; 300 unless given |

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_route53_record`, with a `data.aws_route53_zone` lookup (`<id>_zone`) | `AWS::Route53::RecordSet` by `HostedZoneName` | `azurerm_dns_a_record`, `_aaaa_`, `_cname_` or `_txt_record` | `Microsoft.Network/dnsZones/<type>`, named `<zone>/<name>` |

Pulumi writes `aws:route53:Record` with an `aws:route53:getZone` lookup,
`azure-native:network:RecordSet`, or `gcp:dns:RecordSet` with a `gcp:dns:getManagedZone`
lookup (`<id>_zone`). Google Cloud: `google_dns_record_set`, with a
`data.google_dns_managed_zone` lookup (`<id>_zone`) that gives the domain. AWS and Google Cloud
take TXT answers in double quotes; Meridian adds them.

## `kubernetesCluster`

| Param | Kind | |
|---|---|---|
| `nodePools` | list, required | one mapping per pool: `name` (lower-case letters and digits, starting with a letter, at most 12), `size` (as a vm's: `cpus` and `memoryGb`, or the cloud's size as text), `count` (1 unless given), and `min` with `max` to let the cloud scale it. The first pool runs the cluster's system workloads |
| `subnet` | reference, or list of references | where the nodes are placed. AWS: required, two or more in different availability zones. Azure and Google Cloud: one; left out, the cloud's default network |
| `version` | text | the Kubernetes minor version, quoted: `"1.33"`. The cloud's default unless given |
| `private` | true or false | the API is reachable only from inside the network; off unless given |
| `name`, `tags` | | as on `network` |
| `location` | text | Azure: as on `network`. Google Cloud: a region (a regional cluster) or a zone; `spec.settings.location` unless given. Refused on AWS |

| Terraform, AWS | CloudFormation | Terraform, Azure | Bicep |
|---|---|---|---|
| `aws_eks_cluster` with `access_config` (`API`, creator is admin); roles `<id>_cluster` and `<id>_nodes` with their policy attachments; an `aws_eks_node_group` per pool (`<id>_pool_<name>`); `data.aws_region` (`<id>_region`) | `AWS::EKS::Cluster`; `AWS::IAM::Role` `<id>_cluster` and `<id>_nodes` with managed policies; an `AWS::EKS::Nodegroup` per pool | `azurerm_kubernetes_cluster` with Entra ID and Azure RBAC, local accounts off; the first pool as `default_node_pool`, each other an `azurerm_kubernetes_cluster_node_pool`; `azurerm_role_assignment` `<id>_admin` (Azure Kubernetes Service RBAC Cluster Admin) for the identity that applies, read by `data.azurerm_client_config` `<id>_me` | `Microsoft.ContainerService/managedClusters` with Entra ID and Azure RBAC, local accounts off, every pool in `agentPoolProfiles` |

- **Who can use the cluster.** On AWS the identity that applies the document is the
  cluster's first administrator (`bootstrap_cluster_creator_admin_permissions`). On
  Terraform on Azure it is given the admin role, which needs the right to assign roles
  (Owner, or Role Based Access Control Administrator). Bicep, ARM and Pulumi on Azure give
  nobody a role: add a `Microsoft.Authorization/roleAssignments` (or
  `azure-native:authorization:RoleAssignment`) of the document's own.
- **Nodes need a way out.** EKS nodes join the cluster over the internet unless the
  network has VPC endpoints: place them in public subnets or behind a NAT.
- **Google Cloud.** `google_container_cluster` (default pool removed,
  `deletion_protection: false`, so the document can destroy it) and a
  `google_container_node_pool` per pool. A pool's `count` is per zone: a regional cluster
  runs three times as many machines. A `subnet` must be a common subnet of the document,
  whose `network` names the cluster's network.
- **Pulumi** writes the same with `aws:eks:Cluster`, `aws:eks:NodeGroup`, `aws:iam:Role`
  and `aws:iam:RolePolicyAttachment`, or `azure-native:containerservice:ManagedCluster`.
  Pulumi on Google Cloud refuses a `kubernetesCluster` for now.
- **ARM** writes what Bicep writes.
- Sizes are the [vm size tables](#sizes).
- **Deploying to it.** A `kubernetes` or `helm` document names the cluster in
  `spec.endpoint` (`type: cluster, from: infrastructure, ref: <document>, cluster: <id>`)
  with the cloud credential its token is minted from. Meridian adds the outputs it reads,
  `meridian_<id>_endpoint`, `_ca`, `_name` and `_location`, so nothing is copied; see
  [Credentials](credentials.md#a-cluster-another-document-makes). That needs every one of
  the four readable: Terraform and OpenTofu on each cloud, and CloudFormation.

![A kubernetesCluster document hands its endpoint and certificate authority to a kubernetes or helm document; the token is minted at run time](../../graphics/meridian-cluster-handoff.svg)

Examples: [`cluster-aws.yaml`](../../../examples/common/cluster-aws.yaml),
[`cluster-azure.yaml`](../../../examples/common/cluster-azure.yaml),
[`cluster-gcp.yaml`](../../../examples/common/cluster-gcp.yaml).

## What a common type adds

Some common resources become several tool resources. The main one keeps the id; the
others are named from it:

| Added | For |
|---|---|
| `<vm>_image`, `<vm>_key`, `<vm>_address` | AWS: the AMI lookup, the key pair, the address association |
| `<vm>_nic`, `<vm>_nic_firewall` | Azure: the network interface, and its firewall |
| `<net>_gateway`, `<net>_gateway_link` (CloudFormation), `<subnet>_routes`, `<subnet>_routes_internet`, `<subnet>_routes_link` | AWS: a public subnet's way out |
| `<fw>_in_<n>`, `<fw>_out_<n>`, `<fw>_out_all`, `<fw>_rule_<n>`, `<fw>_out_deny` | a firewall's rules |
| `<disk>_attachment` | AWS, Terraform on Azure, Google Cloud: a disk's attachment to its vm |
| `<store>_versioning`, `<store>_objects`, `<store>_blobs` | an object store's versioning, its Azure container and blob service |
| `<record>_zone` | AWS and Google Cloud on Terraform and Pulumi: the lookup of a DNS record's zone |
| `<cluster>_cluster`, `<cluster>_nodes`, `<cluster>_cluster_policy_<n>`, `<cluster>_nodes_policy_<n>`, `<cluster>_region` | AWS: an EKS cluster's roles, their policies, and its region |
| `<cluster>_pool_<name>` | a cluster's node pools, except the first on Azure |
| `<cluster>_me`, `<cluster>_admin` | Terraform on Azure: the applying identity, and its admin role on the cluster |

A document that already uses one of these ids is refused as `duplicate-resource`.

## Settings

Terraform, OpenTofu and Pulumi read these [`spec.settings`](index.md#settings) keys.
Bicep, ARM and CloudFormation read only `tags` (the deployment's resource group and
location, or the stack's region, place the rest; a CloudFormation subnet's `location` is its zone).

| Key | |
|---|---|
| `cloud` | `aws`, `azure` or `gcp`. Needed only when the document configures more than one provider or none |
| `location` | Azure: the location of every common resource that gives none. Google Cloud: the region of every subnet, address and object store that gives none, and zone `b` of it for a vm |
| `resourceGroup` | Azure: the resource group every common resource is created in. Required on Azure |
| `tags` | mapping of text: the [default tags](#default-tags). Every target that takes the common types |

`location`, `resourceGroup` and `tags` are refused on a document with no common resources.

### Default tags

```yaml
spec:
  settings:
    tags: {owner: platform, cost-centre: "4021", env: prod}
  resources:
    - id: net
      type: network
      params: {cidr: 10.0.0.0/16, tags: {env: test}}   # env: test wins
```

- Merged into the `tags` of every common resource; a resource's own tag of the same key wins.
  [Lab](../../operations/lab.md#tags) tags go on top of both.
- Written where the resource's own tags go: AWS tags, Azure tags, Google Cloud labels.
  Each resource carries them; provider-level defaults (AWS `default_tags`, Google
  `default_labels`, CloudFormation stack tags) are not used ([decision 0116](../../decisions/0116-default-tags.md)).
- Left off a resource that carries no tags on its cloud (an Azure subnet; a Google Cloud
  network, subnet or firewall rule), where its own tags are refused.
- Not applied to native resource types: give those their tags in their own params.
- On Google Cloud every tag, default or own, must be a valid label: a key starts with
  `a-z`; keys and values hold only `a-z`, `0-9`, `_` and `-`, at most 63 (stricter than the
  cloud, which also takes international lower-case letters). Otherwise `invalid-label`. A
  `${...}` value is left to the cloud.
- A secret in `spec.settings.tags` is refused, as in any [setting](index.md#settings): tags
  are plain metadata.

## Refusals

| Rule | When |
|---|---|
| `unsupported-param` | a param outside the vocabulary; or one this cloud cannot express (the message says why and what to write) |
| `missing-param` | a required param is not given; on Azure, a vm with no `sshKey`, or a resource with no location on Terraform; on AWS, a disk with no `vm` and no `location`, or a cluster with fewer than two subnets |
| `invalid-param` | a param of the wrong kind, a reference param that is not one `${id}`, a size or image of the wrong shape, a node pool that breaks the rules above, a `version` that is not a minor version, a firewall rule that breaks the rules above, a size bigger than the table, a disk `sizeGb` below 1, a twelfth disk on an AWS vm, a DNS record type other than the four, a CNAME with more than one value |
| `invalid-reference` | a read of a promised output that this cloud cannot give, such as `publicAddress` of an Azure vm with no address |
| `unsupported-state` | any state but `present` |
| `missing-resource` | Terraform: the cloud cannot be told from the document; or Azure with no `resourceGroup` |
| `invalid-setting` | a setting with a value that is not one it takes; `spec.settings.tags` that is not a mapping of text, or on a document with no common resources |
| `invalid-label` | Google Cloud: a tag, default or own, that is not a valid label |
| `duplicate-resource` | an id the document uses is one a common type adds |

## Why so few

Each type maps to one cloud service on every target. Load balancers and databases wait
until these have shown what works. See [decision 0040](../../decisions/0040-common-infrastructure-types-are-a-small-core-mapped-per-cloud.md).
