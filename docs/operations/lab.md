# Running a lab of environments

`meridian lab` builds and tears down many environments side by side: each
[lifecycle case](../reference/testing.md#lifecycle-cases) of some Test files, under each
combination of a matrix of values. One combination of one case is a **cell**.

<p align="center"><img src="../graphics/meridian-lab.svg" alt="meridian lab: a Lab document's matrix expands into cells; each cell provisions, verifies and destroys its environment in a state directory of its own, under its own run id and tags, concurrency at a time; sweep destroys what kept or killed runs left once it expires" width="100%"></p>

## A lab

```yaml
# nightly.lab.yaml
apiVersion: meridian/v1
kind: Lab
metadata:
  name: nightly
spec:
  environments: [tests/web-tier.test.yaml]
  matrix:
    target: [terraform, opentofu]
    provider: [localstack, azure]
  exclude:
    - {target: opentofu, provider: azure}
  concurrency: 4
  expiry: 2h
```

| Field | Required | Value |
|---|---|---|
| `metadata.name` | yes | Lowercase letters, digits and `-`; names the lab's directory |
| `spec.environments` | yes | Test files, relative to the lab file. Their `run: lifecycle` cases are the environments; other cases are ignored |
| `spec.matrix` | no | Axes, each a list of values (text, numbers or `true`/`false`). An axis is named with letters, digits and `_`, not `run`, `cell` or `expires`. No matrix: one cell per case |
| `spec.exclude` | no | Combinations left out; each names some axes and a value of each |
| `spec.concurrency` | no | How many cells run at once. Default `1` |
| `spec.expiry` | no | How long a cell's environment lives before `lab sweep` destroys it: `30m`, `2h`. Default `2h` |

The example has three cells: terraform on localstack, terraform on azure, opentofu on
localstack.

## What a cell's documents read

| Name | Value |
|---|---|
| `meridian.lab.<axis>` | The cell's value for that axis, as text |
| `meridian.lab.run` | The lab run's id, `l` and 8 hex digits |
| `meridian.lab.cell` | The cell's number, from 1 |
| `meridian.lab.expires` | When `lab sweep` may destroy the cell's environment, in seconds since the Unix epoch |
| `meridian.run.id` | `<lab run>-<cell>`, as in `l3f9a2c1d-2`. Name and tag what the cell makes with it |

A document picks its cells with `when`:

```yaml
kind: Infrastructure
metadata: {name: network-tf}
spec:
  target: terraform
  when: meridian.lab.target == 'terraform'
  resources:
    - id: bucket
      type: objectStore
      params:
        name: "web-${{ meridian.run.id }}"
```

A target that cannot [destroy](destroying.md) is refused only when a cell runs its documents.

## Tags

Every resource a cell makes whose type takes `tags` (every
[common infrastructure type](../reference/dsl/common-infrastructure-types.md)) carries:

| Tag | Value |
|---|---|
| `meridian-lab-run` | `meridian.lab.run` |
| `meridian-lab-cell` | `meridian.lab.cell` |
| `meridian-lab-expires` | `meridian.lab.expires` |

The target writes them as it writes the document's own tags: AWS tags, Azure tags, Google Cloud
labels. A resource that carries no tags on its cloud (an Azure subnet; a Google Cloud network,
subnet or firewall) is left without them. A tool's own type, such as `aws_instance`, is tagged
by its document:

```yaml
params:
  tags:
    meridian-lab-run: "${{ meridian.lab.run }}"
    meridian-lab-cell: "${{ meridian.lab.cell }}"
```

## Running

```
meridian lab run nightly.lab.yaml                           # every cell
meridian lab run nightly.lab.yaml --filter target=terraform # only these
meridian lab run nightly.lab.yaml --junit lab.xml           # a testsuite per cell, a testcase per phase
meridian lab run nightly.lab.yaml --output json             # one object
```

Each cell provisions, verifies and destroys, as `meridian test` does, under
`<state>/lab/<lab>/<run>/<cell>-<case>/`. One cell failing does not stop the others. A cell
that failed or could not run is run once more, so a flake is told apart from a failure: one
that passes the second time is **flaky** — counted on its own, and not a failure of the run.
The run exits `1` if any cell failed or could not run, after its second attempt. `--keep`
leaves every cell's environment, and no cell is rerun under it. A cell whose destroy did not
finish is not rerun either: its environment is still up, and `lab sweep` removes it. A rerun
uses the cell's run id again, so it recreates the names the first attempt destroyed; a
provider that holds a name after deletion (Key Vault soft delete, a Secrets Manager recovery
window, an S3 bucket name) can fail the rerun. `--junit` writes a flaky cell as its passing
second attempt, and `lab list` shows it as `flaky`.

The run keeps what it came to in `<state>/lab/<lab>/<run>/results.json`, with each cell's
phases, why it failed and its second attempt. `meridian lab report` reads it back.

`meridian lab list nightly.lab.yaml` shows each cell and how it ended in the last run:

```
nightly.lab.yaml (nightly, last run l3f9a2c1d)
  passed    site: web tier [provider=localstack, target=terraform]
  failed    site: web tier [provider=azure, target=terraform]
  not-run   site: web tier [provider=localstack, target=opentofu]
3 cells
```

## Sweeping

A cell's directory is removed after its destroy succeeds. It stays when the destroy fails,
`--keep` was given, or the run was killed. Its `environment.json` records the documents, data,
selector, run id and expiry.

```
meridian lab sweep                    # destroy every environment whose expiry has passed
meridian lab sweep --older-than 30m   # and every one made at least 30m ago
meridian lab sweep --older-than 0s    # every one
```

Sweep covers `lab/` and the `tests/` environments `meridian test --keep` left, removes each
directory it destroys, and exits `1` if one could not be destroyed. Run it before and after a
scheduled lab run. What it found of a lab run is kept beside that run's results, in
`<state>/lab/<lab>/<run>/swept.json`, so the run's report can say what leaked.

## Reading a run back

```console
$ meridian lab report --lab nightly
# Lab report: nightly, run l0c3d51ee

4 cells, 2 passed, 1 failed, 1 flaky, 1 leaked; not a pass.

| environment | provider=aws, target=terraform | provider=aws, target=opentofu | provider=gcp, target=terraform | provider=gcp, target=opentofu |
| --- | --- | --- | --- | --- |
| site: web tier | pass | fail | flaky | pass |

## By phase

| cell | provision | verify | destroy |
| --- | --- | --- | --- |
| site: web tier [provider=aws, target=opentofu] | pass | fail | pass |
```

`meridian lab report [RUN]` takes the run directory (`<state>/lab/<lab>/<run>`) or the
`results.json` in it; `--lab NAME` picks the lab's last run, or the one `--run ID` names. It
needs no document and no plugin: the run directory is the whole input. Markdown is the default,
for a job summary; `--output json` prints the same object `results.json` holds, and
`schemas/output/lab-report.schema.json` is its shape.

| The report shows | What it says |
|---|---|
| The matrix | An environment per row, a combination of the axes per column, and how each cell ended: `pass`, `fail`, `error`, `skip` or `flaky` |
| By phase | What each cell's `provision`, `verify` and `destroy` came to, so a cell that provisioned and failed to verify says which |
| Why | Every cell that did not pass, its failures, and its second attempt |
| Swept | Every environment `lab sweep` found of the run: `swept` (removed) and `fail` (still up) are leaks, `not due` was left on purpose |

It exits `1` when a cell failed or could not run after its second attempt, or when the run
leaked an environment. A flaky cell is not a failure: the matrix and the counts both say
`flaky`, so a job that keeps passing on the second attempt is visible rather than green.

## Scale

`tools/lab/generate.py` writes a project of a given size for the fake target, the same for the
same seed:

```
tools/lab/generate.py --resources 10000 --endpoints 1000 --stages 200 --seed 1 scale/
```

`stages/` holds the Infrastructure documents and `hosts/` one ResourceSet per endpoint, each
reached through an output of a stage.

The tier 1 test compiles, plans, applies and destroys that project and holds each command's wall
time, and the peak memory of `meridian` and of a plugin, to
[`tests/scale/budgets.toml`](../../tests/scale/budgets.toml). It fails when a measurement is more
than 20% over its budget. The `scale` workflow runs it on every pull request that touches
`crates/` and is not a draft, and writes the table to the job summary. To run it yourself:

```
cargo test --release -p meridian-cli --test scale -- --ignored --nocapture
```

| Measure | Budget |
|---|---|
| compile | 2 s |
| plan | 10 s |
| apply | 25 s |
| destroy | 18 s |
| `meridian` peak memory | 90 MB |
| a plugin's peak memory | 10 MB |

See [decision 0058](../decisions/0058-a-run-appends-its-events-and-is-held-to-scale-budgets.md).

## Faults

A [`Fault`](../reference/fault-catalogue.md) document says how to break a provisioned
environment and what Meridian must then report: the cause word, the resource,
and the `diagnose` answer that must find it. The catalogue lives in
[`lab/faults/`](../../lab/faults):

```
$ meridian lab fault lab/faults/bad-input-reaches-the-tool.yaml --environment env.test.yaml
lab/faults/bad-input-reaches-the-tool.yaml (bad-input-reaches-the-tool)
  ok     (lifecycle, 0 documents)
        provision: ok
        inject: ok
        check: ok
        diagnose: ok
        destroy: ok
```

The proof provisions the lifecycle case, injects the fault, checks that the
run fails the way the fault expects, and destroys the environment whatever
came before — as [decision 0063](../decisions/0063-a-fault-is-a-document-the-lab-proves.md)
describes. `--case NAME` picks the lifecycle case when the file holds more
than one. A command injection runs on the machine the proof runs on, which is
the fake target's endpoint and no other, so it is refused for any other target;
a fault for a real machine injects with a document. `expect.probe` and
`expect.knownFailure` are parsed but not asserted
until the probes ([issue 223](https://github.com/ZanattaMichael/meridian-core/issues/223))
and the known-failure registry ([issue 225](https://github.com/ZanattaMichael/meridian-core/issues/225))
land; the proof reports each one it names as a skipped `probe`/`knownFailure`
phase.

## What is not here yet

- **A sweep that finds resources by their tags** when the state directory is gone.
- **Trends from many runs**: `lab report` reads one run; the `lab-results` store, the flaky
  and scale chart across runs, and the upload to a report server are
  [issue 241](https://github.com/ZanattaMichael/meridian-core/issues/241)'s next parts.
- **Scale tiers 2 and 3**: a simulated fleet on the lab runner, and real clouds
  ([issue 240](https://github.com/ZanattaMichael/meridian-core/issues/240)).
- **Faults on real targets**: the catalogue proves each fault on the fake
  target today; the lab runner brings the real machines
  ([issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238)).
- **The self-hosted runner and workflow** ([issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238)).

See [decision 0054](../decisions/0054-a-lab-is-a-matrix-over-lifecycle-cases-and-sweep-reads-the-state.md).
