# A probe is its own call, and it shares `Check`'s result

| | |
|---|---|
| Area | Plugins |
| Status | **proposed**: the behaviour was settled by the owner on issue 223 (2026-12-08), before the build |
| Made in | the work for issue 223 |
| Where it shows | [the plugin protocol](../contributing/writing-a-plugin.md#declaring-probes), [compatibility](../reference/compatibility.md) |

## Context

`meridian doctor` (#218) needs checks every target shares: is the tool
installed, does the endpoint answer, is the credential accepted. Those are
answered by `Runner.Check`, and the host holds its answer to the same rules
whatever the target is.

The useful probes are the other half, and they differ by engine: a Puppet
agent lock held, a DSC node waiting on a reboot, a pod in `CrashLoopBackOff`,
a Terraform state lock. Each has a well-known command and a person who knows
it, and Meridian ran none of them. The question put to the owner was whether
they belong in `Check`'s list or in a second call.

## The choice

- **`Probe` is a new call behind the probes a plugin declares.** A plugin that
  names no probe is skipped, and a report says the target offers none — the
  call existing breaks no plugin, so no plugin has to be revisited at once.
- **A new method name, not a second implementation.** `ProbeRequest` and
  `ProbeResponse` reuse `CheckResult` and its status enum, the host's masker,
  the 30 s deadline ([`CHECK_TIMEOUT`](../../crates/meridian-plugin-host/src/client.rs))
  and the 1 MiB evidence cap, and one host helper serves both calls. What a
  probe found is read by the same code that reads a check.
- **The probe names are declared in `Describe`.** `DescribeResponse.probes` is
  a list of `ProbeDecl` — a name, a one-line purpose, and whether it belongs to
  the default set — so the reference pages can list per target what can be
  probed, the way rules and settings are listed. The list itself is the
  capability: a plugin that declares one answers `Probe`, and a plugin that
  declares none is never asked.
- **A probe may read with a credential and never changes anything.** The
  request carries the step's credential and none of the document's secrets, as
  `Check` does. A missing credential is a warning naming the provider and what
  it would unlock, never a refusal.
- **Probes stay off the `plan` and `apply` path.** They never run
  automatically after a failure and never from `diagnose`, which reads the
  record and runs nothing ([0051](0051-diagnose-reads-the-record-and-runs-nothing.md)).
  `meridian probe` asks; that is the only way a probe runs.
- **One deadline per call.** A call that runs past it is one failed result
  naming what was asked for, and the answers already given are not kept. A
  plugin bounds each probe itself so the others still answer.
- **The host refuses a probe name the plugin did not declare**, listing the
  declared ones, so a typo is not an empty answer.
- **A probe is not a run and is not recorded as one.** If an operator needs the
  answer kept, that is a bug report or a run they asked for, not a side effect
  of asking.

### Not decided here

When a probe runs beyond `meridian probe` (whether `doctor` runs each target's
default set, whether `diagnose` may suggest one) and each target's probe list.
Those are the later parts of issue 223.

## Alternatives

- **Fold the probes into `Check` as more named checks.** One call, one list,
  and `doctor` would show everything at once. Rejected: the fixed set (`tool`,
  `endpoint`, `credential`) is what every target can answer, and mixing in
  per-target probes would make a plugin's `Check` grow a set the host cannot
  reason about, while `doctor` would start to depend on which target it is
  looking at.
- **Let the host build a probe list from each plugin's declared `debug_levels`
  and settings.** Rejected: a probe is a command with a parser and an answer,
  not a flag. Deriving one in the host copies every plugin's knowledge into one
  place and drifts from all of them at once.
