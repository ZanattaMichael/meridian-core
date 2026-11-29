# A configuration management document stores its teardown beside it, and `destroy` runs it

| | |
|---|---|
| Area | Targets |
| Status | **proposed**: made during the work, the owner's refinement of 2026-11-25 asks for it |
| Made in | the pull request "ir: compute a configuration management document's teardown document (issue 270, part 3)" |
| Where it shows | [Destroying what was applied](../operations/destroying.md), the [Ansible](../targets/ansible.md), [Chef](../targets/chef.md), [Puppet](../targets/puppet.md), [OpenVox](../targets/openvox.md), [Salt](../targets/salt.md) and [DSC](../targets/dsc.md) targets |

## Context

Decision 0061 gave the six configuration management targets a `destroy`: each
derives the inverse of its own compiled artifact at destroy time and applies it.
The owner's fuller mechanism for #270 asks for the inverse to be **stored with
the configuration**: Meridian writes it when a document is first read, the user
can reference and hand-adjust it, and a destroy runs the stored document so
hand-edits persist. A user-written teardown document takes precedence when one
is present. Decision 0061 explicitly deferred that shape to this record.

## The choice

- **The inverse is a Meridian document, stored beside the source.** For each
  source document whose target is one of the six (`ansible`, `chef`, `puppet`,
  `openvox`, `salt`, `dsc`), Meridian writes a teardown document
  `<stem>.teardown.<ext>` beside the source — `site.yaml` holds its teardown in
  `site.teardown.yaml` — in the source's own DSL: the same resources in the
  tool's absent state (a `service` stopped **and** disabled; a `package`,
  `file`, `user`, `group`, `cron` or `packageRepository` `absent`), in the
  reverse of the document's order, each carrying the identity (`name`, `path`)
  the tool needs to find what it made. A resource the inverse cannot express —
  an `exec`, a native type Meridian does not know, or a value built from
  `${...}` — is left out and named in the output with the rule
  `unsupported-destroy`.
- **Written once, when the document is first read, and never overwriting.**
  Meridian writes the file when the documents are loaded for a run (`plan`,
  `apply`, `destroy`). A file already there — one the user wrote or adjusted by
  hand — is left exactly as it is and is what is loaded. `compile` and `inspect`
  write nothing but their own output.
- **A user-written teardown takes precedence, and it is what runs.** `destroy`
  runs the stored teardown document: it compiles that document with the same
  target and applies it, so what the file says is what is removed, and a
  hand-edit persists across runs. `plan --destroy` previews the same document
  and changes nothing.
- **A destroy is still last stage first, and still recorded as a destroy.** The
  stage order and the run's bookkeeping are unchanged: the source stage is what
  is recorded and then forgotten, so a destroyed stage reads as never applied
  afterwards, and a later `apply` makes it again.
- **A document with no teardown of its own still destroys from its tool's own
  state** (decision 0048): the plugin's own derived inverse is the fallback for
  a document Meridian did not compute a teardown for.

## Alternatives

- **Derive the inverse inside the plugin at destroy time (decision 0061).**
  Kept as the fallback, but alone it cannot honour "adjustable by the user",
  because what runs is recomputed on every destroy and an edit is lost. The
  stored document is the owner's mechanism; the plugin's derived inverse is one
  thing the stored document is generated from.
- **A `teardown:` block inside the source document.** Rejected: Meridian would
  rewrite the author's document, so `spec.resources` would stop being only what
  the author wrote. A file beside the source keeps the source untouched.
- **A store under the run/state directory.** Rejected: it is not part of the
  configuration, so the user cannot reference or edit it in place.
- **Meridian keeps its own record of what each stage made.** Already rejected
  (0061, and #260): it would duplicate, and then disagree with, the tool's own
  state. The teardown document is the source document's inverse — a function of
  the source — not a record of what a run created.
