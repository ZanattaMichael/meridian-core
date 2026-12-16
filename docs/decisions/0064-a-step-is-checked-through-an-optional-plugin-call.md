# A step's tool, endpoint and credential are checked through an optional plugin call

| | |
|---|---|
| Area | Runs |
| Status | **proposed**: made during the work, not yet accepted or changed by the owner |
| Made in | the pull requests for issue 218: part 1 (the call), part 2 (the `meridian doctor` command) |
| Where it shows | [Writing a plugin](../contributing/writing-a-plugin.md) |

## Context

A plugin that will not start, a credential nobody issued and an endpoint that does not
answer all end as one failed step after a run has begun. Issue 218 asks for a check of a
step's tool, endpoint and credential, run on demand, that changes nothing and names a
fix.

## The choice

- **An optional `Runner.Check` call**, declared by `Describe.checks` (protocol 2,
  ignored by a side that predates it). It takes the context, the artifact, the
  endpoint and a `collect` flag, and returns named read-only checks — each
  `{ name, status, detail, fix }` with a status of `ok`, `warn`, `fail` or
  `skipped` — plus any evidence gathered.
- **Read only by contract.** A check may run the tool's own read-only commands (a
  reachability probe, a version, a status), but changes nothing: no apply, no write
  to the tool's state.
- **A check is handed the step's credential and none of the document's
  secrets.** The host sends the run context with the credential's values and
  with no secret of the document: a check tests whether a credential is
  accepted, and needs no password of the document to probe a host.
- **The call has a deadline**: 30 s by default, and `meridian doctor --timeout` in
  part 2. Running out is reported as one `endpoint` check that failed, "timed out
  after N s", because an endpoint that does not answer is what `doctor` is most
  often pointed at.
- **The host masks and caps the answer.** Every `name`, `detail`, `fix` and the
  evidence is put through the run's masker on the way back, and evidence is cut at
  1 MiB with a marker. A plugin is not trusted to have left a secret out: one that
  echoes its tool's own state would otherwise carry a value into a bug report.
- **A status the plugin did not give reads as `warn`**, with the detail "the plugin
  reported no status", never as `ok`.
- **The plugin checks its tool and endpoint; the core checks the rest.** The plugin's
  checks cover the tool, the endpoint and the credential. The core adds the ones it
  owns: the plugin is present, its signature and protocol are good, secrets and
  credentials resolve, the state backend is readable and the lock is free or held by
  whom.
- **A plugin that cannot check says so**, and its checks are reported `skipped`,
  never `ok`. A host asks `Check` only of a plugin whose `Describe.checks` is true, so
  a plugin built before the field is never asked.
- **`collect` gathers the engine's own evidence** for a bug report. It is
  opt-in, because it may take as long as the tool's own status command.
- **`meridian doctor` exits 1 on any `fail`** and prints `ok`, `warn` and `fail` lines
  with the fix. A `warn` is not a failure; a `skipped` check is named, not hidden.

## Alternatives

- **Ask every plugin, and read a plugin that does not answer as a failed check.**
  Rejected: a plugin built before `Describe.checks` exists would be reported as
  broken, so a host asks only a plugin that declares the call, and one that cannot
  check reports its checks `skipped`.
- **Let the plugin report its own status word for a check it did not give.** Rejected:
  a missing status reads `warn`, never `ok`, so a command cannot exit 0 on a check
  that never passed.
