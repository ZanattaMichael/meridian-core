# Definitions, `final` and requirements

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 4, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 4 |
| Where it shows | [Shared declarations](../reference/dsl/definitions.md), [Variables](../reference/dsl/interpolation.md#variables), [Requirements](../reference/dsl/requires.md) |

## Context

Plan sections 9.2, 9.4 and 9.5 (decision K) call for declarations shared by every document
of a run, a document's own used over a shared one, and `final` to refuse that. The owner's
model is DscPipelineRunner's layered files, where a more specific file wins; the refusal is
new in Meridian.

## The choice

- **`kind: Definitions`** holds parameters, functions, variables, conditions, secrets and
  credentials. It compiles nothing: the parser returns it beside the documents, and loading
  reads each declaration into every document of the run.
- **One scope.** A run's `Definitions` documents are one scope around every document, so a
  name is declared once among them. A shared declaration reads only shared names, data and
  `meridian`, checked on the `Definitions` document alone, so it means the same in every
  document.
- **Overriding.** A document's own declaration of a shared name is used, and the run prints a
  note naming both.
- **`final`** refuses a document's own declaration of the name at `validate`, naming both.
  On a variable or a condition it is written in the long form; on the others, as a field.
- **Long form.** A variable takes `value`, `description`, `final` and a parameter's checks,
  run on the worked-out value. Checks other than `enum` need a `type`. A condition takes
  `value`, `description` and `final`.
- **Editors** read the `Definitions` documents of a file's directory, the files a run of that
  directory reads.
- **`spec.requires`** (plan 9.6): `meridian`, `environment`, `data`, `plugins`, `targets` and
  `tools`, checked after the plugins load and before anything is resolved, for the documents
  the run selects and every `Definitions` document. `endpoints` and `facts` wait for
  per-endpoint data (part 6).
- **Nothing a requirement names runs.** A program is looked for on `PATH`; a version is
  only checked for a target's tool, as its plugin reports it. An environment variable is
  tested for being set and never read out.

## Alternatives

- A new document kind that compiles. Not taken: every command that walks documents would
  need to skip it, and it has no target.
- A later `Definitions` document overriding an earlier one. Not taken: their order is the
  order of the files on the command line, which a reader cannot see; a name declared twice
  is an error instead.
- Running `<program> --version` for `tools`. Not taken: it would run a program a document
  names, on the machine running Meridian.
- A list of final names on the `Definitions` document. Not taken: the plan puts `final` on
  the declaration, beside its value.
