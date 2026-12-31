# Target: `nomad`

<img src="../branding/logos/meridian-nomad.svg" width="72" alt="Meridian Nomad plugin logo">

Compiles an Infrastructure document into [HashiCorp Nomad](https://developer.hashicorp.com/nomad/docs)
job specifications, in Nomad's JSON form, and runs them with the `nomad` command line.

## What it does and does not support

| | |
|---|---|
| Category | container orchestration |
| Compiles to | one JSON job specification per job, `jobs/<id>.json`, and an index for the runner, `jobs.json` |
| Runs with | `nomad job validate`, `nomad job plan`, `nomad job run`, `nomad job status`, `nomad job restart` |
| Resource types | `job` |
| `dependsOn` | Meridian-run: jobs are registered one at a time in order, each waited for. See [Ordering](#ordering) |
| `notifies` | Meridian-run: the action `restart` on a job, as `nomad job restart`. Any other action is refused (`unsupported-action`). See [Notifications](#notifications) |
| `runtimeWhen` | No. Refused; use the job's `Constraints` |
| `adopt` | Accepted, and changes nothing: `nomad job run` takes over a job of the same ID and namespace. The compile warns |
| `state: absent` | No. Refused (`unsupported-state`). Stop a job with `nomad job stop` and remove it from the document |
| Secrets | No. A plan or an apply with a secret in a param stops before `nomad` runs, since Nomad stores the job for every reader of it to see (`compile` writes what stands for the secret). A task reads a secret from Nomad Variables or Vault through a template |
| Plan | Yes: `nomad job plan`, a true preview |
| Outputs | Yes: any path into `nomad job status -json` |
| Destroy | No |
| Refused types | `namespace`, `variable` and `volume`, with `unsupported-resource-type` and the reason. Every other type too |

## What a document looks like

Every resource has the type `job`. `params` are the job's fields as
[Nomad's JSON job specification](https://developer.hashicorp.com/nomad/api-docs/json-jobs)
spells them: `Datacenters`, `Type`, `TaskGroups`, and inside a group `Name`, `Count`,
`Networks` and `Tasks`. Groups and tasks are nested params, as in Nomad's own document.

```yaml
- id: web
  type: job
  params:
    Datacenters: [dc1]
    Type: service
    TaskGroups:
      - Name: web
        Count: 2
        Tasks:
          - Name: nginx
            Driver: docker
            Config:
              image: nginx:1.27
```

| Rule | Why |
|---|---|
| A job with no `ID` is given the resource's id | the job's name in Nomad |
| `TaskGroups` is required | Nomad refuses a job without groups |
| Every field name is checked, at every depth the specification declares, and must be spelled as Nomad spells it | Nomad silently drops a field it does not know and matches names regardless of case. A misspelt field is refused (`unsupported-param`) with the right spelling where there is one |
| A field of the wrong shape (a mapping where a list belongs) is refused | `invalid-param` |
| Fields the server sets (`Stop`, `Status`, `Version`, `JobModifyIndex`, `ParentID` and the rest) are refused | they are not part of a job file |
| A driver's `Config`, and `Meta`, `Env` and other free-form maps, pass through unchecked | their keys are the driver's or the author's |
| Two jobs with one `ID` in one namespace are refused | `duplicate-resource` |
| An `ID` that is empty, has a space or starts with `-` (a CLI could read it as a flag) is refused | `invalid-name` |

The field list is generated from the `api` package of Nomad 2.1.1 by
[`plugins/nomad/tools/fields.py`](../../plugins/nomad/tools/fields.py). A field a later Nomad
adds is refused until the list is regenerated.

Durations are integers of nanoseconds, as in Nomad's API (`MinHealthyTime: 10000000000`).

`template.change_mode` is a param like any other (`ChangeMode` on an item of a task's
`Templates`): Nomad restarts or signals the task when the rendered template changes. It is
not a Meridian notify.

A template body (`EmbeddedTmpl`) is a consul-template, which reads Nomad Variables, Vault and
Consul as the task. A `{{` that a value placed from data (`${{ data.x }}`, a layer, `--set`)
brings into a body is written as `{{ "{{" }}`, which renders back as `{{`, so data cannot add
an expression to a template. A template that sets its own `LeftDelim` reads that, not `{{`:
keep its delimiters out of data. Nomad's own `${NOMAD_...}` names have no escape; they read the
task's environment and node attributes and run nothing.

## References

In `params`, a reference is settled when compiling, from what the document declares:
`${web.ID}` is the job's ID, `${web.Namespace}` its namespace if it sets one. A deeper path is
refused; read it in an output.

## Outputs

An output is read after the apply from `nomad job status -json -- <ID>`: the job's
`Summary`, `Allocations`, `Evaluations` and `LatestDeployment`. A path is fields and indexes.

```yaml
outputs:
  - name: web_deployment
    value: ${web.LatestDeployment.Status}
  - name: web_node
    value: ${web.Allocations[0].NodeName}
```

A path with no value is an error. A value that is not text is written as JSON.

## Ordering

Nomad has no ordering between jobs. Meridian registers the jobs one at a time in `dependsOn`
order, each with `nomad job run` without `-detach`, which waits until the job is scheduled
and, for a job with a deployment, until the deployment succeeds or fails.

| Job type | Waited for until |
|---|---|
| `service` (the default) | its deployment is successful |
| `batch`, `sysbatch`, `system` | its evaluation is complete and the allocations are placed. They create no deployment, so an edge to one waits for placement only, not for the work to finish |

- Each `nomad job run` has `wait-timeout` (`MERIDIAN_NOMAD_WAIT_TIMEOUT`, 300 s). A job that
  runs over fails with `timed-out`; Nomad keeps it registered and goes on deploying it.
- The first job that fails stops the apply; later jobs are not run. The error lists the jobs
  already registered, a timed-out one included, and so does an error reading the outputs after the apply.
- Exit status 2 (placement failed) and 1 (a failed deployment, a refused job) are
  `resource-failed` on the job.

The same applies with no `dependsOn`: jobs go in the document's order.

## Notifications

No resource can name a template, so this target has no native notify. A `notifies` with the
action `restart` on a job is Meridian-run
([decision 0056](../decisions/0056-meridian-runs-a-notify-the-tool-cannot-after-the-stage-applies.md)):
when the notifier changed in the apply, Meridian runs

```
nomad job restart -yes -on-error=fail [-namespace=<ns>] -- <ID>
```

after the stage applies. It restarts the job's allocations in place and fails on the first that
does not come back. `nomad job plan` does not show it; the compile warns. Any other action is
refused (`unsupported-action`). See
[decision 0083](../decisions/0083-nomad-registers-jobs-in-order-and-meridian-restarts-them.md).

```yaml
- id: seed
  type: job
  params: {Type: batch, TaskGroups: [...]}
  notifies:
    - resource: web
      action: restart
```

## Running

| | |
|---|---|
| Validate | `nomad job validate -json -- jobs/<id>.json`, before every plan |
| Plan | `nomad job plan -json -json-output -- jobs/<id>.json` for each job. The diff's type is the change: `Added` create, `Edited` update, `None` in sync. The summary is what happens to each group's allocations (`web: place 2`, `web: destructive update 1`, `web: cannot be placed`) |
| Apply | each job planned again, then, if it changes, `nomad job run -json -check-index=<JobModifyIndex> -- jobs/<id>.json`. A job changed on the cluster between that plan and the run is refused by Nomad. Then each output with `nomad job status -json`, one call per job. A job that times out is in the run record, since Nomad keeps it registered |
| Restart | `nomad job restart -yes -on-error=fail`, under `wait-timeout` |
| `MERIDIAN_NOMAD` | the program to run, when it is not `nomad` on `PATH` |
| `MERIDIAN_NOMAD_ARGS` | arguments added after the subcommand of every call, split like a shell command line: `-address=https://nomad.example:4646` |
| `MERIDIAN_NOMAD_WAIT_TIMEOUT` | seconds one `nomad job run` or `nomad job restart` may take (300) |

Settings can also go in `meridian.yaml` under `spec.settings.nomad`; the environment wins. See
the [plugin settings reference](../reference/plugin-settings.md#nomad).

A job's `Region` is passed as `-region`, and its `Namespace` as `-namespace` to the calls that
name a job by ID.

### The agent and the token

Which agent, and as whom, is Nomad's own environment, read by `nomad` and never stored by
Meridian: `NOMAD_ADDR`, `NOMAD_TOKEN`, `NOMAD_REGION`, `NOMAD_NAMESPACE`, `NOMAD_CACERT`,
`NOMAD_CLIENT_CERT`, `NOMAD_CLIENT_KEY`. With ACLs on, the token needs, in the job's namespace:

| Call | ACL capability |
|---|---|
| `job validate`, `job plan`, `job run` | `submit-job` (and `read-job`) |
| `job status` (outputs) | `read-job` |
| `job restart` (a notify) | `alloc-lifecycle` and `read-job` |

## Tested

Against a stand-in `nomad` (`plugins/nomad/tests/run.rs`), and in CI against a real
`nomad agent -dev` (`plugins/nomad/tests/real.rs`, `.github/workflows/nomad.yml`): a service
job and a batch job after it, registered in order and waited for, planned again in sync, an
output read, a changed batch job planned as an update, and a `restart` run. The jobs use
`raw_exec`. Docker-driver jobs, ACLs, TLS and multi-region jobs are untested. See
[Real-tool tests](../contributing/real-tool-tests.md).

## Example

[`examples/nomad/web.yaml`](../../examples/nomad/web.yaml) compiles to
[`web.jobs_web_json`](../../plugins/nomad/testdata/web.jobs_web_json) and its siblings: a
cache, a batch job after it that restarts the web job when it changes, and the web job.
