# A plugin writes an imported name as its own tool's reference

| | |
|---|---|
| Area | Language |
| Status | **proposed** |
| Made in | issue 266 |
| Amends | [0038](0038-an-apply-from-a-saved-plan-applies-that-or-nothing.md)'s guard indirectly: the value binds at run time, so the artifact stays the same bytes for the same document |
| Where it shows | [Outputs and hand-offs](../reference/dsl/outputs-and-hand-offs.md#imports), [target: `ansible`](../targets/ansible.md#values-from-other-documents) |

## Context

`spec.imports` hands a value from another document to this one's tool. On the five
targets that take it, the document also declares where the value is read: a
`variable` resource on `terraform`, `opentofu` and `packer`, a `config` value on
`pulumi`, a `parameter` on `arm`. The emitter writes that resource and the runner
sets the tool's own variable from `RunContext.inputs`.

No configuration management target has such a resource. Ansible, Salt, Chef, Puppet
and OpenVox have no `variable` type, so `${user_data}` in a param had nothing to
resolve to: the reference pass refused it as an undeclared resource. The 2026-11-27
build attempt on issue 266 reproduced exactly that and stopped, and the refinement
table's "`${user_data}` compiled to `{{ user_data }}`" had no owner. The architect
answered the question on 2026-12-22 (option C): the target resolves it, at compile.

## The choice

- **The host puts the imported names on the tree it hands the plugin.** A new
  additive `ResourceGraph.imports` (protocol field 11, `repeated string`) carries the
  name of every value the document imports, filled from the stage's `spec.imports`
  only for a target whose `accepts_inputs` is true. A target that takes no inputs is
  refused before compile, as before. `ResourceGraph.sensitive_imports` (field 12) names
  the ones whose value is sensitive, so the target can keep its tool from printing a
  task that reads one (`no_log` on `ansible`).
- **The plugin writes its tool's own reference for a name, inside `emit`.** It calls
  `ResourceGraph::imports_written_as(write)` one line before the pass that resolves
  references. `ansible` writes `{{ user_data }}`; a target whose tool reads a pillar
  or an attribute file writes that.
- **The value still binds at run time, never in a compiled file.** The runner hands
  it over through the tool's own external-data channel — for `ansible`, the same
  mode-0600 extra-vars file the document's secrets arrive in, removed after the run.
  A string passes as it is, anything else as a structure.
- **The tool never evaluates an imported value.** An import is data, often another
  tool's output or file, and may hold the tool's own expression syntax. `ansible`
  tags every string in the extra-vars file `!unsafe` (secrets too), so `{{ ... }}`
  in a value is never rendered. An import named as one of the tool's own variables
  (`ansible_*`, `hostvars`, `omit`, …) or one Meridian hands over
  (`meridian_secret_*`) is refused (`reserved-name`).
- **A declared resource keeps the meaning it has everywhere else.** `${user_data}` is
  rewritten only when the document declares no resource of that id; `${user_data.id}`
  is a path and is never rewritten, so it is refused exactly as before.
- **`$${user_data}` stays a literal.** The rewrite works on parsed parts, so the
  escape is not undone by it.

Two consequences worth stating. The same document is one spelling across targets: a
`ResourceSet` retargeted from `terraform` to `ansible` keeps `${user_data}`, though on
`terraform` it must still declare `variable user_data`. And a document that spells
`${user_data}` without declaring it compiles on a target that takes inputs and is
still refused on the five that read it through a declaration, so the portability
question is a `validate --portable` matter, not a second mechanism (0069).

## Alternatives

- **The document writes the tool's own syntax, and `spec.imports` only says how the
  value is delivered.** Smallest change — no protocol field, no rewrite — but the same
  document then spells `{{ user_data }}` on Ansible and `pillar['user_data']` on Salt,
  which is not a document that can be retargeted, and the reference is invisible to
  every check that reads `${...}`.
- **Resolve it in the orchestrator, before the tool runs.** Rejected: substituting the
  value into the artifact puts it, or a rewritten artifact, under the hash a saved plan
  is checked against (0038), which is the guard the owner's 2026-11-25 answer protects.
  It also puts per-tool reference syntax in the core, while the protocol makes compiling
  a pure function of the emitter.
- **Add a `variable`-equivalent resource per configuration management target.** A new
  resource type on five targets, and a second concept to document, for a value that
  only exists at run time. Rejected.
