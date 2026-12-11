# `diagnose --against` compares a failed run with the last good one

| | |
|---|---|
| Area | Runs |
| Status | **proposed**: the behaviour was settled by the owner on issue 217 (2026-12-08), before the build |
| Made in | the work for issue 217 |
| Where it shows | [the `diagnose` command](../reference/cli.md#diagnose), [the `diagnose` object](../reference/cli-json.md#diagnose), [state](../reference/state.md) |

## Context

A failed apply leaves a run record and one question: what changed since the run
that worked? Answering it by hand means finding the last successful run of the
same documents and putting two records and two artifacts side by side — reading
that `diagnose` already does. Issue 217 asks for that comparison to be one flag
on it.

## The choice

- **The comparison is a flag on `diagnose`, not a second command.**
  `meridian diagnose --against last-good` reads the failed run and the most
  recent successful run of the same target and reports what differs. Without
  the flag `diagnose` behaves exactly as it did. A separate verb would add a
  command to learn for a question `diagnose` already answers, and the two
  readers would drift apart.
- **`--against` takes `last-good` or a run id.** `last-good` resolves to the
  most recent successful run, earlier than the failed one, of the same target
  and the same documents; the run
  record carries both, so a name that resolves to a run of another target is
  refused rather than compared.
- **Runs are matched by document name, not by path.** The record keeps the
  sorted `metadata.name` of every document the run loaded, and two runs are
  of the same documents when those lists are equal. The path typed differs
  between `site.yaml`, `./site.yaml` and another checkout's absolute path,
  while the name does not. A record written before the names were kept
  matches nothing. Only an apply is a baseline: a plan's artifact
  is not kept in `history/`, so comparing with one could only ever be by hash.
- **The result is one object with one added member.** The comparison is a
  `comparison` member of the existing `diagnose` object, not a second shape
  under the same command ([one object](0030-json-output-is-one-object-and-plan-exits-2-only-when-asked.md)).
  A pipeline that reads `diagnose` today keeps reading it, and the member is
  absent when the flag is not given.
- **Nothing is run.** The comparison is made from the record
  ([0051](0051-diagnose-reads-the-record-and-runs-nothing.md)). No tool is
  invoked, no endpoint is touched, and the failed run's credential is not
  needed.
- **The plugin reports the version of the tool it drives through `Describe`.**
  `Emitter::tool_version` is what the plugin can read from its installed
  binary, so the host knows it when the plugin is loaded — including for a run
  whose tool fails before saying anything, which is the run worth comparing. A
  plugin that reads no version reports none, and an unknown version is never
  reported as a change.
- **A tool's version is recorded once per run, not on every step.** The record
  gains a map keyed by the plugin's short name holding the binary path, the
  version string and the artifact hash. A run pins one binary per plugin, so a
  step answers "which binary ran" through the map, and a twenty-step stage does
  not repeat the same string twenty times.
- **A version change is reported before the diff.** When the two runs were made
  by different versions of the tool, the report says so first and marks the
  diff as possibly explained by it, instead of listing every line the new
  version now words differently.
- **A snapshot that is gone compares by hash only.** When an artifact is no
  longer in `history/`, the report says the snapshot is gone and compares
  hashes, rather than reporting that nothing differs. The artifact a failed
  apply was handed is kept for this reason: without it, a failure could only
  ever be compared by hash.

### What it does not decide

Whether a difference matters. The comparison names what changed and, when it
can, the single cause behind it; it does not say the change is harmless or that
an apply should be rerun. Depth of history stays as it is: the flag reads what
is recorded and never asks for more to be kept.

## Alternatives

- **A separate `diff` command.** Rejected: it adds a verb to learn for a
  question `diagnose` already answers, and the two readers would drift apart.
- **Match the two runs by the paths the command was typed with.** Rejected:
  `site.yaml`, `./site.yaml` and another checkout's absolute path are one
  document, so the record keeps the sorted `metadata.name` and compares those.
- **Compare with a plan as well as an apply.** Rejected: a plan's artifact is
  not kept in `history/`, so a comparison with one could only ever be by hash.
