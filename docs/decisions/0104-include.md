# `include`

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 5, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 5 |
| Where it shows | [`include`](../reference/dsl/templates.md#include) |

## Context

Plan section 8.5: a function may return a list of resources, and `include` places it in a
document or a composite. The owner asked for security testing and tests for code
execution on every configuration feature (2026-12-30).

## The choice

- **`- include: <expression>`** is a resources entry with no other field. Resolving
  evaluates it beside `forEach`, before conditions and before anything is sorted.
- **What it gives is data.** Every value is made literal for Meridian and for the target,
  exactly as a value placed whole by `${{ }}` (`meridian_expr::literal_value`). No text
  from it is read as an interpolation, a `${id.attr}` reference or the tool's own syntax.
- **Only value fields**: `id`, `type`, `state`, `params`, `dependsOn`, `notifies`.
  `when`, `forEach`, `runtimeWhen`, `adopt` and `composite` are refused, so data never
  supplies a condition, a repeat or the tool's own code.
- **No secret**: the expression may not read one, and a result holding one is refused. A
  secret goes in a written resource's params.
- **Ids** follow the placed-id rule; one that another resource has is an error.
- **Limit**: 10,000 resources per `include`, beside the function-call limit.

## Alternatives

- Allowing `when` and `forEach` in what it gives. Not taken: they are expressions, and a
  list built from data would then carry expressions Meridian runs.
