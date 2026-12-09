# A plan or an apply can be narrowed to named endpoints and resources

| | |
|---|---|
| Area | Runs |
| Status | **proposed**: made during the work, not yet accepted or changed by the owner |
| Made in | the pull request for issue 216, part 1 (the contract: capability, protocol, CLI, the fake target); the per-tool mappings come in part 2 |
| Where it shows | [the `meridian` command](../reference/cli.md), [Troubleshooting a failed run](../operations/troubleshooting.md), [the refusal rules](../reference/refusal-rules.md), [Writing a plugin](../contributing/writing-a-plugin.md) |

## Context

A large run is often repeated for one host or one resource, usually because one machine
failed. Repeating the whole stage applies everything and changes things nobody asked
about. Issue 216 asks to narrow a plan or an apply to the endpoints and resources
named, and to refuse a name the run does not have.

## The choice

- **A run may be narrowed to the endpoints and the resources it names.**
  `plan` and `apply` take `--endpoint HOST` and `--resource ID`, each
  repeatable, and `--exact`. The parts of the run named are the only ones the
  stage's tool acts on; everything unnamed is left as it is.
- **The target declares that its runner can narrow, and how.** A new pair of
  `Capabilities` fields, `narrow_endpoint` and `narrow_resource` (protocol 2,
  ignored by a side that predates them), say that the runner maps the named
  endpoints and resources onto the tool's own narrowing, such as Ansible's
  `--limit` and tags or Terraform's `-target`. A plugin built before the fields
  reports false.
- **A narrowed run of a target that cannot narrow is refused, not run.**
  Refusing with `unsupported-narrow-endpoint` / `unsupported-narrow-resource`
  is the point: running the tool whole when one endpoint or resource was named
  is exactly the silent widening the capability contract exists to prevent.
- **The named part travels in the run context, not in the artifact.** A new
  `RunContext.narrow` (`Narrowing`: endpoints, resources, `exact`) is set only
  for a target that declared the matching capability, and only for `plan` and
  `apply`; it is never compiled into a file, so the artifact hash — and the
  saved-plan guard that rests on it — is unchanged by narrowing.
- **A narrowed apply is recorded as partial, and says so.** The run-state keeps
  `applied` and `last_good` from the last full apply, records the artifact the
  narrowed run was applied with, marks the step `partial`, and takes none of
  the narrowed run's outputs for the step's: later stages and a resume keep
  reading what the step produced. A drift check of a step marked `partial`
  reports the part the narrowed run left out as waiting to be applied rather
  than as drift; a saved plan taken before the narrowed apply is still refused,
  since the step has been applied since. The step is kept out of rollback, its
  plan is not saved with `plan --out`, and its step status says `partial`. A
  full apply clears the mark. Meridian warns when the apply is narrowed.
- **A name no document in the run has is refused before any stage runs.**
  `--resource web_srvice` or an `--endpoint` no document configures would
  otherwise reach the tool as given; a tool that does not know the name acts on
  nothing and reports success. The rule is `unknown-narrow-name`, and the
  refusal names what the documents do have. A host that only an Infrastructure
  document's output will produce is not known until that document is applied,
  so a run with one is not refused on an endpoint's account. A run whose
  documents declare no host at all has no endpoint to name, so every
  `--endpoint` is refused.
- **A document that has none of the named resources is left out of the run.**
  `--resource` names ids one document has and another does not: asked to act
  on none of them, a tool has nothing to narrow to, and a target that cannot
  narrow at all would refuse the run over a name its document never had. The
  document is not part of the run, and the run's warnings name it. Exceptions:
  - A document that a kept stage takes its target host from, or imports a
    value from, runs whole, even with `--exact`: the host it makes and the
    value it produces are what that stage needs.
  - A cross-document `dependsOn` ([0068](0068-a-dependency-or-notify-can-name-another-document.md))
    of a kept resource keeps the other document, narrowed to the resource
    named and its own ancestors, unless `--exact`. A cross-document `notifies`
    keeps the notified document, narrowed to the notified resource, so the
    notify runs instead of being left pending.

  An `--endpoint` leaves nothing out — whether a document has the host is the
  tool's to decide when it narrows.
- **`--resource` brings the resources it depends on.** Meridian takes the
  transitive `dependsOn` closure within the document and sends it, in the
  document's own order. Several tools that can narrow do not pull a dependency
  in themselves (Chef `-o`, Salt `state.sls_id`, a single DSC instance,
  cloud-init `single`, Puppet `--tags` on generated classes), and running a
  resource against a missing dependency is not a narrowing of the step but a
  broken one. `--exact` sends the named resources alone and warns; a tool may
  still include what it must.

## Alternatives

- **Carry the narrowing in the compiled artifact.** Rejected: it would change
  the artifact hash, which the saved-plan guard and `--resume` compare, so the
  same document would compile to two artifacts.
- **Let a plugin ignore an unknown narrowing.** Rejected: a tool that drops the
  narrowing runs against everything, the silent capability loss the contract
  forbids. A target that does not declare the capability is refused first.
- **Leave the `dependsOn` ancestors to the tool.** Rejected: it holds for
  `terraform -target`, which includes a target's dependencies, and not for the
  engines that narrow to one resource by name, where the resource is applied
  against whatever is there. Meridian knows the closure from the document it
  compiled, so it adds it rather than leaving the gap to each tool.
- **Accept a narrowed apply of a saved plan.** Rejected: a saved plan was taken
  for the whole step, and a narrowed apply of it would carry out less than was
  reviewed. `--endpoint` and `--resource` conflict with `apply --plan`.
