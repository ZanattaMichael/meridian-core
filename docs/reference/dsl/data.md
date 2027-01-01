# Layered data: the `Data` document

A `Data` document lists the layers of the data and how each key merges across them, as
Datum's `Datum.yml` does ([decisions 0096](../../decisions/0096-a-data-document-lays-out-the-layers-and-how-each-key-merges.md) and [0097](../../decisions/0097-merge-rules-reach-any-path.md)).
Every document of the run reads the merged result as `data.*`, on every target.

There are two ways to give data, and both stay whole:

| Way | Write | Merge |
|---|---|---|
| **One file** | a document with its own `variables`, given `--data` and `--set`, or a `Data` document with `values` layers in the same file | `--data` files by top-level key, then `--set` |
| **A repository** | a `Data` document beside layer files: common, environment, role, node | per key, by the `Data` document's strategies, then `--data`, then `--set` |

Without a `Data` document nothing changes. A step-by-step build is
[a repository as a document](../../quickstart/repository-as-a-document.md).

<p align="center"><img src="../../graphics/meridian-layered-config.svg" alt="Layered configuration: a Data document's layers merge per key into data; parameters are looked up in it; Definitions, composites and extends overlays make one document per configuration; each target gets literal values" width="100%"></p>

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
| `layers[].path` | a YAML or JSON file of a mapping, 16 MiB at most, relative to the document's directory. It may not leave that directory, by `..` or by a link. `%{KEY}` reads a top-level text, number or true/false value of a `--data` file, and a `--set` value over it |
| `layers[].paths` | instead of `path`: several files, one layer each under the layer's name, in order. A path or a list of paths; each may be a glob, whose matches are taken in name order. See [several files and conditions](#several-files-and-conditions) |
| `layers[].values` | a mapping written in place, instead of `path` |
| `layers[].optional` | `true`: a missing file is an empty layer, and a glob may match none. Otherwise a missing file is an error naming the layer |
| `layers[].when` | a condition over the command line's values and the endpoint: the layer takes part only when it holds |
| `spec.merge.default` | the strategy of a key no rule names: `replace` (the default), `deep`, `append`, `prepend` or `forbid` |
| `spec.merge.keys.<path>` | a rule: `strategy`, `unique`, `key`, `sortBy`, `nulls`, `final` |
| `spec.rules` | the compile rules file, relative to the document. Default: `rules.yaml` beside it, when there is one |

## Several files and conditions

A layer can read several files, and take part only under a condition ([decision 0105](../../decisions/0105-layer-paths-globs-and-when.md)).

```yaml
spec:
  layers:
    - name: common
      path: data/common.yaml
    - name: roles
      paths: data/role/*.yaml               # every role file, in name order
    - name: sites
      paths: [data/site/main.yaml, "data/site/%{site}.yaml"]
    - name: audit
      path: data/audit.yaml
      when: input.env == 'prod' && input.audited == 'true'
```

| Rule | |
|---|---|
| Glob | `*` matches any run of characters and `?` one, within one directory. `**` is refused. Hidden entries and links are passed over; a glob stays in the document's directory |
| Order | the entries in the order written; a glob's matches in name order. A later file wins. A file named twice is read once, where it is first named |
| Files | at most 1,000 per layer |
| `when` | one expression, written bare. It reads the command line's values, what `%{KEY}` reads, as `input.<key>`; they are text, so `input.debug == 'true'`. It reads the endpoint as `endpoint.*` (below). It cannot read `data`: the data is what the layers make |
| `explain` | names each file's layer |

## From a data source

A layer can take its values from the environment or from a plugin, instead of a file
([decision 0114](../../decisions/0114-data-sources.md)).

```yaml
spec:
  layers:
    - name: common
      path: data/common.yaml
    - name: environment
      from: env
      settings: {prefix: SITE_}        # SITE_port=8080 gives port: "8080"
    - name: store
      from: consul                     # the plugin that serves the data source consul
      settings: {path: site/web}
      when: input.env == 'prod'
```

| Rule | |
|---|---|
| `from` | `env`, or a data source a plugin lists. A plugin is found as targets are: beside `meridian`, or in `--plugin-dir` / `MERIDIAN_PLUGIN_DIR` |
| `settings` | literal: nothing in them is filled in. Only with `from` |
| `env` | `settings.prefix` is required (letters, digits, `_`): each variable that starts with it, under the rest of its name, as text |
| Values | data: placed literally, never evaluated. `meridian` as a top-level key is refused. At most 10,000 keys |
| Read | once per run, before the layers merge; `when` and the merge rules apply as to any layer. A layer path cannot read `%{endpoint.*}` here: use `when` |
| `optional` | not taken: a source that fails stops the run |
| `explain` | names the layer |

## Per endpoint

With a [`kind: Inventory`](inventory.md), each instance `<document>@<endpoint>` reads the
data resolved for its own endpoint ([decision 0109](../../decisions/0109-data-per-endpoint.md)).

```yaml
spec:
  layers:
    - name: common
      path: data/common.yaml
    - name: os
      path: data/os/%{endpoint.labels.os}.yaml
      optional: true
    - name: debian
      when: endpoint.labels.os == 'debian'
      values: {nginx: {server_tokens: "off"}}
    - name: node
      path: data/node/%{endpoint.name}.yaml
      optional: true
```

| Rule | |
|---|---|
| Paths | `%{endpoint.name}`, `%{endpoint.address}`, `%{endpoint.labels.<key>}`, `%{endpoint.vars.<key>}`. A var that is not text, a number or true/false, or holds anything but letters, digits, `.`, `_` and `-`, or starts with `.`, is not readable: the path is an error |
| `when` | reads `endpoint.name`, `.address`, `.labels`, `.vars` and `.groups` |
| Other documents | a document not on endpoints reads the data without the layers that read `endpoint.*` |
| No inventory | a layer whose `when` reads `endpoint.*` is an error; a path reading `%{endpoint.*}` is an undefined variable |
| `--set endpoint.x=` | not read by a layer path |
| `explain` | `--endpoint NAME` resolves the data for that endpoint |
| Documents | a list in the data can name the documents each endpoint runs: [`assign`](inventory.md#assign) |

Example: [`examples/data/per-endpoint/`](../../../examples/data/per-endpoint/).

## Rules

| Field | Value |
|---|---|
| `strategy` | see [Strategies](#strategies). Required unless the rule only sets `final` |
| `unique` | `true`: a repeated item is kept once, the first one. With `append`, `prepend` or `mergeByKey` |
| `key` | the field that makes two mapping items one. Required by `mergeByKey`; with `unique: true`, compares items by it |
| `sortBy` | the field the merged list is sorted by, numbers before text. With `append`, `prepend` or `mergeByKey` |
| `nulls` | `keep` (the default): a `null` replaces. `remove`: a `null` takes the key out |
| `final` | `true`: once a layer sets the path, the merged value stays as that layer left it. A later layer may repeat it, or part of a mapping under `deep`; replacing, unsetting or nulling it, or a key above it, is an error |

A rule's path is a top-level key or a dotted path into one; `*` matches any one key:

```yaml
merge:
  default: deep
  keys:
    packages:             {strategy: append, unique: true}
    users:                {strategy: mergeByKey, key: name}
    firewall.rules:       {strategy: append, unique: true, key: name, sortBy: priority}
    services.*.ports:     {strategy: append}
    services.db.ports:    {strategy: replace}
    tls.minimumVersion:   {final: true}
```

A path takes its own rule, else the rule of the nearest path above it, else `default`. Of two
patterns, the one with a key where the other has `*`, earlier in the path, wins. `final` holds
for its own path only.

A rule below a key that merges with `replace` or `forbid` is refused when the document loads:
a nearer layer replaces that key whole, so the rule would never apply. `final` and `forbid`
rules are the exception; they are checked on the merged result and hold under any parent.

## Strategies

| Strategy | Mappings | Lists | Anything else |
|---|---|---|---|
| `replace` | the nearer value replaces the whole | the same | the same |
| `deep` | merged key by key, at every depth | replaced whole | replaced |
| `append` | merged key by key | farther items, then nearer | replaced |
| `prepend` | merged key by key | nearer items, then farther | replaced |
| `mergeByKey` | merged key by key | items with the same `key` merged key by key, in the place of the first; the rest appended | replaced |
| `forbid` | one layer only may set the path; a second is an error naming both layers | the same | the same |

## Directives

A layer overrides the strategy for one value with a mapping of one `$` key:

| Directive | Effect |
|---|---|
| `{$replace: VALUE}` | the value replaces what farther layers gave, whatever the strategy |
| `{$unset: true}` | the key is taken out |
| `{$append: [ITEMS]}` | the items go after the farther list |
| `{$prepend: [ITEMS]}` | the items go before the farther list |

```yaml
# data/environment/prod.yaml
packages: {$replace: [nginx]}
ntp:
  servers: {$prepend: [ntp.prod.example]}
  drift: {$unset: true}
```

Directives apply in `Data` layers and in `meridian rules check --hierarchy` layers. They do
not apply in `--data` files or `--set`.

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

Each layer that sets the key, least specific first, with what it holds. `merge` is the rule of
that path. `--data` and `--set` layers are listed by their option. `--endpoint NAME` shows the
data of one endpoint. [JSON](../cli-json.md#explain).

## From Datum

The full mapping, with what Meridian does not do, is [migrating from Datum](../../operations/migrating-from-datum.md).

| `Datum.yml` | `kind: Data` |
|---|---|
| `ResolutionPrecedence` | `spec.layers`, **least specific first** (Datum lists most specific first) |
| `default_lookup_options` | `spec.merge.default` |
| `lookup_options.<key>` | `spec.merge.keys.<key>` |
| `MostSpecific` | `replace` |
| `hash`, `deep` | `deep` |
| `merge_basetype_array: Unique` | `append`, `unique: true` |
| `UniqueKeyValTuples` | `append`, `unique: true`, `key:` |
| `merge_hash_array: DeepTuple` | `mergeByKey`, `key:` |
| `merge_basetype_array: Add` | `append` |
| `merge_hash: deep` on a subkey | a dotted key path: `nginx.sites` |
| `knockout_prefix` (`--`) | `{$unset: true}`, `{$replace: VALUE}` |
| `$Node.Environment` in a path | `%{environment}`, from `--data` or `--set` |
