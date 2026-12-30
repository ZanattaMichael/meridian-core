# Data per endpoint

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 6 |
| Made in | issue 448 part 6 |
| Where it shows | [Layered data, per endpoint](../reference/dsl/data.md#per-endpoint) |

## Context

Datum resolves a node's data from layers named by the node (`%{Node.Role}`). With an
[Inventory](0108-inventory-and-endpoints.md), each instance runs on one endpoint and needs
the data of that endpoint.

## The choice

- **One resolve per instance**: the `Data` document is resolved for each instance with its
  endpoint, and the instance reads that data. Other documents read the run's data.
- **Paths** read `%{endpoint.name}`, `%{endpoint.address}`, `%{endpoint.labels.<key>}` and
  `%{endpoint.vars.<key>}`. Only values of letters, digits, `.`, `_` and `-`, not starting
  with `.`, are readable, so an inventory cannot point a layer outside the repository or
  nest another `%{`. Command-line values under `endpoint.` are dropped.
- **`when`** reads an `endpoint` root beside `input`.
- **The run's data** leaves out the layers that read `endpoint.*` when any document runs on
  endpoints. With no document on endpoints, such a `when` is an error.
- **`meridian explain --endpoint NAME`** resolves for one endpoint.

## Alternatives

- An endpoint's vars as a layer of their own. Vars stay `endpoint.vars`; a layer file per
  node does the same and is shown by `explain`.
- Facts gathered from the host as path values. Needs a connection at compile; later.
