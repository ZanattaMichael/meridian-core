# Every unary plugin call has a deadline, and a tool-running call is given longer

| | |
|---|---|
| Area | Plugins |
| Status | **proposed**: the owner chose the numbers on issue 342 (option B, 2026-12-25), before the build |
| Made in | the work for issue 342 |
| Where it shows | [the plugin protocol: deadlines](../contributing/writing-a-plugin.md#deadlines) |

## Context

`Check`, `Probe` and `Facts` had deadlines; `Emit`, `Import`, `ExportSchemas`, `Outputs`,
`Identifiers` and `Inspect` waited forever. A plugin that hung on one left `meridian` hanging,
and `plan` and `apply` hold the state lock while they call `Emit` and `Outputs`. One number for
all six does not fit: `Emit` and `Import` are transforms in the plugin's process, while
`ExportSchemas`, `Identifiers` and `Inspect` run the tool, which may download providers first
(terraform's `init`), and one SDK fetch may take 600 s.

## The choice

| Call | Deadline | Runs the tool |
|---|---|---|
| `Emit` | 120 s | no |
| `Import` | 120 s | no |
| `ExportSchemas` | 900 s | yes |
| `Outputs` | 60 s | yes, one read of state the tool holds |
| `Identifiers` | 600 s | yes |
| `Inspect` | 600 s | yes |

- **A pure call is bounded tightly; a tool-running call above the SDK's 600 s fetch limit**, so
  the tool's own error surfaces before the deadline does.
- **Each number is a named constant beside its call** in
  [`client.rs`](../../crates/meridian-plugin-host/src/client.rs). There is no setting or flag
  to change them.
- **One host helper makes every unary call**, sending the deadline with the request and
  awaiting no longer than it.
- **A deadline is answered in the shape the call already fails in**: `EmitError` for `Emit`,
  `ImportFailure` for `Import`, `RunFailure` for the rest; each names the call, the target and
  the seconds waited, and says the tool may still be running. The host stops waiting; it does
  not stop the plugin's handler or its tool, since `Cancel` reaches only streaming calls.
- **An `Outputs` read that fails in the plugin, deadline included, is a run warning.** The
  outputs stay unknown, as before.

## Alternatives

- **600 / 120 / 60 / 60 / 60 / 60 s** (the refiner's): a cold schema export and a slow
  terraform read fail on healthy runs.
- **These numbers plus a `--plugin-call-timeout` override**: one more flag and doc row before a
  real case needs it.
