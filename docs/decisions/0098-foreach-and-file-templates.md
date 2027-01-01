# forEach and file templates

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 3, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 3 |
| Where it shows | [Repeating resources and templates](../reference/dsl/templates.md), [Expressions](../reference/dsl/expressions.md#files) |

## Context

Plan sections 4.4 and 4.5 call for a resource repeated per item and templates rendered from
files. The owner asked for templates that can be referenced and invoked, in one file or a
repository.

## The choice

- **`forEach`** on a resource: an expression giving a list, a mapping or `null`. `each.key`,
  `each.value`, `each.index`. Expanded in the resolve stage before `when` is decided, so
  `when` reads `each` and drops one item.
- **The `id`** of a repeated resource must read `each`; collisions name both items. A placed
  id is letters, digits, `_`, `-` and `.`, at most 128 long, so data cannot break out of the
  tool's file through it. At most 10,000 items per `forEach`; a template renders 16 MiB at
  most. An `id`
  with `${{ }}` outside a `forEach` stays refused. `dependsOn` and `notifies` name an
  instance by the id it gets; `validate` accepts a name the id's shape can give.
- **`forEach` reads no secret**: the shape of a document cannot depend on a value never
  shown.
- **`file('path')`** gives the text of a file; **`template('path', vars)`** renders it:
  `${{ }}` placed as text, `${{ for x in e }}`, `${{ if c }}`, `${{ else }}`, `${{ end }}`
  alone on their lines. The keys of `vars` and the document's own names are readable.
  Templates nest 8 deep.
- **Paths** are relative to the document's directory; `..`, absolute paths and links out are
  refused. 1 MiB, UTF-8.
- **The rendered text is a placed value**, literal for the tool like any value from data.
- **Deferred**: `forEach` on outputs, workflow steps and blocks of resources, and `all: true`
  to depend on every instance.

## Alternatives

- **Rendering the template as author-written text**, so a tool's `{{ }}` in it expands.
  Not taken: a template reads data, and what data places must stay literal.
- **Inline block tags anywhere in a line.** Not taken: a tag alone on its line leaves no
  blank line and reads clearly.
