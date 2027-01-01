# Default tags

| | |
|---|---|
| Area | Language, infrastructure |
| Status | **proposed**: issue 441 |
| Made in | issue 441 |
| Where it shows | [Common infrastructure types, default tags](../reference/dsl/common-infrastructure-types.md#default-tags) |

## Context

Cloud estates require the same tags (owner, cost centre, environment) on everything. The
common types took tags only per resource.

## The choice

- **`spec.settings.tags`**: a mapping of text, read by every target that takes the common
  types. Refused on a document with no common resources.
- **Merged per resource**: under the resource's own tags, which win; lab tags on top.
- **Written on each resource**, through the resource's own tag mapping. The AWS provider's
  `default_tags` and CloudFormation stack tags are not used.
- **Skipped where a cloud carries none** (Azure subnet; Google Cloud network, subnet,
  firewall rule), where a resource's own tags are refused.
- **Common types only**: native types keep their own tags.
- **Google Cloud labels checked at compile**: every tag, default or own, a key starting with
  `a-z`, keys and values of `a-z`, `0-9`, `_` and `-`, at most 63 (ASCII only, stricter than
  the cloud). Refused as `invalid-label`.
- **No secrets in settings**: a secret in any `spec.settings` key is refused before the
  plugin is asked. Settings reach a plugin as plain text, a secret masked, and tags are
  plain metadata on every resource.

## Alternatives

- Provider-level defaults (AWS `default_tags`, Google `default_labels`, CloudFormation stack
  tags): `azurerm`, Bicep and ARM have none. Per-resource tags behave the same on every
  target and cloud, and show in `plan`.
- Applying them to native types: each tool names its tag param differently, and some
  types take none.
- Warning instead of refusing a bad label: Google Cloud refuses it at apply.
