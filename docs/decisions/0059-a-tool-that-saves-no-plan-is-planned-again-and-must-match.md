# A tool that saves no plan is planned again and must match

| | |
|---|---|
| Area | Runs |
| Status | **accepted**: the owner, 2026-11-24, with `plan-unchecked` split from `plan-differs` |
| Made in | the pull requests for issue 268 (PR 291, then the `plan-unchecked` follow-up) |
| Where it shows | [A saved plan](../operations/pull-requests.md#what-apply---plan-checks), [capability matrix](../reference/capability-matrix.md), [errors](../reference/errors.md), [`meridian plugins`](../reference/cli.md#plugins) |

## Context

`apply --plan` applies a saved plan, and a target that saves none hands the apply nothing
to check: a tool with no plan of its own, or Terraform, OpenTofu and Pulumi when a secret
kept the plan out of the file. Issue 268 asks what an apply may then do, without turning a
checked run into an unchecked one.

## The choice

- **When**: on `apply --plan`, for a stage handed no saved tool plan: a target whose
  `saves_plans` is false, or Terraform, OpenTofu and Pulumi when a secret kept the plan
  out of the file. Not for a `deferred` stage (decision 0038).
- **How**: the stage is planned again just before its apply, after every other check.
  The changes are compared with the plan's by `(resource, action)`, counted; summaries are
  ignored, so wording (ARM's `what-if`) refuses nothing.
- **A difference fails the stage** with `plan-differs`, listing what the tool would now do
  that the plan did not show and what it would no longer do. Later stages do not run.
- **Unknown cannot be guarded**: a plan or re-plan marked `unknown`, or a target that cannot
  plan, fails with `plan-unchecked` (not `plan-differs`: a pipeline must tell "take a new
  plan" from "this tool can never be checked") unless `apply --plan --accept-unknown`, which applies it
  with a warning. `--accept-unknown` needs `--plan`.
- **Shown as `guarded`**: the matrix's `saved plan` column, `meridian plugins`
  (`plan file:`) and its JSON (`savedPlan`) read `yes`, `guarded` or `no`.
- **Not atomic**: a change between the re-plan and the apply is not caught. Cost: one more
  plan per stage.

## Alternatives

- **One rule for a difference and for a check that could not be made.** Rejected by
  the owner on 2026-11-24: a pipeline must tell "take a new plan" from "this tool can
  never be checked", so `plan-differs` and `plan-unchecked` are two words.
- **Compare the plans by their summaries.** Rejected: the wording differs per tool
  (ARM's `what-if`), so a change of words would fail a stage that did nothing.
