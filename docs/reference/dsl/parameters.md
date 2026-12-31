# Parameters

`spec.parameters` declares the typed values a document asks for. Whoever runs it gives them,
and expressions read them as `param.<name>` ([decision 0099](../../decisions/0099-parameters-and-functions.md)).
A parameter is a question the document asks. A [variable](interpolation.md#variables) is an
answer it already has.

```yaml
spec:
  parameters:
    environment:
      type: string
      enum: [dev, staging, prod]
      description: which environment this is
    replicas:
      type: integer
      default: 2
      min: 1
      max: 20
    domains:
      type: list
      items: {type: string, pattern: "^[a-z0-9.-]+$"}
      minLength: 1
      default: [example.com]
    database:
      type: map
      properties:
        host: {type: string}
        port: {type: integer, default: 5432}
      required: [host]
      default: {host: db.internal}
    rollout:
      type: string
      default: "${{ param.environment == 'prod' ? 'rolling' : 'all' }}"
      validate:
        - rule: "param.rollout != 'all' || param.environment != 'prod'"
          message: production is never rolled out all at once
  variables:
    site_root: /srv/${{ param.environment }}
```

## Fields

| Field | Value |
|---|---|
| `type` | required: `string`, `number`, `integer`, `bool`, `list`, `map`, `any`. A value of another type is refused, never converted. Text from `--param` or the environment is read as the declared type |
| `description` | shown in errors |
| `default` | a value, or an interpolation over other parameters, `data` and `meridian.run.id`. A parameter with no default is required |
| `enum` | the values allowed |
| `pattern` | a regular expression a `string` must match somewhere. Anchor it with `^...$` to match the whole value |
| `min`, `max` | for an `integer` or a `number` |
| `minLength`, `maxLength` | characters of a `string`, items of a `list`, keys of a `map` |
| `items` | for a `list`: the declaration every item meets |
| `properties`, `required` | for a `map`: each key's declaration, and the keys that must be given. A property's `default` fills a key not given |
| `additionalProperties` | for a `map`: whether keys beyond `properties` are allowed. Default: `true` with no `properties`, `false` with them |
| `validate` | a list of `{rule, message}`. Each `rule` is a [condition](conditions.md) over `param`, `data` and `meridian.run.id`, decided once every parameter is known. A false rule fails with its `message` |
| `final` | `true`: the parameter is always its `default`, and giving it is an error |
| `sensitive` | `true`: the value is a secret. It has no `default`, and is never taken from `--param`, a `--param-file` or the environment, where it would be written down or seen |
| `deprecated` | text. Giving the parameter warns with it |

`items` and `properties` take the same fields, except `validate`, `final`, `sensitive` and
`deprecated`. A name is letters, digits and `_`, starts with a letter, and is at most 64
long.

## Giving values

The later source wins:

| Source | Example | Read as |
|---|---|---|
| `default` | `default: 2` | written |
| the data, under the document's name | `data.web.replicas`: `web: {replicas: 3}` in a layer, a `--data` file or `--set web.replicas=3` | its YAML or JSON type |
| each `--param-file`, in order | `--param-file prod.yaml` holding `replicas: 4` | its YAML or JSON type |
| the environment | `MERIDIAN_PARAM_REPLICAS=5` (the name in capitals) | the declared type |
| `--param` | `--param replicas=6`, `--param 'domains=[a.com, b.com]'` | the declared type |

The data is looked up only for a name the document declares; the rest of `data.<document>`
is data like any other, and a `data.<document>` that is not a mapping is not looked up. A
layered [`Data`](data.md) document merges the layers first, so the nearest layer's value is
the one used: give `data.<document>` the `deep` strategy to merge it key by key. The data
never gives a `final` or a `sensitive` parameter: either is an error naming the key
([decision 0107](../../decisions/0107-parameters-looked-up-in-data.md)). Example:
[`examples/language/parameters-from-data.yaml`](../../../examples/language/parameters-from-data.yaml).

`compile`, `plan`, `apply`, `drift`, `destroy` and `rollback` take them. A saved plan
keeps what it was given, and `apply --plan` checks it is given the same. A name that no
document declares is an error that lists the declared names, so a misspelt name is caught.
This includes a `MERIDIAN_PARAM_*` variable.

From text:

| Type | Text |
|---|---|
| `string` | taken as it is: `--param name=007` is `"007"` |
| `integer` | a whole number |
| `number` | a whole or decimal number |
| `bool` | `true` or `false` |
| `list`, `map` | one YAML or JSON value |
| `any` | one YAML or JSON value, or the text when it is not one |

## Checks

`validate` checks each declaration without values: every field, every type, a pattern
that is not a regular expression, a plain `default` that fails its own checks, and every
`param.<name>` read but not declared. A default may not read `var`, `cond` or `secret`.

At a run, every parameter of a document is checked together and every problem is
reported at once, each with what gave the value:

```
web (ResourceSet, target ansible)
  FAILED: web.yaml:1:1: spec.parameters: 2 problems:
  spec.parameters.environment: required, and nothing gives it (--param environment=..., MERIDIAN_PARAM_ENVIRONMENT, a --param-file, or data.web.environment)
  spec.parameters.replicas: 40 is more than the maximum, 20 (given by --param)
```

Defaults that read each other in a circle are refused, naming them.

## What a value can do

A parameter's value is data. Placed into a param, it is [literal text](interpolation.md) to
the tool and to Meridian: `{{ lookup('pipe', 'id') }}` given with `--param` reaches an
Ansible playbook escaped, and `${{ env('X') }}` in a value is never evaluated, whether it
came from the command line, a file or the data. A `--param`
name cannot reach Meridian's own data (`--param run.id=x` is refused), and `--set` cannot
write the values given for parameters.
