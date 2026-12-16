# A document that must compile for every target is refused by `validate --portable`

| | |
|---|---|
| Area | Language |
| Status | **proposed**: the behaviour was settled by the owner on issue 265 (2026-11-25); this is the first part of it, made during the work |
| Made in | the pull request for issue 265, part 2 |
| Where it shows | [Lint rules](../reference/lint.md#non-portable-runtime-condition), [`native-type`](../reference/lint.md#native-type), [the `validate` command](../reference/cli.md#validate), [Conditions](../reference/dsl/conditions.md#runtimewhen) |

## Context

`runtimeWhen` is text in the tool's own language: `ansible`, `chef`, `dsc` and `salt`
read it, and every other target refuses the document. A document carrying one
therefore compiles for those four only, and nothing said so before an apply was
attempted. Issue 265, part 2, asks `validate` to answer whether a document can be
applied anywhere at all.

## The choice

- **`meridian validate --portable`** refuses a document that would compile for
  some targets only. Without the flag `validate` behaves exactly as it did: a
  document carrying a `runtimeWhen` is valid, because four targets read one.
- **`runtimeWhen` is refused.** `runtimeWhen` is text in
  the tool's own language: `ansible`, `chef`, `dsc` and `salt` read it, each its
  own way, and every other target refuses the document
  (`unsupported-runtime-condition`). A document carrying one therefore cannot be
  retargeted, which is what the flag is for. The set grows only as a rule is
  agreed, so the flag is never a guess at what portability might mean.
- **A native type is refused too** (owner, 2026-12-09). On a target that takes
  the shared types (`ansible`, `chef`, `cloud-init`, `openvox`, `puppet`,
  `salt`), a resource of the tool's own type (`ansible.builtin.lineinfile`,
  `pkg.installed`, `native/file`) compiles for that target only. It is the
  `native-type` lint rule, enforced as an error, at `spec.resources[N].type`.
  The message names the shared type that does the same where there is one;
  `meridian_sdk::schema::shared_equivalent` holds that table. A target that
  takes none of the shared types (`dsc`, the infrastructure targets) is not
  checked: every type there is the tool's own, and the document was never
  portable across configuration management tools.
- **The rule is a lint finding, not a refusal, and the name is stable.**
  `non-portable-runtime-condition` is reported by `meridian lint` as a warning
  and by the language server, and enforced as an error by `validate --portable`;
  scripts, editors and policy checks key off the name. It is declared beside the
  other lint rules (`meridian_tooling::lint::NON_PORTABLE_RUNTIME_CONDITION`)
  and not in `meridian_sdk::rules`, whose generated page lists *refusal* rules —
  a mistake a target refuses at compile time. A document with a `runtimeWhen`
  compiles; it is the portability that is wrong, not the document.
- **It costs no plugin.** `validate` loads no plugin by design, so the check is
  made on the parsed documents: a resource whose `runtimeWhen` is not empty is
  reported at the resource's own line.
- **Every offending resource is named, not only the first**, so one run lists
  the whole job.
- **The JSON object keeps its documented shape.** A refusal is a
  `diagnostics` entry with `file`, `line`, `column`, `path`
  (`spec.resources[N].runtimeWhen`) and `message`, and `documents` is `0` when
  anything is refused, as it is for a document that does not validate
  ([the `validate` object](../reference/cli-json.md#validate)).
- **The exit status is 1**, as for any other document `validate` refuses, so a
  pipeline gate needs no new status.

### What it does not decide

`runtimeWhen` stays the escape hatch at apply time, and `facts.*` in a `when` is
untouched by this: the facts call (issue 265, part 1) reads a fixed set of facts
per endpoint, and deciding `when` over them per endpoint is the next part of
that issue.

## Alternatives

- **Refuse a `runtimeWhen` in `validate` without the flag.** Rejected: four
  targets read one, so the document is valid for them, and a plain `validate`
  answers validity — it keeps answering the question it always answered.
- **Declare it in `meridian_sdk::rules`.** Rejected: that registry's generated
  page lists the mistakes a target refuses at compile time, and nothing here
  refuses to compile; the document compiles on the targets that read the
  condition, and the finding is about the rest.
