# Inventory and endpoints

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 6, owner's choice on 2026-12-30 to build it within the issue |
| Made in | issue 448 part 6 |
| Where it shows | [Inventory and endpoints](../reference/dsl/inventory.md) |

## Context

Plan sections 10.3 and 10.4: one configuration runs on many hosts, each with its own
values. Data per endpoint and configurations assigned from data (plan 7.5) need it.

## The choice

- **`kind: Inventory`**: endpoints (`name`, `address`, `labels`, `vars`, `credential`) and
  groups (`members`, `selector`, `vars`). Hosts only; cloud and cluster endpoints stay
  `spec.endpoint`. One per run.
- **`spec.endpoints`** on a ResourceSet: `names`, `groups`, `selector`. Not with
  `targetHost`.
- **Instances at load**: the document is replaced by one per endpoint, named
  `<document>@<endpoint>`, before validation, so every command, plan, report and state
  directory sees ordinary documents. `meridian_ir::is_run_name` accepts the `@` form.
- **`endpoint.*`** is carried in the instance and read from Meridian's own key of the data,
  so every resolve sees it without new arguments. `--set` cannot write it.
- **Addresses** take only host-name characters; nothing that starts like an option.
- **Values are literal**: an endpoint's labels and vars are data.

## Alternatives

- Endpoint `type`, `connection` and `sources` (plan 10.3). Not needed for hosts; later.
- `when` on an endpoint. A selector covers choosing; a condition can follow.
