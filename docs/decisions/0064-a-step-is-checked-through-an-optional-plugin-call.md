# A step's tool, endpoint and credential are checked through an optional plugin call

| | |
|---|---|
| Area | Runs |
| Status | **proposed**: made during the work, not yet accepted or changed by the owner |
| Made in | the pull requests for issue 218: part 1 (the call), part 2 (the `meridian doctor` command) |
| Where it shows | [Writing a plugin](../contributing/writing-a-plugin.md) |

## The choice

- **An optional `Runner.Check` call**, declared by `Describe.checks` (protocol 2,
  ignored by a side that predates it). It takes the context, the artifact, the
  endpoint and a `collect` flag, and returns named read-only checks — each
  `{ name, status, detail, fix }` with a status of `ok`, `warn`, `fail` or
  `skipped` — plus any evidence gathered.
- **Read only by contract.** A check may run the tool's own read-only commands (a
  reachability probe, a version, a status), but changes nothing: no apply, no write
  to the tool's state.
- **The plugin checks its tool and endpoint; the core checks the rest.** The plugin's
  checks cover the tool, the endpoint and the credential. The core adds the ones it
  owns: the plugin is present, its signature and protocol are good, secrets and
  credentials resolve, the state backend is readable and the lock is free or held by
  whom.
- **A plugin that cannot check says so**, and its checks are reported `skipped`,
  never `ok`. A host asks `Check` only of a plugin whose `Describe.checks` is true, so
  a plugin built before the field is never asked.
- **`collect` gathers the engine's own evidence**, masked, for a bug report. It is
  opt-in, because it may take as long as the tool's own status command.
- **`meridian doctor` exits 1 on any `fail`** and prints `ok`, `warn` and `fail` lines
  with the fix. A `warn` is not a failure; a `skipped` check is named, not hidden.

## Status

Proposed.
