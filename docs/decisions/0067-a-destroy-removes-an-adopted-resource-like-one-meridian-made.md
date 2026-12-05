# A destroy removes an adopted resource like one Meridian made

| | | |
|---|---|---|
| Area | Targets |
| Status | **proposed**: the owner's call of 2026-12-04, from the review of issue 270 |
| Made in | the pull requests "ansible: `destroy` by compiling the document's inverse" (issue 270, part 1) and "the remaining configuration management targets" (issue 270, part 2) |
| Where it shows | [Destroying what was applied](../operations/destroying.md), [Resources: adopting what exists](../reference/dsl/resources.md#adopting-what-exists) |

## Context

`adopt` names a thing the tool already manages, so the tool manages it instead
of creating another (decision 0060, for the value that replaces). Issue 270's
review asked what a destroy does with such a resource: it was not made from the
document, so keeping it was one reading.

## The choice

- **No exemption.** A resource that carries `adopt` is destroyed with the rest
  of the document. `adopt` says what to take over, not what to leave behind.
- **Both kinds of adoption go.** A converging target accepted the thing and made
  nothing, and a configuration-management target's inverse removes what the
  document declares; an importing target recorded the thing in its state, and
  the tool removes what its state holds. Either way the resource leaves, and
  `plan --destroy` names it before it does.

## Alternatives

- Keep what was adopted. Rejected: `adopt` asks the tool to manage the thing, so
  sparing it would report the stage `destroyed` and forget it while the thing
  stays, unmanaged again and invisible to `drift`.
- A per-resource flag to keep it. Rejected: `destroy` is already the command
  that says what to remove, and no author has asked for a narrower one.
