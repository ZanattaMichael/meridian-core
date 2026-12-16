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
`<state>/lab/<lab>/<run>/<cell>-<case>/`. One cell failing does not stop the others. The run
exits `1` if any cell failed or could not run. `--keep` leaves every cell's environment.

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
scheduled lab run.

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

## The fleet

Tier 2 measures a fleet of real substrates on the lab runner, and the same
generator writes it:

```
tools/lab/generate.py --fleet fleet/                    # 500 endpoints, 5 000 nodes, 200 stacks
tools/lab/generate.py --fleet --kwok-nodes 50 fleet/    # one part at a time
```

| Files | Default | What each document is |
|---|---|---|
| `fleet/endpoints/endpoint-<j>.yaml` | 500 | a `ResourceSet` for `ansible`, reached over `ssh` at `10.44.<j/250>.<j%250+1>`, holding a package, its configuration file and the service that reads it |
| `fleet/nodes/kwok-nodes.yaml` | 5 000 nodes in one document | the cluster, and one `v1/Node` per node, annotated `kwok.x-k8s.io/node: fake`, which KWOK manages when started with `--manage-nodes-with-annotation-selector=kwok.x-k8s.io/node=fake` |
| `fleet/stacks/stack-<i>.yaml` | 200 | a CloudFormation document: one stack in `us-east-1`, with an `AWS::S3::Bucket` in it |

A count of `0` leaves that part out, so one substrate can be measured on its own.
`OUT/fleet` must be empty or absent; the generator refuses to write over an earlier
fleet. `--ssh-endpoints` is at most 64 000, the addresses of `10.44.0.0/16`.
`--resources`, `--endpoints` and `--stages` belong to the project form and are
refused with `--fleet`.
The same arguments and seed write the same bytes, so two runs of a cell measure
the same fleet, and each address is the endpoint's own index rather than a
random one. Each part has its own seeded generator, so a part written alone is
the part of the full fleet.

Each document names its real target, so the fleet compiles with the `ansible`,
`kubernetes` and `cloudformation` plugins, and
`crates/meridian-cli/tests/lab_fleet.rs` does exactly that on every pull
request — counts, determinism and compilation, with no runner and no emulator.
Applying the fleet is tier 2's job, which needs the lab runner
([issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238)) and
the per-cell result report
([issue 241](https://github.com/ZanattaMichael/meridian-core/issues/241)).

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
- **Scale tiers 2 and 3 applied**: the fleet generator is here ([the fleet](#the-fleet)),
  but the job that applies it waits for the lab runner, and tier 3 needs cloud
  accounts ([issue 240](https://github.com/ZanattaMichael/meridian-core/issues/240)).
- **Faults on real targets**: the catalogue proves each fault on the fake
  target today; the lab runner brings the real machines
  ([issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238)).
- **The self-hosted runner and workflow** ([issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238)).

See [decision 0054](../decisions/0054-a-lab-is-a-matrix-over-lifecycle-cases-and-sweep-reads-the-state.md).
