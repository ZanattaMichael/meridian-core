# A lifecycle case reads each case a deployed service reports

| | |
|---|---|
| Area | Testing |
| Status | **proposed**: the owner asked for Meridian to interrogate an application's endpoints as test cases (2026-12-27); the shape below was made during the work |
| Made in | the work on the end-to-end suite's probe application |
| Where it shows | [Testing: endpoints](../reference/testing.md#endpoints), [Machine-readable output](../reference/cli-json.md#test), [labs](../operations/lab.md) |

## Context

A deployment could prove itself only from inside the apply: a Kubernetes Job or a health check
ran the application's own checker, and Meridian saw one pass or fail for the whole apply. A
failed database case was in a log, not in Meridian's results.

## The choice

- **`verify.endpoints` in a lifecycle case.** Verify reads each endpoint's case report before
  `expect` and `assert`, so assertions can read it as `endpoints.<name>`.
- **Every case is a result of its own**: a line under verify, an `endpoints` entry in the JSON,
  a JUnit `testcase` (`<case>: verify: <endpoint>/<id>`) and a `lab report` row.
- **`url` or `command`.** A `url` is fetched by Meridian; the body is read whatever the status.
  A `command`'s standard output is the report, so a private service is reached by whatever
  can reach it (`kubectl exec`, `docker exec`, `ssh`); its exit code does not decide.
- **The report format is generic**: `cases` of `id` and `status` (`pass`, `fail`, `skip`,
  `error`), or one case object. Meridian does not require a schema name; the test suite's
  `meridian-probe/v1` is one such report.
- **`require` turns a skip or a missing case into a failure; `wait` retries every 5 s**, never
  past the case's `timeout`. A report that says `fail` fails even when no listed case did.

## Alternatives

- Port-forwarding or tunnels built into Meridian. Rejected: one per platform; a command
  already reaches each.
- Reading JUnit XML. Left for later: no XML reader in the workspace, and the probe already
  answers JSON.
