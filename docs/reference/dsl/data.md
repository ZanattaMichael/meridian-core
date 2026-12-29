# Layered data: the `Data` document

A `Data` document lists the layers of the data and how each key merges across them, as
Datum's `Datum.yml` does ([decision 0096](../../decisions/0096-a-data-document-lays-out-the-layers-and-how-each-key-merges.md)).
Every document of the run reads the merged result as `data.*`, on every target.

There are two ways to give data, and both stay whole:

| Way | Write | Merge |
|---|---|---|
| **One file** | a document with its own `variables`, given `--data` and `--set`, or a `Data` document with `values` layers in the same file | `--data` files by top-level key, then `--set` |
| **A repository** | a `Data` document beside layer files: common, environment, role, node | per key, by the `Data` document's strategies, then `--data`, then `--set` |

Without a `Data` document nothing changes.

## A repository

```
site/
  data.yaml               kind: Data
  rules.yaml              compile rules over the layers (optional)
  site.yaml               the documents
  data/common.yaml
  data/environment/prod.yaml
  data/node/web07.yaml
```

```yaml
apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: common
      path: data/common.yaml
    - name: environment
      path: data/environment/%{env}.yaml
    - name: node
      path: data/node/%{node}.yaml
      optional: true
  merge:
    default: replace
    keys:
      nginx: {strategy: deep}
      packages: {strategy: append, unique: true}
```

```
meridian compile site --set env=prod --set node=web07
```

The full example is [`examples/data/layered-site`](../../../examples/data/layered-site/data.yaml), with its
tests in [`examples/data/tests`](../../../examples/data/tests/layered-site.test.yaml).

## One file

```yaml
apiVersion: meridian/v1
kind: Data
metadata:
  name: one-file
spec:
  layers:
    - name: defaults
      values: {nginx: {port: 80, workers: 2}}
    - name: production
      values: {nginx: {port: 443}}
  merge:
    keys:
      nginx: {strategy: deep}
---
apiVersion: meridian/v1
kind: ResourceSet
# ... reads data.nginx.port (443) and data.nginx.workers (2)
```

See [`examples/data/layers-in-one-file.yaml`](../../../examples/data/layers-in-one-file.yaml).

## Fields

| Field | Value |
|---|---|
| `metadata.name` | required |
| `spec.layers[]` | at least one, **least specific first**: a later layer wins |
| `layers[].name` | required, unique; letters, digits, `-` and `_`. `explain` reports it |
| `layers[].path` | a YAML or JSON file of a mapping, relative to the document's directory. It may not leave that directory. `%{KEY}` reads a top-level text, number or true/false value of a `--data` file, and a `--set` value over it |
| `layers[].values` | a mapping written in place, instead of `path` |
| `layers[].optional` | `true`: a missing file is an empty layer. Otherwise a missing file is an error naming the layer |
| `spec.merge.default` | the strategy of a key `keys` does not name. Default `replace` |
| `spec.merge.keys.<key>` | `strategy`, and for `append`: `unique: true`, `key` |
| `spec.rules` | the compile rules file, relative to the document. Default: `rules.yaml` beside it, when there is one |

A rule is given for a **top-level** key and governs everything beneath it.

## Strategies

| Strategy | Mappings | Lists | Anything else |
|---|---|---|---|
| `replace` | the nearer value replaces the whole | the same | the same |
| `deep` | merged key by key, at every depth | replaced whole | replaced |
| `append` | (error: every layer must give a list) | farther items, then nearer | (error) |
| `append`, `unique: true` | (error) | joined, the first of each repeat kept; `key: name` identifies a mapping item by that field | (error) |

`prepend`, `mergeByKey`, `forbid`, key paths such as `services.*.env`, `final` keys and the
in-data directives (`!replace`, `!unset`, `!append`) are refused until [issue 448](https://github.com/ZanattaMichael/meridian-core/issues/448) part 2.

## Order

| Farthest | | | Nearest |
|---|---|---|---|
| `spec.layers`, in order, by their strategies | each `--data` file: replaces a top-level key whole | `--set`: sets one value, keeps the keys beside it | |

No layer but `--set` may set `meridian`, Meridian's own key.

## Who reads it

`compile`, `plan`, `apply`, `drift`, `rollback`, `destroy`, `inspect`, `explain` and
`meridian test` (from `spec.documents`) read the one `Data` document among their documents. It
may sit in its own file, in a directory given to the command, or in the same file as other
documents. Two are an error. `validate` and every command that loads documents report a
`Data` document that does not read. `lint` and `fmt` leave it as written.

## Compile rules

A run that reads a `Data` document checks its [compile rules](../compile-rules.md) first, as
`meridian rules check` does. A violation stops the run with every violation listed; nothing
is compiled. `meridian rules check --hierarchy data.yaml` checks the same layers without
compiling.

## `meridian explain`

```
$ meridian explain data.nginx site --set env=prod --set node=web07
data.nginx = {"port":443,"workers":8}    merge: deep
  common       data/common.yaml            {"port":80,"workers":2}
  environment  data/environment/prod.yaml  {"port":443}
  node         data/node/web07.yaml        {"workers":8}
```

Each layer that sets the key, least specific first, with what it holds. `--data` and `--set`
layers are listed by their option. [JSON](../cli-json.md#explain).

## From Datum

| `Datum.yml` | `kind: Data` |
|---|---|
| `ResolutionPrecedence` | `spec.layers`, **least specific first** (Datum lists most specific first) |
| `default_lookup_options` | `spec.merge.default` |
| `lookup_options.<key>` | `spec.merge.keys.<key>` |
| `MostSpecific` | `replace` |
| `hash`, `deep` | `deep` |
| `merge_basetype_array: Unique` | `append`, `unique: true` |
| `UniqueKeyValTuples`, `merge_hash_array` | `append`, `unique: true`, `key:` (`mergeByKey` in part 2) |
| `knockout_prefix` | part 2: `!unset`, `!replace` |
| `$Node.Environment` in a path | `%{environment}`, from `--data` or `--set` |
