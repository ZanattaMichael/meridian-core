# Destroying what was applied

`meridian destroy` removes what each document's tool made, last stage first:

```
meridian plan --destroy site.yaml     # preview; changes nothing
meridian destroy site.yaml            # asks, then removes
meridian destroy --yes site.yaml      # no question, for a pipeline
```

Each stage's tool runs its own destroy, so what goes is what the tool's state says it made.
A destroyed stage is removed from the [run-state](../reference/state.md): `drift` then reports
it as never applied, and a later `apply` creates it again.

`apply` also destroys an instance whose endpoint's data no longer
[assigns](../reference/dsl/inventory.md#assign) it, after the rest of the apply succeeds;
`--keep-unassigned` leaves it.

## Order

Stages run in the reverse of the apply order: ResourceSets before the Infrastructure they run
on, and within each kind, last written first. A ResourceSet whose host comes from an
Infrastructure output still finds that output, because the Infrastructure is not removed yet.

## Which targets destroy

| Target | Destroy |
|---|---|
| `terraform`, `opentofu`, `vsphere` | `plan -destroy -out=…`, then `apply` of that plan |
| `pulumi` | `stack export` for the preview, then `pulumi destroy`; the stack is kept |
| `cloudformation` | `list-stack-resources` for the preview, then `delete-stack` |
| `kubernetes` | `kubectl delete --wait` of the manifests' objects |
| `helm` | `helm uninstall --wait`; the namespace is kept |
| `docker` | `docker compose down --volumes --remove-orphans`; images are kept |
| `podman` | stops and removes the units it installed; volumes, images and secrets are kept |
| `bicep`, `arm` | each resource in the deployment record's `outputResources` deleted, each after what depends on it (a vm before its interface, the interface before its network), then the record; a child goes with its parent |
| `ansible` | the document's inverse, compiled into a play at destroy time and applied; `--check --diff` for the preview |
| `chef` | the document's inverse, compiled into a cookbook of its own at destroy time and converged; `chef-client --why-run` for the preview |
| `puppet`, `openvox` | the document's inverse, compiled into a manifest at destroy time and applied; `--noop` for the preview |
| `salt` | the document's inverse, compiled into a state file at destroy time and applied; `test=True` for the preview |
| `dsc` | the document's inverse, compiled at destroy time and run through DscPipelineRunner; `Test` mode for the preview |
| `hyperv` | each object the document makes, last first: a machine turned off and removed, then disks and switches. A `vhd` the document only uses is kept |
| `cloud-init`, `packer`, `nomad` | none: the stage is `kept` |

Each configuration management target destroys by running the document's **teardown document**
([decision 0062](../decisions/0062-a-configuration-management-document-stores-its-teardown-beside-it-and-destroy-runs-it.md)).
`apply` writes the document's inverse beside the source: `site.yaml` gets `site.teardown.yaml`,
in the same DSL, with each resource in the tool's `absent` state and a `service` stopped and
disabled, in the reverse of the document's order. Commit it with the source. `plan` writes
nothing. `destroy` runs the stored document, so a hand-adjustment persists.

The stored teardown is the inverse of what was applied, conditions included
([decision 0074](../decisions/0074-a-stored-teardown-is-the-inverse-of-what-the-apply-compiled.md)):
each `when` is decided against the apply's `--data` and `--set`, and a resource whose `when` was
false is not in it, so `destroy` never removes what the apply did not make. A document whose
`spec.when` was false stores none. A `when` that reads a secret cannot be decided before the secret
is fetched, so that document's teardown names every resource it declares, with a warning.
`runtimeWhen` is carried, so the tool removes a resource only
where its condition holds.

An entry names what the tool matches what it made by — a `cron` by `name` and `user`, a
`packageRepository` by `name` and `format` — and carries, beside that, every param the stored
document needs to compile and every param the tool builds its match from: a `cron`'s `command`, a
repository's `url`, and an apt repository's `distribution` and `components`. The last two are part
of the match, not only of the document: Salt names an apt repository by its source line
(`deb <url> <distribution> <components>`), so an inverse that left a non-default `components` out
would name a line the node does not have and remove nothing. A value built from `${...}` is not
carried, because the reference is out of scope in the stored document: the resource is left in
place and named. A document whose every resource is left in place — only an `exec`, or only native
types — stores no teardown at all, because an empty `resources:` list is not a document; `destroy`
then runs the target's own inverse and names what it cannot remove.

A `mount` that carried `force` is stored without it: `force` is accepted only with `absent`, so
the apply already removed the mount point, and the inverse keeps to the unmount and the
`/etc/fstab` line ([decision 0111](../decisions/0111-a-force-lets-an-absent-mount-remove-its-point-when-it-is-empty.md)).
A stored teardown never removes a mount point; a user who wants it gone at destroy adds
`force: true` to the stored file by hand, which 0062 allows.

The file's first line records three hashes: the source file it was computed from (`source=`), the
apply's data without Meridian's own `meridian` key (`data=`), and what Meridian wrote below the
line (`body=`). No secret is in the data hash. Line endings are ignored, so a CRLF checkout
matches. They tell Meridian whether the source or the data changed and whether the file was
edited; a Meridian upgrade that changes the inverse's text alone counts as neither. `destroy` and
`plan --destroy` compare the source only: a destroy runs what the last apply stored, whatever data
it is given.

| Since the file was written | File unedited | File edited (or written by hand, with no hash line) |
|---|---|---|
| source and data unchanged | runs | runs |
| data changed, source unchanged (`apply` only) | rewritten by `apply` | never overwritten; `apply` warns; `destroy` runs it |
| source changed | rewritten from the source by `apply` and `destroy` (with that command's data), then runs | never overwritten; `destroy` refuses and names the resources that differ, unless `--yes`; `apply` and `plan --destroy` warn |

A refused destroy writes nothing, not even the teardowns it would have rewritten. To recover,
update the teardown, delete it, or run `meridian destroy --yes` to run it as it is. With no stored teardown, `destroy` runs the target's own inverse, derived from its
compiled artifact ([decision 0061](../decisions/0061-a-configuration-management-target-destroys-by-applying-the-inverse.md)).

A teardown document is never run as an ordinary one: `load` skips any document carrying the
`meridian.io/teardown` label, so a glob such as `meridian apply *.yaml` cannot pick one up, and
`destroy` reaches the stored teardown through its source document.

The resource types the six configuration management targets share become the tool's own absent
state. A resource with no absent state — an `exec`, or a native type with none — is left in place
and named in the output with the rule `unsupported-destroy`; add it to the teardown document by
hand to remove it. Each target page has its own inverse table, under **Destroy**. Cloud-init and Packer stay kept:
their host or image goes with what made it, so destroying the image is destroying the
configuration.

A configuration-management target keeps no state, so its inverse removes what the document
**declares**, not only what Meridian made. A package, user or file the document set `present` is
removed even when it existed on the host before Meridian ran. Review the document before
destroying a host that runs other things.

An adopted resource goes too, on every target: [`adopt`](../reference/dsl/resources.md#adopting-what-exists)
names what to take over, not what to leave behind, so the thing it names is removed as if Meridian
had made it ([decision 0067](../decisions/0067-a-destroy-removes-an-adopted-resource-like-one-meridian-made.md)).

## What a stage can end as

| Status | Meaning |
|---|---|
| `destroyed` | the tool removed everything; the stage is forgotten |
| `kept` (`cannot-destroy`) | the target has no destroy |
| `kept` (`never-applied`) | the run-state has no apply of the stage |
| `failed` | the tool failed; the changes it reported before failing are listed, the stage stays recorded as applied, and the run stops |
| `not-run` | an earlier stage failed |

Run `destroy` again after a failure: stages already destroyed are `kept` (`never-applied`).

## Safety

- It asks `Type yes to destroy:` on a terminal. Without one, or with `--output json`, it is
  refused unless `--yes` is given.
- It takes the [state lock](../concepts/run-safety.md#one-run-at-a-time) and is recorded with
  mode `destroy`. Each removal is a `resource.changed` event with action `delete`; a kept
  stage is `step.skipped` with reason `cannot-destroy` or `never-applied`.
- Ctrl-C and `--stage-timeout` stop it as they stop an apply.
- `--policy`, `--resume` and `--plan` are refused: a policy is not asked about a destroy yet.

## For plugin authors

A runner declares `destroys() -> true` and implements `plan_destroy` and `destroy`
([writing a plugin](../contributing/writing-a-plugin.md)). Protocol: `Runner.Destroy`,
`PlanRequest.destroy`, `DescribeResponse.destroys`. A plugin built before them is `kept`.
