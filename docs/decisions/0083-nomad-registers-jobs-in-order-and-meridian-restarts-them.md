# Nomad registers jobs in order and Meridian restarts them

| | |
|---|---|
| Area | Targets |
| Status | **accepted** for `notifies`, `dependsOn` and the types (owner, option A on issue 48, 2026-12-28); **proposed** for the job vocabulary and field checks |
| Made in | the pull request for issue 48 |
| Where it shows | [nomad](../targets/nomad.md), [Dependencies and notifications](../concepts/dependencies.md), [plugin settings](../reference/plugin-settings.md#nomad) |

## Context

Nomad has no ordering between jobs, and its one way to react to a change, a template's
`change_mode`, sits inside a job where no resource can name it. Nomad's JSON decoder drops
unknown fields and matches names regardless of case.

## The choice

- **One type, `job`.** `namespace`, `variable` and `volume` are refused with
  `unsupported-resource-type` and the reason: a namespace needs a management token, a variable
  can hold a secret, a volume cannot converge on a re-apply.
- **Vocabulary: Nomad's JSON job specification** (`Datacenters`, `TaskGroups`, `Tasks`),
  written as `jobs/<id>.json` and run with `-json`. Groups and tasks are nested params. Not the
  HCL spelling: Nomad calls the JSON its HCL parser reads unspecified, and HCL needs a writer.
- **Every field name is checked** against a table generated from Nomad's `api` package
  (`plugins/nomad/tools/fields.py`, Nomad 2.1.1), at every depth it declares, case included.
  Free-form maps (`Config`, `Meta`, `Env`) pass through. Server-set fields are refused.
- **`dependsOn`**: jobs are registered one at a time in order with `nomad job run` without
  `-detach`, which waits for scheduling and, for a service job, its deployment. The setting
  `wait-timeout` (300 s) bounds each; expiry is `timed-out`. The first failure stops the apply.
- **Apply plans each job again** and runs it with `-check-index` set to that plan's
  `JobModifyIndex`; an unchanged job is not run.
- **`notifies`**: `restart` on a job is Meridian-run (decision 0056) as
  `nomad job restart -yes -on-error=fail`. Any other action is `unsupported-action`.
  `native_notify` and `synthetic_notify` are false; `change_mode` is an ordinary param.
- **Outputs** are paths into `nomad job status -json`.

## Alternatives

- **Refuse `notifies` and `dependsOn`** (the first criteria). Rejected by the owner: Meridian
  fills the gap.
- **A synthetic notify** (a checksum in job `Meta`). Rejected: it redeploys rather than
  restarts, and cannot combine with `acts` for the same type and action.
- **The HCL vocabulary, converted to API JSON by the plugin.** Rejected for now: durations,
  labelled blocks and ports differ between the two, and a converter is a second Nomad parser.
