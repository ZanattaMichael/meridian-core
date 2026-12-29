# A directory given to a command is the workflow its documents make

| | |
|---|---|
| Area | Language |
| Status | **proposed**: the owner chose it on 2026-12-28, over a single-header `Workflow` kind |
| Made in | the work on writing a workflow one file per stage |
| Where it shows | [CLI](../reference/cli.md), [Files](../reference/dsl/index.md#files), [Workflows: Windows web server](../quickstart/workflows.md#windows-web-server) |

## Context

A workflow of three tools was one file of three documents, each with its own `apiVersion`,
`kind` and `metadata`, separated by `---`. Writing one file per document already worked,
but every file had to be named on the command line, and Infrastructure documents ran in the
order given.

## The choice

- **A directory is a path a document command takes**: `validate`, `compile`, `plan`,
  `apply`, `drift`, `rollback`, `destroy`, `inspect`, `migrate`, `secret check` and
  `secret set`.
- **What it gives**: the files directly in it named `*.yaml`, `*.yml` or `*.json` (any case,
  links followed) whose text carries a `meridian/` `apiVersion`, sorted by name. Not taken:
  data files (no `apiVersion`), tests, labs and module manifests (as `meridian fmt` skips
  them), stored teardowns (`*.teardown.*`, reached through their source, decision 0062) and
  subdirectories.
- **A file that looks like a stage but does not read as one is an error**: an `apiVersion`
  key misspelt or naming another version than `meridian/`, or a file that is not text. A
  stage never drops out of a run unseen.
- **A directory with no document is an error.**
- **A saved plan records the files**, so `apply DIR --plan FILE` matches the plan only while
  the directory holds the same files.
- **Order between documents comes from the documents**: `targetHost`, `imports` and
  cross-document `dependsOn` (decision 0068). File names order only documents nothing ties.
- **Every document keeps its own header.** One document is one tool, its kind, its name and
  its labels.

## Alternatives

- **A `Workflow` kind holding stages under one header.** Shorter, but a second way to write
  the same documents, and the schema, `fmt`, `lint`, the language server, `import` and
  `retarget` all read one document as one tool. Not taken.
- **Searching subdirectories.** A workflow's directory then picks up whatever sits under it.
  Not taken; name each directory.
