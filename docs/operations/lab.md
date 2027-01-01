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
labels. They go on top of the resource's own tags and the
[default tags](../reference/dsl/common-infrastructure-types.md#default-tags). A resource that carries no tags on its cloud (an Azure subnet; a Google Cloud network,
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
At its end the run sweeps its own directory: every environment a cell left (a destroy that
did not finish) is destroyed then, due or not, and printed as `destroyed` or `FAILED`. Each is
a leak. The run exits `1` if any cell failed or could not run after its second attempt, or if
a cell left an environment. `--keep` leaves every cell's environment and skips that sweep, and
no cell is rerun under it. A cell whose destroy did not finish is not rerun either: its
environment is still up, and the run's sweep, or a later `lab sweep`, removes it. A rerun
uses the cell's run id again, so it recreates the names the first attempt destroyed; a
provider that holds a name after deletion (Key Vault soft delete, a Secrets Manager recovery
window, an S3 bucket name) can fail the rerun. `--junit` writes a flaky cell as its passing
second attempt, and `lab list` shows it as `flaky`.

The run keeps what it came to in `<state>/lab/<lab>/<run>/results.json`, with each cell's
phases, each case its [endpoints](../reference/testing.md#endpoints) reported, why it failed
and its second attempt. `meridian lab report` reads it back; its `Endpoint cases` table lists
every endpoint case of every cell.

`meridian lab list nightly.lab.yaml` shows each cell and how it ended in the last run:

```
nightly.lab.yaml (nightly, last run l3f9a2c1d)
  passed    site: web tier [provider=localstack, target=terraform]
  failed    site: web tier [provider=azure, target=terraform]
  not-run   site: web tier [provider=localstack, target=opentofu]
3 cells
```

## Sweeping

A cell's directory is removed after its destroy succeeds. It stays when the destroy and the
run's own sweep both fail, `--keep` was given, or the run was killed. Its `environment.json` records the documents, data,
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

### Finding what a lost state directory left

A replaced runner, a reset machine or a pruned directory takes `environment.json` with it, and
the resources it named stay up and keep costing. The tags decide instead:

```
meridian lab sweep --by-tag --provider aws
meridian lab sweep --by-tag --provider aws --provider azure --region eu-west-1
meridian lab sweep --by-tag --provider aws --all-regions
meridian lab sweep --by-tag --provider gcp --project lab-sandbox
meridian lab sweep --by-tag --provider aws --run l0c3d51ee   # only that run's resources
meridian lab sweep --by-tag --provider aws --older-than 0s --run l0c3d51ee
```

Each cloud named is asked what still carries `meridian-lab-run`. A resource whose
`meridian-lab-expires` tag has passed is deleted by its cloud id and printed on one line:
`destroyed`, `not due`, `failed` with the reason, `pending`, or `skipped` for a cloud whose
credential is unset. Both clouds only start a delete, so each is followed until the cloud says
it finished: `destroyed` means it did. One still running after 10 minutes is `pending`: it may
still be up, so it is not counted destroyed, and the sweep exits `1`. Resources are deleted
in dependency order: instances, functions and databases, then what attaches to a network
(NAT gateways, network interfaces, volumes), then other types, then subnets, gateways and
route tables, security groups, and the VPC last; on Azure VMs, then NICs and disks, then
other types, then public IPs, subnets, security groups and the virtual network; on Google
Cloud instances, then disks and forwarding rules, then other types, then addresses. `--provider` is required, so a local sweep never asks a cloud nobody named;
`--region` (repeatable) asks somewhere other than the credential's own region, and
`--all-regions` asks every region the account has enabled — EC2's `DescribeRegions` names
them, and a region the account has not opted into is left out, since a resource cannot
exist there. The two flags cannot be combined. Google Cloud is asked by project:
`--project ID` (repeatable), else the credential's own project.

| Asked | Deleted how |
|---|---|
| AWS, any resource carrying the tag | Cloud Control `DeleteResource`, with the Cloud Formation type name and the identifier its ARN carries, then `GetResourceRequestStatus` until it ends |
| Azure, any resource carrying the tag | Resource Manager "Delete By Id", with the newest non-preview `api-version` the type's provider registers (read once per provider), then its `Azure-AsyncOperation` or `Location` URL until it ends |
| Google Cloud, any resource carrying the label (Cloud Asset Inventory `searchAllResources`, `labels.meridian-lab-run:*`) | Compute Engine: `DELETE` on the path the asset name gives, then its zonal, regional or global operation until `DONE`. Cloud Storage: `DELETE` on the bucket (refused while it holds objects) |

The AWS types this knows how to delete are `AWS::EC2::Instance`, `Volume`, `VPC`, `Subnet`,
`SecurityGroup`, `InternetGateway`, `NatGateway`, `NetworkInterface` and `RouteTable`,
`AWS::S3::Bucket`, `AWS::Logs::LogGroup`, `AWS::Lambda::Function`, `AWS::IAM::Role`,
`AWS::IAM::User` (by name, without the path), `AWS::DynamoDB::Table` and
`AWS::RDS::DBInstance`. Any other type is reported `failed: no delete for <service>:<word>`
and the sweep exits `1`, because a leak reported as removed is worse than one reported. An
Elastic IP is one of these (`ec2:elastic-ip`): Cloud Control names it by its public IP and
its allocation id, and its ARN carries only the second. On Google Cloud, every Compute Engine
type and Cloud Storage buckets have a delete; any other service (GKE, Cloud SQL, Pub/Sub ...)
is `failed: no delete for <assetType>`. A Google Cloud network, subnet or firewall rule takes
no labels, so it is never found by label. An instance a managed instance group made (its
`created-by` metadata names the group; GKE nodes are such instances) is `failed: managed by
<group>` and not deleted: the group would make it again, and a group takes no labels, so the
sweep cannot find the group itself.

The readers' transport is the `meridian-cloud` crate, shared with
[`import --from-cloud`](importing.md#from-a-live-estate); the deletes are the lab's own
([decision 0117](../decisions/0117-import-from-a-live-cloud-reads-the-clouds-apis.md)).

The credential is the one the job already holds in its environment, and Meridian stores
nothing: `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN` (`AWS_REGION` or
`AWS_DEFAULT_REGION` for the region), and `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`,
`AZURE_CLIENT_SECRET`, `AZURE_SUBSCRIPTION_ID`. Google Cloud takes the first of:

| Variable | Credential |
|---|---|
| `GOOGLE_OAUTH_ACCESS_TOKEN` | an access token the job made, such as `google-github-actions/auth` with `token_format: access_token` |
| `GOOGLE_APPLICATION_CREDENTIALS`, an `external_account` file | workload identity federation: the subject token its `credential_source` names (`file` or `url`) is exchanged at Google's STS, then for the token of the service account in `service_account_impersonation_url`, when it names one |
| `GOOGLE_APPLICATION_CREDENTIALS`, a `service_account` file | a key: a JWT signed with it (RS256) is exchanged at its `token_uri` |

A token is sent only to an HTTPS `googleapis.com` URL. A token minted from a file is minted
again after 50 minutes or on a 401; `GOOGLE_OAUTH_ACCESS_TOKEN` cannot be renewed, so a sweep
longer than its lifetime (an hour by default) fails from then on. The project is `--project`,
else `GOOGLE_CLOUD_PROJECT`, else `CLOUDSDK_CORE_PROJECT`, else the key file's `project_id`.
The project needs the Cloud Asset API (`cloudasset.googleapis.com`) enabled, or the search
answers 403 `SERVICE_DISABLED`; the credential needs `cloudasset.assets.searchAllResources`
and the delete permission of each type. A cloud whose variables are unset is `skipped` with the variable named. `--older-than` reaches a tag-found resource only at `0s`:
it has no start time on it, so its expiry tag is what decides.

`--run RUN` (repeatable) limits a by-tag sweep to the resources of those lab runs: a run
tag of `RUN` or `RUN-<cell>`. `RUN` is the lab run id `lab list` shows (`l` and 8 hex
digits), not a cell's. A `--run` no resource carries is printed as `no match` and listed
in `runsUnmatched`. It is required with `--older-than 0s`, which would otherwise
delete every lab-tagged resource in the account, including runs in flight on other runners.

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
describes. `--keep` leaves the environment and what the fault injected in
place, and the skipped `destroy` phase's reason gives the directory the state
is in and the run id. `--case NAME` picks the lifecycle case when the file
holds more than one. A command injection runs on the machine the proof runs on,
which is the fake target's endpoint and no other, so it is refused for any other
target; a fault for a real machine injects with a document. `expect.probe` and
`expect.knownFailure` are parsed but not asserted
until the probes ([issue 223](https://github.com/ZanattaMichael/meridian-core/issues/223))
and the known-failure registry ([issue 225](https://github.com/ZanattaMichael/meridian-core/issues/225))
land; the proof reports each one it names as a skipped `probe`/`knownFailure`
phase.

## What is not here yet

- **A Google Cloud delete beyond Compute Engine and Cloud Storage**: a type of any other
  service found by label is reported `failed: no delete for <assetType>`.
- **Trends from many runs**: `lab report` reads one run; the `lab-results` store, the flaky
  and scale chart across runs, and the upload to a report server are
  [issue 241](https://github.com/ZanattaMichael/meridian-core/issues/241)'s next parts.
- **Scale tiers 2 and 3 applied**: the fleet generator is here ([the fleet](#the-fleet)),
  but the job that applies it waits for the lab runner, and tier 3 needs cloud
  accounts ([issue 240](https://github.com/ZanattaMichael/meridian-core/issues/240)).
- **Faults on real targets**: the catalogue proves each fault on the fake
  target today; the lab runner brings the real machines
  ([issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238)).
- **The lab workflow and the registered runner**: `tools/lab/setup-runner.sh` and
  [the lab runner page](../contributing/lab-runner.md) are in the repository; the
  workflow needs a token with `workflow` scope and the runner needs the owner's
  registration token ([issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238)).

See [decision 0054](../decisions/0054-a-lab-is-a-matrix-over-lifecycle-cases-and-sweep-reads-the-state.md).
