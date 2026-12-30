# Data layers: several files, globs and `when`

| | |
|---|---|
| Area | Data |
| Status | **proposed**: issue 448 part 6, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 6 |
| Where it shows | [Layered data](../reference/dsl/data.md#several-files-and-conditions) |

## Context

Plan section 7.2 gives a layer `paths` (a list, or a glob) and `when`. Decision 0097 left
both to part 6.

## The choice

- **`paths`** is a path or a list of paths; each may be a glob. Each file is a layer of its
  own under the layer's name, in the order written, a glob's matches in name order. A file
  named twice is read once.
- **Globs** take `*` and `?` within one directory, no `**`. They stay in the document's
  directory and pass over hidden entries and links, as a layer path does.
- **`when`** is a condition over the command line's values, read as `input.<key>`: the
  values `%{KEY}` reads. It cannot read `data`, which the layers make.
- **Limits**: 1,000 files per layer.

## Alternatives

- Reading `data.*` in `when`. Not taken: a layer would depend on the result it is part of.
