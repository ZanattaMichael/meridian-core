# Composites

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 5, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 5 |
| Where it shows | [Composites](../reference/dsl/composites.md) |

## Context

Plan section 8 calls for a named group of resources with parameters, used inside a document
as one resource, expanded by the core so that it works on every target. Issue 448 part 5
asks for it to be referenced by name and called with parameters.

## The choice

- **`kind: Composite`** with `parameters`, `functions`, `resources` and `targets`. Like
  `Definitions`, it compiles nothing: the parser returns it beside the documents, and
  loading attaches to each document the composites it uses, with those they use in turn.
- **An instance** is a resource with `composite:` and `with:`. Resolving expands it beside
  `forEach`, before conditions are pruned and before anything is sorted.
- **Names are `<instance>_<id>`**, not the plan's `<instance>.<id>`: Terraform refuses a dot
  in a name, and a dot ends the id in a `${id.path}` reference. References inside the
  composite follow the new name.
- **Edges.** The instance's `dependsOn` and `notifies` go on each of its resources, and an
  edge to the instance becomes an edge to each. Notifying an instance is refused.
- **Sealed.** A composite reads its parameters, its own functions, `meridian` and `each`;
  `validate` refuses `data`, `var`, `cond` and `secret`. A secret reaches it as a sensitive
  parameter given in `with`, the one source that may give a sensitive parameter.
- **Limits.** Nesting at most 16 deep, circles refused by `validate`, and at most 50,000
  resources per document after every expansion.

## Alternatives

- Expanding at load time. Not taken: `with` and `forEach` read data, which is known only
  when the document resolves.
- Letting a composite read the document's data. Not taken: a composite moved to another
  project would then mean something else there.
