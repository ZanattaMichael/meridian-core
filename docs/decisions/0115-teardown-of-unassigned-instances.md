# Teardown of instances the data no longer assigns

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448, owner's choice on 2026-12-31 to build it |
| Made in | issue 448 |
| Where it shows | [Inventory, `assign`](../reference/dsl/inventory.md#assign) |

## Context

Datum removes a configuration from a node when its data stops listing it.
[Decision 0110](0110-configurations-assigned-from-data.md) left such an instance out of the
run, still applied.

## The choice

- **`apply` destroys it**: an instance that `assign` leaves out and that the state records as
  applied is destroyed in the same run, after every other stage succeeds. A failed or
  refused apply destroys nothing.
- **As `destroy` would**: with the teardown stored for that instance, or the target's own
  inverse. An edited teardown whose source changed is refused unless `--yes`.
- **Teardowns per instance**: a configuration management document on endpoints stores one
  teardown per instance, from that instance's data.
- **Shown first**: `plan` and `apply` name each one on standard error.
- **Opt out**: `apply --keep-unassigned` leaves them. `apply --plan` never destroys them:
  it carries out only the plan.

## Alternatives

- Leaving them in place, with `meridian destroy` to remove them (decision 0110). A node's
  data then no longer says what runs on it.
- Destroying before the apply. A failed apply would leave the node with neither.
