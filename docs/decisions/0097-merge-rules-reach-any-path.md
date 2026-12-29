# Merge rules reach any path

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 2, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 2 |
| Where it shows | [Layered data](../reference/dsl/data.md#rules), [Compile rules](../reference/compile-rules.md) |

## Context

Decision 0096 gave a `Data` document `replace`, `deep` and `append` for top-level keys only.
Datum and Hiera also merge lists of mappings by a key, set rules below the top level, and
let a layer knock a value out.

## The choice

- **Strategies** added to [0096](0096-a-data-document-lays-out-the-layers-and-how-each-key-merges.md):
  `prepend`, `mergeByKey` (with `key`) and `forbid`. `append`, `prepend` and `mergeByKey`
  merge mappings key by key. `hierarchy.yaml` names them `prepend`, `merge-by-key`, `forbid`.
- **Rule fields**: `unique`, `key`, `sortBy` (numbers before text), `nulls: keep | remove`,
  `final`. `append` with `unique: true` is `append` with a flag, no longer
  `unique-array-merge`.
- **Key paths**: a rule's key is a top-level key or a dotted path; `*` matches one key. A path
  takes its own rule, else the nearest rule above it, else `default`. Between two patterns,
  the earlier literal key beats `*`. `final` holds for its own path only.
- **`forbid`** errors when a second layer sets the path. **`final`** errors when a later layer
  changes the merged value; repeating it is allowed. Both are checked on the result after each
  layer, so replacing, unsetting or nulling a key above does not get past them. Both errors
  name the two layers.
- **A merge rule below a `replace` or `forbid` key** is refused at load: it would never apply.
- **Directives** are single-key mappings in a layer: `$replace`, `$unset`, `$append`,
  `$prepend`. They apply to `Data` layers and `hierarchy.yaml` layers, not to `--data` or
  `--set`.
- **`meridian explain`** shows the rule of the path asked for, with its fields.
- **Deferred**: layer `paths` lists and globs, `when` on a layer and `from:` data sources go
  with per-endpoint data in issue 448 part 6.

## Alternatives

- **YAML tags (`!replace`, `!unset`).** The parser refuses unknown tags, and a tag is lost
  when a layer is JSON. Not taken: the `$` mappings read the same in YAML and JSON.
- **Datum's `--` knockout prefix.** Changes what a string means. Not taken.
