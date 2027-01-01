# A configuration management document stores its teardown beside it, and `destroy` runs it

| | |
|---|---|
| Area | Targets |
| Status | **proposed**: made during the work, the owner's refinement of 2026-11-25 asks for it; staleness, when it is written, and the fallback settled by the owner on 2026-12-03 |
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
  the tool needs to find what it made, and whatever that identity is built
  from: a `cron`'s `command` and `user`, and an apt repository's `url`,
  `distribution` and `components`, because Salt matches it by the whole source
  line. A resource the inverse cannot express —
  an `exec`, a native type Meridian does not know, or a value built from
  `${...}` — is left out and named in the output with the rule
  `unsupported-destroy`.
- **The inverse never carries a param that only destroys.** A `mount` with
  `force: true` is a resource that already removed its mount point when it was
  applied, so the stored teardown names it `absent` with its path and no
  `force` (decision 0111); a user who wants the point gone at destroy adds the
  param to the stored file by hand, which is the adjustment this record exists
  to allow.
- **Written by `apply` only.** `apply` writes the file; `plan`, `compile` and
  `inspect` write nothing. The file belongs with the source and is committed
  with it. A write that fails is a warning: a destroy then runs the target's
  own inverse.
- **A hash line tells an edited file and a changed source apart.** The file's
  first line records the hash of the source file (`source=`) and of what
  Meridian wrote (`body=`), both ignoring line endings. While the source is
  unchanged, the stored file runs, edited or not, even when a newer Meridian
  would compute a different inverse. When the source changed and
  the file is unedited, `apply` and `destroy` rewrite it from the source. When
  the source changed and the file was edited — or was written by hand with no
  hash line — it is never overwritten: `destroy` refuses, naming the resources
  the file and the source's inverse disagree on, unless `--yes` is given;
  `apply` and `plan --destroy` warn. A refused destroy writes no file.
- **The stored teardown runs.** `destroy` compiles the stored document with the
  same target and applies it, so what the file says is what is removed.
  `plan --destroy` previews the same document and changes nothing.
- **A destroy is still last stage first, and still recorded as a destroy.** The
  stage order and the run's bookkeeping are unchanged: the source stage is what
  is recorded and then forgotten, so a destroyed stage reads as never applied
  afterwards, and a later `apply` makes it again.
- **With no stored teardown, the target's own destroy runs** (decision 0061):
  the plugin derives the inverse from its compiled artifact. Meridian does not
  compute a second inverse of its own at destroy time, so there is one inverse
  per case: the stored file, or the target's.

## Alternatives

- **Derive the inverse inside the plugin at destroy time (decision 0061).**
  Kept as the fallback when no file is stored, but alone it cannot honour
  "adjustable by the user", because what runs is recomputed on every destroy
  and an edit is lost.
- **Meridian computes the inverse at destroy time when no file is stored.**
  Rejected (owner, 2026-12-03): it left the plugin inverses of decision 0061
  unreachable, and they carry more than the identity.
- **Written on every `plan`, `apply` and `destroy`.** Rejected (owner,
  2026-12-03): `plan` must change no file, and in CI the file lands in a
  throwaway checkout.
- **Never rewrite a stored file.** Rejected (owner, 2026-12-03): a destroy
  would leave what the source added later and remove what it dropped. An
  unedited file is rewritten; an edited one is refused unless `--yes`.
- **A `teardown:` block inside the source document.** Rejected: Meridian would
  rewrite the author's document, so `spec.resources` would stop being only what
  the author wrote. A file beside the source keeps the source untouched.
- **A store under the run/state directory.** Rejected: it is not part of the
  configuration, so the user cannot reference or edit it in place.
- **Meridian keeps its own record of what each stage made.** Already rejected
  (0061, and #260): it would duplicate, and then disagree with, the tool's own
  state. The teardown document is the source document's inverse — a function of
  the source — not a record of what a run created.
