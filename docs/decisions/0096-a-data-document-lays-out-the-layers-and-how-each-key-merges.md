# A Data document lays out the layers and how each key merges

| | |
|---|---|
| Area | Language |
| Status | **proposed**: the owner asked for a file like Datum's `Datum.yml` on 2026-12-29 (issue 448, part 1) |
| Made in | issue 448 part 1 |
| Where it shows | [Layered data](../reference/dsl/data.md), [CLI](../reference/cli.md#explain), [Compile rules](../reference/compile-rules.md) |

## Context

`--data` files merged only by top-level key, and the deep-merge engine (`meridian-resolve`)
ran only in `meridian rules check`. Decision 0008 kept compile rules out of `compile`,
`plan` and `apply` until those commands read a hierarchy themselves.

## The choice

- **`kind: Data`** is a document among the others, in its own file or in the same file as
  the documents it feeds. `spec.layers` lists the layers least specific first (Datum's
  `ResolutionPrecedence`, reversed). `spec.merge.default` and `spec.merge.keys` set the
  strategy per top-level key (Datum's `lookup_options`).
- **A layer** has a `name` and one of `path` (a YAML or JSON file relative to the document,
  which may read `%{KEY}`) or `values` (written in place). A missing file is an error unless
  the layer is `optional: true`.
- **`%{KEY}`** reads a top-level text, number or true/false value of a `--data` file, and a
  `--set` value over it. `${{ endpoint.* }}` paths come with per-endpoint data (part 6).
- **Strategies**: `replace` (the default), `deep`, `append`, and `append` with `unique: true`
  and an optional `key`. `prepend`, `mergeByKey`, `forbid`, key paths and the in-data
  directives come in part 2, and are refused until then.
- **Who reads it**: `compile`, `plan`, `apply`, `drift`, `rollback`, `destroy`, `inspect` and
  `meridian test` merge its layers, then the `--data` files (each replacing a top-level key
  whole), then `--set`. Every target receives the same values. `validate` and every command
  that loads documents report a Data document that does not read.
- **One per run.** Two Data documents among the documents are an error.
- **Compile rules run in every command that reads a Data document**: `rules.yaml` beside it,
  or the file `spec.rules` names. This supersedes decision 0008 for these runs.
  `meridian rules check --hierarchy` takes a Data document as well as a `hierarchy.yaml`.
- **No layer but `--set` may set `meridian`**, Meridian's own key.
- **`meridian explain KEY [FILES]`** prints the merged value, the strategy, and each layer
  that sets the key with its value, least specific first.
- **Without a Data document nothing changes.** A single file with its own `variables`, and
  `--data` files merged by top-level key, work as before.

## Alternatives

- **A `--hierarchy FILE` option on every command, reading `hierarchy.yaml`.** A second file
  format beside the documents, and not part of what a directory holds. Not taken.
- **Deep-merging `--data` files.** Changes what existing data produces. Not taken: deep merge
  is asked for in a Data document.
