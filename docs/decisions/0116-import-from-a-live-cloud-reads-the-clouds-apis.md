# Import from a live cloud reads the cloud's APIs

| | |
|---|---|
| Area | Core |
| Status | **proposed**: issue 443, owner's choice on 2026-12-30 of route B, Azure first |
| Made in | issue 443 |
| Where it shows | [Importing, from a live estate](../operations/importing.md#from-a-live-estate) |

## Context

`meridian import` read tool files only, and `adopt` takes over resources whose names the
author already knows. Neither starts from what exists in a cloud.

## The choice

- **Meridian reads the APIs itself** (route B). One read-only reader per cloud, no vendor
  tool, no plugin.
- **A crate of its own, `meridian-cloud`**: the transport (`http`) and the readers. The CLI
  and `meridian-test` both depend on it; the lab's deletes stay in `meridian-test`, built on
  its transport. Not the SDK: every plugin links that.
- **Read-only by its API**: an import's reader has no method that sends anything but a token
  request, a query and a `GET`.
- **A credential from the project**: `meridian.yaml`'s `spec.credentials` takes `aws`,
  `azure` and `gcp` (decision 0047); `--credential NAME`, or the only one of the cloud's
  type. Never a secret on the command line.
- **Azure first**: Resource Graph, scoped to one resource group of the credential's
  subscription, keeping `properties`; API versions from each provider's registration
  (newest stable). Logins: client secret and managed identity; a certificate is refused
  for now.
- **The document targets `bicep`**: Graph's rows are already Resource Manager's shape, so
  each keeps Azure's own type, `Namespace/type@version`, with what Graph reports minus what
  Azure sets itself. A virtual network whose subnets set only a range becomes `network` and
  `subnet`; a Standard static IPv4 address with nothing else set becomes `address`. A literal
  id of another imported resource becomes a reference.
- **Every resource adopts its ARM id.** On `bicep` that changes nothing and the compile
  warns; the first plan is empty when the properties match.
- **`ImportedResource.adopt`**: an additive protocol field, so an importer can write
  `adopt` too.
- **Follow-ups, each its own part of issue 443**: Google Cloud (Cloud Asset `ListAssets`
  with resource data); AWS (Cloud Control `ListResources` + `GetResource`, which needs
  `adopt` on `cloudformation` or a CloudFormation-to-`aws_*` mapping for `terraform`); the
  `arm` target; certificate logins. The AWS and Google Cloud lab transport moves into the
  crate with its reader.

## Alternatives

| Route | Cost | Why not |
|---|---|---|
| A. The vendor's exporter (`aztfexport`, the CloudFormation IaC generator, `gcloud resource-config bulk-export`) | a vendor tool each | AWS's generator writes to the account; `aztfexport` defaults to `az` login; Google's is Preview, needs Config Connector and a bucket role; Meridian still writes the mapping |
| C. An `Importer` plugin service per cloud | proto, SDK, host, fake target, three plugins | no plugin author has asked for it |
