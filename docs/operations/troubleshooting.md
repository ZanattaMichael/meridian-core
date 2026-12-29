# Troubleshooting a failed run

<p align="center"><img src="../graphics/meridian-troubleshooting.svg" alt="meridian diagnose reads the run record, its events and the failures this machine kept, and prints each failed step with its machine, resource and cause, the steps not run because of it, and the command to run next" width="100%"></p>

Use these in order:

| Step | Command | Answers |
|---|---|---|
| 1 | `meridian diagnose` | which step, machine and resource failed, the [cause](../reference/failure-causes.md), and what to run next |
| 2 | `meridian logs` | what the tool printed, [kept on this machine](../reference/state.md#runsidlogs) |
| 3 | `meridian inspect RESOURCE <files> --step NAME` | the failed resource as it is now, beside what the document declares |
| 4 | `meridian apply … --tool-debug --tool-debug-step NAME --resume=RUN` | the same step again, [more verbose](../reference/cli.md#asking-a-tool-for-more-output), from where it failed |
| 5 | `meridian bug-report --show`, then `meridian bug-report` | everything the archive would hold, then the archive, to attach to an issue |

Before a run, [`meridian doctor`](../reference/cli.md#doctor) checks each target's plugin and tool, the cloud sign-in and the state directory, and changes nothing.

## `meridian diagnose`

```
$ meridian diagnose
run 2026-11-18T09-14-03Z-0cc7: apply, failed (1 of 3 steps failed; 2 not run because of it)

web  ansible  203.0.113.10  resource-failed
  nginx_conf  template: 'nginx_port' is undefined  site.yaml:42
  next: meridian logs 2026-11-18T09-14-03Z-0cc7 --step web
  next: meridian inspect nginx_conf site.yaml --step web
  next: meridian apply site.yaml --tool-debug --tool-debug-step web --resume=2026-11-18T09-14-03Z-0cc7

web  ansible  37 machines  unreachable
  203.0.113.11, 203.0.113.12, 203.0.113.13, 203.0.113.14, 203.0.113.15 and 32 more
  ssh: connect to host 203.0.113.11 port 22: Connection timed out
  next: check that the 37 machines can be reached at the address and port the step uses; then meridian logs 2026-11-18T09-14-03Z-0cc7 --step web

not run: app, dns (earlier-step-failed: web)
```

- It reads the last run that failed, or the one named: `meridian diagnose RUN`.
- Failed steps come first, then the steps not run because of them.
- Three or more machines that failed one step with the same cause are one entry.
- It reads `run.json`, `events.jsonl` and [`failures.jsonl`](../reference/state.md#resource-failures).
  It runs no tool, loads no target plugin and takes no lock, so it works while another run
  holds the state.
- On a machine that did not run the step, `failures.jsonl` is not there: resources and
  causes come from the events, without the tool's words.

| Option | Keeps |
|---|---|
| `--step NAME` | the step of that document |
| `--endpoint ENDPOINT` | the failures on that machine |
| `--cause WORD` | failures with that [cause](../reference/failure-causes.md), or steps with that reason, such as `tool-failed` |

### What `next` suggests

| Cause or reason | Next |
|---|---|
| `unreachable` | check the machine, then its log |
| `auth-failed` | check the credential the step uses, then its log |
| `compile-refused`, `no-plugin`, `not-supported` | `meridian validate` on the files |
| anything else | the step's log; `meridian inspect` on the first resource named; for `tool-failed` and `timed-out`, the same command with `--tool-debug`, and `--resume` after an apply |

`--output json` prints [one object](../reference/cli-json.md#diagnose). The
[MCP server](../tooling/mcp-server.md) offers the same as its `diagnose` tool.

## "It worked yesterday"

`meridian diagnose --against last-good` compares the failed steps with the newest earlier
apply of the same documents that succeeded: the artifact, the files that differ, the hash
of the values the tool was handed, the machine, the plugin build and the tool's own
version. A sensitive value (an import marked `sensitive`, or a sensitive output) is left
out of that hash, so changing only a secret does not show as `inputs`.

```
$ meridian diagnose --against last-good
run 2026-11-18T09-14-03Z-0cc7: apply, failed (1 of 1 steps failed)

web  ansible  203.0.113.10  resource-failed
  nginx_conf  template: 'nginx_port' is undefined  site.yaml:42
  next: meridian logs 2026-11-18T09-14-03Z-0cc7 --step web

against 2026-11-17T08-02-41Z-4f10, the last run in which these steps succeeded:
  ansible tool version 2.16.1 -> 2.17.0 (a different tool can explain this on its own)
  web  ansible
    artifact sha256:41d0... -> sha256:9b87...
      templates/nginx.conf: changed
    inputs sha256:5c11... -> sha256:0f02...
```

Read it in this order:

| What it says | What it means |
|---|---|
| a tool or plugin version changed | the same document and the same values ran under a different tool: suspect the upgrade before the document |
| `<path>: changed`, `<path>: added` or `<path>: removed` | the artifact that failed differs from the one that worked; the named files are where to look, and the word says whether that file's content changed, is new, or is gone |
| `inputs ... -> ...` | the values the step hands its tool changed: a data file, `--set`, or an output another document produces |
| `endpoint ... -> ...` | the step now runs on another machine |
| the same artifact, values and versions | nothing in the document changed: the cause is outside it — the machine, the credential, or the tool's own environment |

- A snapshot that is no longer in `history/` is compared by hash, and it says so.
- `--against RUN` compares with a run you name, as long as it is a run of the same
  documents and reached the step.
- It reads the record and the snapshots only: no tool, no plugin, no lock. The decision is
  [0070](../decisions/0070-diagnose-against-compares-with-the-last-good-run.md).

## `meridian inspect`

Reads one resource as its tool sees it now: desired, actual, and the properties that
differ. It compiles only the step that declares the resource and changes nothing; no
lock is taken. Secrets are masked and never compared. See
[`inspect`](../reference/cli.md#inspect); targets that can are in the
[capability matrix](../reference/capability-matrix.md).

## Narrow to one resource on one machine

`plan` and `apply` take `--endpoint HOST` and `--resource ID` to run a step's tool
against only part of it, and `--exact` to leave out the resources it depends on:

```
meridian plan site.yaml --resource nginx_conf
meridian apply site.yaml --endpoint 203.0.113.10 --resource nginx_conf
```

The step's target maps the names onto its tool's own narrowing (Ansible's `--limit` and
tags, Terraform's `-target`); a target that cannot narrow is refused with
`unsupported-narrow-endpoint` / `unsupported-narrow-resource`, never run whole. A
`--resource` brings the resources it `dependsOn`, so a tool that narrows to one resource
by name still finds what that resource needs. A name no document in the run has is
refused with `unknown-narrow-name` before anything runs. A narrowed apply is recorded as
partial — the step keeps what it was applied from, and a full apply still has work. See
[`--endpoint`, `--resource`](../reference/cli.md) and
[decision 0066](../decisions/0066-a-plan-or-an-apply-can-be-narrowed-to-endpoints-and-resources.md).
