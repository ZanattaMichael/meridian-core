# An `adopt: replace` removes what exists and makes it again from the document

| | |
|---|---|
| Area | Targets |
| Status | **proposed**: made during the work, not yet accepted or changed by the owner |
| Made in | the pull request "docker: `adopt: replace` takes over an existing container" (issue 269, first part) |
| Where it shows | [Adopting what exists](../reference/dsl/resources.md#adopting-what-exists), [Docker](../targets/docker.md), the [capability matrix](../reference/capability-matrix.md) |

## Context

Issue 269 asks each of CloudFormation, Helm, Docker and Podman to take over what
already exists. Docker and Podman keep no record of what they manage, and
neither takes a running container under management as it is: Compose refuses a
container it did not create, and a Quadlet unit refuses one it did not make. So
Meridian can neither import such a container by an identifier (there is none) nor
pretend it manages one the tool then leaves alone.

## The choice

- **A fourth adoption value, `replace`.** An author writes `adopt: replace`, and
  the target refuses any other value on that target with `invalid-adopt`: docker
  keeps no record of what it manages and cannot import a container by an id. The
  value crosses the protocol as `ADOPTION_REPLACE`, a value a plugin built
  before it reads as `none`, so nothing is adopted by a plugin that cannot.
- **The removal is Meridian's, not the tool's.** Before `docker compose up`, the
  runner runs `docker rm --force <container>` for each service that carries
  `adopt: replace`, so `up` makes the container again from the document rather
  than Compose deciding the file matches and leaving the old one. Docker's own
  listing is asked for the container, not Compose's, because Compose reports
  nothing it did not make. The plan reports such a service as `adopt`, so the
  removal is shown before it happens.
- **The service must name its container.** The takeover removes the container
  the service's `container_name` names, and only that one; Compose names its own
  containers `<project>-<id>-1`, so a service with no `container_name` would be
  taken over by a guess at a name. A service carrying `adopt: replace` whose
  `container_name` is missing, empty or not a string is refused (`invalid-adopt`)
  — an empty one would match the empty string. A name a Compose project already
  owns is not refused: that project's own file decides the container, so it is
  left alone and the service is reported in sync.
- **A separate value from `converge`.** `converge` accepts an identifier and
  changes nothing, because the tool makes the thing what the document says
  anyway. `replace` destroys and recreates, which is a stronger promise a user
  must ask for with the word `replace`.

### The confirmation

The owner settled (2026-11-25) that an apply which takes over by replacing must
confirm first, as `destroy` does. It is a run-level feature, so it is the same
for every `replace` target. Before an unconfirmed apply runs, it previews its
stages and asks about the resources whose plan reports an `adopt`: what the run
would actually take over, not what a document declares, so a document whose
takeover is already done is applied again without asking. A stage whose preview
did not reach a plan — it failed, or it was deferred because it reads an output
that does not exist yet — reports no `adopt`, so for a stage that declares
`adopt: replace` the document's own declaration is the safe answer and the apply
asks. At a terminal `meridian apply` prompts and needs `yes`; where standard
input is not a terminal, or with `--output json`, it is refused and `meridian
apply --yes` is the only answer. `meridian plan` changes nothing, so it never
asks. The preview and the apply are separate runs and the state lock is released
between them, so a container created in that window was not seen by the preview
and is removed without being asked about. It is in this first part, so the
Podman, CloudFormation and Helm parts of issue 269 reuse it.

## Alternatives

- Reuse `converge`. Rejected: a converging target accepts an identifier and
  warns that it changes nothing; Docker cannot accept an existing container at
  all, so a plain `adopt` must be refused, and accepting it would claim a
  management Compose does not honour (the one rule in CONTRIBUTING).
- Reuse `import`. Rejected: neither Docker nor Podman can import a container by
  an identifier.
- Write a Compose label and let `up` recreate. Rejected: `up` recreates only
  when the configuration hash changes, so an unchanged file would leave the
  existing container alone and silently adopt nothing.
