# A project chooses what runs only when trusted

| | |
|---|---|
| Area | Plugins |
| Status | **proposed** |
| Made in | the 2026-12-30 security review |
| Where it shows | [Plugin settings](../reference/plugin-settings.md), [Plugin signatures](../reference/plugin-signatures.md), [Expressions](../reference/dsl/expressions.md) |

## Context

`meridian.yaml` is committed with the project, and a pull-request pipeline runs `plan` on
whatever a branch holds. Plugin signatures covered target plugins only.

## The choice

- **A setting says what it is.** `Setting::runs_program` and `Setting::takes_arguments`
  mark a setting that names a program or carries arguments; `Describe` carries it as
  `Setting.kind`. A plugin that predates the field is judged by name: `program`, and names
  ending in `args`. A test fails when a setting whose description names a program is not
  marked.
- **Trust is the operator's.** Without `--trust-project-settings` or
  `MERIDIAN_TRUST_PROJECT_SETTINGS=1`, a plugin is not started when `meridian.yaml` sets a
  program or arguments setting to anything but its default. Taken without trust: a value the
  environment variable overrides; a program named by a declared alternative (`tofu` for
  `terraform`); an absolute path outside the project to a program of the default's or an
  alternative's name; a program in the quick start's tools directory.
- **Every program from a plugin directory is checked.** `--plugin-signatures` applies to
  `meridian-backend-*`, `meridian-policy-*`, `meridian-analyze-*` and `meridian-notify-*`
  as to target plugins. A `command` sink runs what the operator named and is not checked.
- **A value has a size.** A value one expression or one interpolated text builds is at most
  16 MiB (`MAX_VALUE_WEIGHT`), checked where values grow: `+`, list and map literals,
  function calls and interpolation.

## Alternatives

- **Drop program and arguments settings from `meridian.yaml`.** Breaks the quick start, which
  records the tool it installed there.
- **A trust store per project, keyed by the manifest's hash.** Needs a command and a file
  outside the project; the flag and the variable cover pipelines and shells today.
- **Refuse only relative paths.** An absolute system program with project-chosen arguments
  (`sh` with `-c`) runs the same code.
