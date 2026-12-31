# `extends`: one document as an overlay on another

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 6, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 6 |
| Where it shows | [Overlays: `extends`](../reference/dsl/extends.md) |

## Context

Plan section 7.6: an environment's document is the shared one with a few changes. The
owner asked that configuration merges across documents be tested thoroughly, security
included (2026-12-30).

## The choice

- **`spec.extends: <metadata.name>`** names a base of the same kind in the run. The two
  are merged in `meridian_ir::extends::apply`, right after parsing and before shared
  declarations, module-shipped items and composites, so everything after reads one
  document.
- **Resources by `id`**: `params` and `with` merge deep; other fields the overlay gives
  replace; `remove: true` drops one; new ids go last. A changed `type` is refused.
- **Declarations by name**, overlay's entry first; `settings` merge deep; scalars and
  `targetHost`/`endpoint` are the overlay's when given, so an overlay cannot clear them.
- **`final` holds**: an overlay may not declare a name a base in its chain marks `final`
  (parameter, function, variable, condition, secret, credential), as decision 0100 refuses
  it from a more specific document.
- **`remove: true`** entries give only `id`; an overlay entry for an existing id may not
  give `include`.
- **A base that is extended is not run on its own.** A run that wants both writes a
  second overlay with no changes.
- **Chains** at most 16 long; a loop is refused, naming it.
- **No new code path**: the merged document goes through the same validation and
  expression rules as one written whole.

## Alternatives

- Running the base as well. Not taken: an environment's overlay and its base would
  apply to the same host twice.
- Merging by position. Not taken: ids are what plans, errors and `dependsOn` use.
