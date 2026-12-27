# A sweep by tag deletes by cloud id and never runs a plugin

| | |
|---|---|
| Area | Testing |
| Status | **proposed**: made during the work, not yet accepted or changed by the owner |
| Made in | issue 236, `meridian lab` (part 3) |
| Where it shows | [Sweeping](../operations/lab.md#sweeping), [`meridian lab`](../reference/cli.md#lab), [Machine-readable output](../reference/cli-json.md#lab-run-lab-list-lab-sweep-lab-report) |

## Context

`lab sweep` destroys what a lab run left by reading `environment.json` under the
state directory. A replaced runner, a reset machine or a pruned directory takes that
file with it, and the resources it named stay up and keep costing. Every resource a
cell makes carries the lab's run, cell and expiry tags
([0054](0054-a-lab-is-a-matrix-over-lifecycle-cases-and-sweep-reads-the-state.md)),
so the clouds can be asked instead. The owner chose B A A on issue 236: a
Meridian-side REST client, scoped to the named provider, region and subscription.

## The choice

- **The tags are the second half of the expiry path.** `lab sweep` reads
  `environment.json`. When that directory is gone — a rescheduled runner, a reset
  machine, a killed run whose directory was pruned — `lab sweep --by-tag` asks each
  named cloud what still carries `meridian-lab-run`, which every resource a cell
  makes already has ([0054](0054-a-lab-is-a-matrix-over-lifecycle-cases-and-sweep-reads-the-state.md)).
- **A resource found by tag is deleted by its cloud id, and no plugin runs.** A
  plugin's `Destroy` drives its tool from the tool's own state, and that state lived
  in the directory that is gone. AWS is asked through Cloud Control `DeleteResource`
  with the Cloud Formation type name and the identifier the ARN carries; Azure
  through Resource Manager's "Delete By Id", with the newest non-preview
  `api-version` the type's provider registers. A type this sweep has no delete for
  (an Elastic IP among them: its identifier is not in its ARN) is reported `failed:
  no delete for <type>`, and the sweep exits `1` rather than pretending the leak is
  gone.
- **`destroyed` means the cloud said the delete finished.** Both clouds only accept
  a delete, so each is followed (`GetResourceRequestStatus`; `Azure-AsyncOperation`
  or `Location`) for up to 10 minutes. One still running then is `pending`, which is
  not destroyed and exits `1`. Deletes run in dependency order: compute, then what
  attaches to a network, then the network.
- **The scope is what was named.** `--provider` says which clouds to ask and is
  required with `--by-tag`; `--region` narrows AWS, and the credential's own region
  is the default. `--all-regions` widens AWS to every region the account has
  enabled, which EC2's `DescribeRegions` names; a region the account has not opted
  into is left out, because a resource cannot exist there. No command asks a cloud
  nobody named.
- **The credential is the one the job already holds in its environment**
  ([0029](0029-a-cloud-credential-reaches-a-tool-in-its-environment.md)):
  `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_REGION`;
  `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_CLIENT_SECRET`,
  `AZURE_SUBSCRIPTION_ID`. Meridian stores none of it. A cloud whose variables are
  unset is `skipped` with the variable named, never failed. [0047](0047-credentials-come-from-providers-and-passwords-only-on-request.md)'s
  provider mechanism is not built yet, so the environment is the only channel; when it
  lands the four readers that take these variables are the one place that changes.
- **Expiry decides; `0s` by tag needs `--run`.** A resource found by
  tag carries no start time, so a longer `--older-than` does not reach it; its
  `meridian-lab-expires` tag does. By tag, `0s` would reach every lab resource in
  the scope, other runners' runs in flight included, so it requires `--run RUN`
  (owner, 2026-12-16), which limits the sweep to the resources tagged `RUN` or
  `RUN-<cell>`.
- **Google Cloud is asked by project, and deleted service by service.** Cloud
  Asset Inventory's `searchAllResources` finds what carries the run label, in
  `--project` or the credential's own project. Google Cloud has no delete by id, so
  the sweep deletes through the service the asset name gives: Compute Engine (every
  collection, by the asset name's own path, then its zonal, regional or global
  operation until `DONE`) and Cloud Storage buckets. Any other service is `failed:
  no delete for <assetType>`. An instance whose `created-by` metadata names a
  managed instance group is `failed: managed by <group>`, never deleted: the group
  would make it again and takes no labels itself.
- **Google Cloud's credential is a token, a federation file or a key.**
  `GOOGLE_OAUTH_ACCESS_TOKEN`; else `GOOGLE_APPLICATION_CREDENTIALS` naming an
  `external_account` file (workload identity federation: STS exchange, then
  service-account impersonation) or a `service_account` key, whose JWT is signed
  with `aws-lc-rs`, already in the build through `rustls`, so no crate is added. A
  token goes only to an HTTPS `googleapis.com` URL, whatever the file names.
- It amends 0054's "A sweep by tags comes later, for when the state directory is
  gone."

## Alternatives

- **A plugin call, `Runner::find_by_tag`**, so each cloud's query sits with the
  plugin that knows that cloud. Rejected: a sweep runs after a killed run on a
  machine where compiling and loading a plugin may itself be what failed, every
  future plugin repository would keep its own copy of three cloud queries, and the
  call would be the first one not tied to a stage.
- **One `api-version` for every Azure type.** Rejected: "Delete By Id" passes the
  call to the resource's provider, which accepts only that type's versions. A
  fixed per-type table is rejected too, since it goes stale as providers move; the
  version is read from the provider's registration instead.
- **Find and report, delete nothing.** Rejected: the point of the expiry path is
  that a lost runner leaves no bill, and a report leaves the leak for a person to
  delete by hand.
