# Shared declarations: `Definitions`

A `kind: Definitions` document holds declarations every document of a run reads as its own
([decision 0100](../../decisions/0100-definitions-and-final.md)).

```yaml
apiVersion: meridian/v1
kind: Definitions
metadata:
  name: org
spec:
  parameters:
    domain:
      type: string
      default: corp.example
  functions:
    fqdn:
      args: [host]
      result: "host + '.' + param.domain"
  variables:
    region:
      value: eu-west-1
      final: true
    log_level: info
  conditions:
    is_prod: param.domain == 'prod.example'
  secrets:
    - name: api_token
      from: env
      key: API_TOKEN
      final: true
```

| Field | Value |
|---|---|
| `spec.parameters` | as in a document: [parameters](parameters.md) |
| `spec.functions` | [functions](expressions.md#the-documents-own-functions) |
| `spec.variables` | [variables](interpolation.md#variables) |
| `spec.conditions` | [named conditions](interpolation.md#named-conditions) |
| `spec.secrets` | [secrets](secrets.md) |
| `spec.credentials` | [credentials](credentials.md) |
| `spec.requires` | [requirements](requires.md), added to every document's own |

Nothing else: a `Definitions` document makes nothing and has no target.

## Which documents read it

| Run | Reads |
|---|---|
| `meridian compile site/`, `plan`, `apply`, ... | every `Definitions` document among the files, into every document among them |
| one file | a `Definitions` document in the same file, beside the documents (`---`), works the same |
| an editor | the `Definitions` documents of the file's directory |

## Rules

| Rule | |
|---|---|
| Once | a name is declared once among a run's `Definitions` documents, per kind; twice is an error naming both |
| Reads | a shared declaration reads only what is shared, data and `meridian`: never a document's own `var` or `cond` |
| A document's own | a document that declares a shared name uses its own, and the run prints a note |
| `final` | a document may not declare the name; `validate` refuses it, naming both |
| Names | `metadata.name` is required and unique among `Definitions` documents |

```
note: variable "log_level" of Definitions "org" (./org.yaml:1:1) is overridden by document "web" (./web.yaml:1:1)
error: ./web.yaml:1:1: spec.variables.region: "region" is final in Definitions "org" (./org.yaml:1:1) and cannot be set again here
```

## `final`

| On | Written |
|---|---|
| a parameter | `final: true`. Also fixes the value to its default: the caller may not give it |
| a function | `final: true` |
| a variable | the long form: `{value: ..., final: true}` |
| a condition | the long form: `{value: ..., final: true}` |
| a secret, a credential | `final: true` on the entry |

`final` in a document's own declaration is accepted and changes nothing yet.

Example: [`examples/language/definitions.yaml`](../../../examples/language/definitions.yaml).
