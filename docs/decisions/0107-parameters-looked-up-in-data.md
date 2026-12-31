# Parameters looked up in the data

| | |
|---|---|
| Area | Language, data |
| Status | **proposed**: issue 448 part 6, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 6 |
| Where it shows | [Giving values](../reference/dsl/parameters.md#giving-values) |

## Context

Plan section 7.5: a configuration's inputs come from the machine's data, as Puppet's
automatic parameter lookup does, so a value changes in a data file and nowhere else.

## The choice

- **`data.<document>.<name>`**, the document's `metadata.name`, is a source of a
  parameter's value between its `default` and every `--param-file`, the environment and
  `--param`. A composite's parameters are not looked up: they come from `with`.
- **Only declared names are read.** The rest of the mapping is ordinary data; a value that
  is not a mapping is not looked up.
- **The merged data is what is read**: layers, `--data` and `--set` merge first.
- **Checked like any value**, with "given by the data" in the message.
- **Never a `final` or `sensitive` parameter**: data is written down, so a secret never
  comes from it, and a fixed value is not given.
- **Literal**: a looked-up value is data, never evaluated.

## Alternatives

- Looking up under a separate key such as `data.params.<document>`. Not taken: the plan
  and Puppet use the configuration's name.
- Opting in per parameter. Not taken: parameters are new in this release, so no document
  relies on the old behaviour.
