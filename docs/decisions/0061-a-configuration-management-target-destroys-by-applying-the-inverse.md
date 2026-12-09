# A configuration management target destroys by applying the document's inverse

| | |
|---|---|
| Area | Targets |
| Status | **proposed**: made during the work, the owner's refinement of 2026-11-25 asks for it |
| Made in | the pull requests "ansible: `destroy` by compiling the document's inverse (issue 270, part 1)" and "the remaining configuration management targets" |
| Where it shows | [Destroying what was applied](../operations/destroying.md), [the Ansible](../targets/ansible.md), [Chef](../targets/chef.md), [Puppet](../targets/puppet.md), [OpenVox](../targets/openvox.md), [Salt](../targets/salt.md) and [DSC](../targets/dsc.md) targets, [capability matrix](../reference/capability-matrix.md), [which targets destroy](../operations/destroying.md#which-targets-destroy) |

## Context

`destroy` is an optional plugin operation (decision 0048). It was built for the
targets whose tool keeps a record of what it made (Terraform, CloudFormation,
Kubernetes, Docker, ...). The configuration management targets say `destroys()
-> false`, because their tools keep no such record, so a destroy leaves their
stages in place (the `cannot-destroy` status). Issue 270 asks Meridian to close
that gap: compile the document's inverse into the tool's own language and apply
it.

## The choice

- **The tool's own inverse, applied last stage first.** Each of `ansible`,
  `chef`, `puppet`, `openvox`, `salt` and `dsc` derives the inverse of its own
  compiled artifact and applies it with the same tool. The artifact is the play,
  cookbook, manifest, state file or node configuration Meridian wrote; the
  plugin inverts it and runs the result — `ansible-playbook`, `chef-client`,
  `puppet apply`, `salt-call` or DscPipelineRunner — with the tool's own
  preview for `plan --destroy` (`--check --diff`, `--why-run`, `--noop`,
  `test=True`, `Test` mode).
- **Reverse order within the artifact.** A `service` is stopped before the
  package it needs is removed, and a resource is removed after the ones that
  depend on it. The order is the reverse of the sequence the document compiled
  to.
- **Per-resource inverse, in the tool's own language.** The shared types become
  the tool's own absent state, and a `service` becomes stopped and disabled;
  each target page's **Destroy** table gives the exact mapping. A resource named
  by an attribute of the tool's type — a Puppet declaration with no `ensure`, a
  Chef resource with no absent action, a Salt state function with no absent
  counterpart, an Ansible module with no `state` — has no inverse and is left in
  place.
- **A resource with no absent state is kept, not failed.** `exec` (a
  `command`/`shell`), or a native module with no absent state, is not inverted.
  The destroy removes what it can and **names each resource it left in place**
  with the rule `unsupported-destroy`. This follows the owner's rule for 270:
  a destroy tries to remove everything and flags what it cannot, rather than
  stopping.
- **Used when no teardown is stored.** A teardown document stored beside the
  source ([decision 0062](0062-a-configuration-management-document-stores-its-teardown-beside-it-and-destroy-runs-it.md))
  runs in place of this inverse; with none stored, `destroy` and
  `plan --destroy` run this one (owner, 2026-12-03).
- **The artifact is unchanged.** The inverse is derived at destroy time from
  the same artifact, so what `compile` writes — and what the golden files
  record — is the same whether or not a document is ever destroyed.

## Alternatives

- **Compile the inverse into the artifact.** Rejected: it changes the compiled
  output for every document, and the Ansible golden files that record the port,
  even for a document that is never destroyed. Deriving the inverse at destroy
  time keeps `compile` byte for byte as it was.
- **Meridian keeps its own record of what each stage made.** Rejected: it would
  duplicate, and then disagree with, the tool's own state — the reason #260
  keeps Meridian from holding resource state of its own.
- **A user-adjustable teardown document stored in the configuration.** The
  owner's fuller mechanism: the inverse is computed when the document is first
  read, stored with the configuration, and may be hand-adjusted, and a
  user-written teardown document takes precedence. That shape is
  [decision 0062](0062-a-configuration-management-document-stores-its-teardown-beside-it-and-destroy-runs-it.md);
  this record covers the target half, which runs when no document is stored.
