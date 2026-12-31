# Configurations assigned from data

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 6 |
| Made in | issue 448 part 6 |
| Where it shows | [Inventory, `assign`](../reference/dsl/inventory.md#assign) |

## Context

In Datum a node's data lists its configurations (`Configurations: [...]`). Plan 7.5 wrote
this as `assign: data.configurations` on a workflow step. Meridian has no workflow kind; a
run is the documents it is given.

## The choice

- **On the document**: `spec.endpoints.assign: data.configurations`. Each instance is kept
  only when its endpoint's data, [resolved for it](0109-data-per-endpoint.md), lists the
  document's `metadata.name` at that key.
- **A filter**: `names`, `groups` and `selector` choose; `assign` only leaves out. The data
  cannot make a document run on an endpoint it did not choose.
- **Strict value**: a list of text, or missing. Anything else is an error, per endpoint.
- **No teardown**: an instance no longer assigned is left out of the run.

## Alternatives

- `assign` on a workflow step (plan 7.5). Needs a workflow kind; the document form gives the
  same result in one place.
- Tearing down what the data no longer assigns. Needs the state of every instance read
  before the run; later, with `meridian destroy` doing it today.
