# A plan or an apply can be narrowed to named endpoints and resources

| | |
|---|---|
| Area | Runs |
| Status | **proposed**: made during the work, not yet accepted or changed by the owner |
| Made in | the pull request for issue 216, part 1 (the contract: capability, protocol, CLI, the fake target); the per-tool mappings come in part 2 |
| Where it shows | [the `meridian` command](../reference/cli.md), [Troubleshooting a failed run](../operations/troubleshooting.md), [the refusal rules](../reference/refusal-rules.md), [Writing a plugin](../contributing/writing-a-plugin.md) |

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
- **A narrowed apply is part of the step, and says so.** It is not recorded as
  applied, it is kept out of rollback, and its plan is not saved with
  `plan --out`, because the tool ran against less than the document says. A
  full apply still has work; Meridian warns when the apply is narrowed.
- **Meridian does not add `dependsOn` ancestors.** The tool includes what it
  must for a named resource to exist (`terraform -target` and Ansible tags both
  do); Meridian passes the names as given and does not widen them. `--exact`
  says so out loud, because a tool may still include a dependency.

## Alternatives

- **Carry the narrowing in the compiled artifact.** Rejected: it would change
  the artifact hash, which the saved-plan guard and `--resume` compare, so the
  same document would compile to two artifacts.
- **Let a plugin ignore an unknown narrowing.** Rejected: a tool that drops the
  narrowing runs against everything, the silent capability loss the contract
  forbids. A target that does not declare the capability is refused first.
- **Add the `dependsOn` ancestors in Meridian.** Not taken in part 1: the tools
  that can narrow already include dependencies, so Meridian adding them would
  name resources the tool would add anyway. Revisit if a tool narrows without
  its dependencies.

## Status

Proposed.
