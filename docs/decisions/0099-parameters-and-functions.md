# Parameters and functions

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 448 part 4, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 4 |
| Where it shows | [Parameters](../reference/dsl/parameters.md), [Expressions](../reference/dsl/expressions.md#the-documents-own-functions), [CLI](../reference/cli.md#describe) |

## Context

Plan section 9.3 calls for typed parameters a document asks for, checked before anything
runs. The owner asked for them to be thoroughly tested, including that nothing given from
outside can run as code.

## The choice

- **`spec.parameters`**, read as `param.<name>`. Each is a mapping that needs a `type` and
  takes the checks of plan 9.3, plus `final`, `sensitive` and `deprecated`.
- **Sources**, the later winning: `default`, each `--param-file`, `MERIDIAN_PARAM_<NAME>`,
  then `--param`. Text is read as the declared type. A file keeps its YAML types.
- **Carried in the data** under Meridian's own key (`meridian.param`, `meridian.paramEnv`,
  `meridian.paramFile`), as the run id is, so a saved plan holds them. Expressions never
  read them there. `--set meridian.*` is refused.
- **A name no document declares** is an error naming the declared ones, from every source.
- **Defaults** may read other parameters, `data` and `meridian.run.id`, in any order. A
  circle is an error. `validate` rules are decided once all are known.
- **All problems at once**, each with what gave the value.
- **`sensitive`** has no default and is never taken from the command line, a file or the
  environment. It is given from a secret by a composite's or a step's `with` (parts 5 and 6).
- **`final`** fixes a parameter to its default.
- **`spec.functions`**: `args` and a `result` expression (plan 2.4). A result reads its
  arguments, `data`, `param` and `meridian`, never `var`, `cond`, `secret` or `each`. That
  keeps a function the same wherever it is called and out of the order variables are
  worked out in. A function that calls itself, directly or through others, is refused at
  `validate`. One expression makes at most 100,000 calls, so functions that each call the
  next twice cannot hang a run.
- **`meridian describe`** prints a document's declarations without resolving anything (plan
  9.7).

## Alternatives

- Parameters as one more `--set` namespace (`--set param.x=1`). Not taken: parameters are
  typed and checked, and a misspelt name must fail.
- Sensitive values on the command line. Not taken: the owner's rule is that credentials
  come from credential providers, and a command line or a saved plan would hold the value.
