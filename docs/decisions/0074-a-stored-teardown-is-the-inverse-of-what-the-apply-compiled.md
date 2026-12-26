# A stored teardown is the inverse of what the apply compiled

| | |
|---|---|
| Area | Targets |
| Status | **accepted**: the owner chose option A on issue 353 on 2026-12-14 |
| Made in | issue 353 |
| Amends | [0062](0062-a-configuration-management-document-stores-its-teardown-beside-it-and-destroy-runs-it.md): the teardown's input, its staleness key, and when it is computed |
| Where it shows | [Destroying what was applied](../operations/destroying.md) |

## Context

0062 made the stored teardown "a function of the source": `apply` computed it from
the parsed document, before compile-time `when` conditions were decided. A
resource whose `when` was false was never made, yet it was in the teardown, and
`destroy` removed it.

## The choice

- **The teardown is the inverse of the resources the run compiled.** `apply`
  decides each `when` (and `spec.when`) against the run's `--data` and `--set`,
  and inverts only the resources that hold. A document whose `spec.when` is false
  stores no teardown. Every other value is still carried from the source as
  written; a condition is decided, never carried.
- **The staleness key is the source hash and the data hash.** The hash line gains
  `data=`: the hash of the run's data without Meridian's own `meridian` key, whose
  run id changes on every run. A secret never reaches it: a value holds only which
  secret it is.
- **`apply` compares both; `destroy` and `plan --destroy` compare the source only.**
  An `apply` given other data rewrites an unedited teardown and keeps an edited
  one, with a warning. A `destroy` runs the one the last apply stored, whatever
  data it is given. A file with no `data=` (written before this record) is
  rewritten by the next apply when unedited, and current when edited.
- **It is computed once the run's data is read**, before any stage runs. A
  condition that cannot be decided then (one that reads a secret, fetched only
  when the stage runs) leaves the document's whole inverse, as under 0062, with a
  warning.
- **A destroy that rewrites an unedited teardown whose source changed** decides
  the conditions with the destroy's data: the apply's is not recorded.

## Alternatives

- **Carry `when` into the teardown and decide it at destroy.** Rejected: destroy-time
  data may differ from the apply's, and a `when` reading a source `param` cannot be
  resolved from a file that holds only the inverse.
- **Store no teardown for a document with a `when`.** Rejected: loses 0062's
  adjustable file for those documents.
