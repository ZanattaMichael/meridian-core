# Migrating from Datum

Meridian reads a configuration repository as Datum does: layers in an order, a merge rule
per key, and each machine's result. This page maps a Datum project onto Meridian's
documents. The step-by-step build is [a repository as a document](../quickstart/repository-as-a-document.md).

## What maps to what

| Datum | Meridian |
|---|---|
| `Datum.yml` | a [`Data`](../reference/dsl/data.md) document |
| `ResolutionPrecedence` | `spec.layers`, **least specific first** (Datum lists most specific first) |
| `AllNodes\$(Node.Environment)\$(Node.NodeName)` | `path: data/node/%{env}/%{node}.yaml`, filled from `--set` |
| `Roles\$(Node.Role)` | `path: data/role/%{role}.yaml`, or `paths: data/role/*.yaml` for every file |
| `Baseline\*` | `paths: [data/baseline/security.yaml, data/baseline/dsc.yaml]` |
| `default_lookup_options` | `spec.merge.default` |
| `lookup_options.<key>` | `spec.merge.keys.<key>`, a dotted path for a nested key |
| `MostSpecific` | `replace` |
| `hash`, `deep` | `deep` |
| `merge_basetype_array: Unique` | `append`, `unique: true` |
| `merge_basetype_array: Add` | `append` |
| `merge_hash_array: DeepTuple` | `mergeByKey`, `key:` |
| `UniqueKeyValTuples` | `append`, `unique: true`, `key:` |
| `knockout_prefix` (`--`) | `{$unset: true}`, `{$replace: VALUE}` |
| `Configurations:` and the configuration's parameters in a node's data | the configuration is a document; its parameters are looked up as `data.<document>.<name>` ([decision 0107](../decisions/0107-parameters-looked-up-in-data.md)) |
| a composite resource (DSC composite configuration) | a [`Composite`](../reference/dsl/composites.md) document |
| `Get-DatumRsop` | `meridian explain <key>`: the value and each layer that set it |
| a node file | a `--set node=...` value read by a layer path, or a layer with `when: input.node == 'web07'` |

## What Meridian does not do

| Datum | Meridian |
|---|---|
| Datum handlers: `[x= ... =]` (`Datum.InvokeCommand`) runs PowerShell while the data is read | refused. Data is never run: a value is literal. A computed value is a [function](../reference/dsl/expressions.md#the-documents-own-functions) or a `${{ }}` expression in a document |
| Datum.ProtectedData: encrypted values in the data | a [secret](../reference/dsl/secrets.md) from a provider; data holds no secret, and a `sensitive` parameter is never looked up in it |
| A node's data chooses its configurations (`Configurations: [...]`) | not built: a run compiles the documents it is given. Choosing documents from data needs inventory and workflow steps |
| Layers per node in one run | one run resolves one set of data. Run once per node with its `--set` values |

## Steps

1. Write a `Data` document from `Datum.yml`, reversing `ResolutionPrecedence`.
2. Turn `$(Node.<Property>)` in each path into `%{<property>}`, and give the values with
   `--set` or a `--data` file.
3. Copy each `lookup_options` entry to `spec.merge.keys`.
4. Import each configuration as a document: `meridian import -r --from dsc <project>`
   writes one ResourceSet per node ([importing](importing.md)); keep one and declare its
   inputs as `spec.parameters`.
5. Check the merged values with `meridian explain`, and record them as
   [`meridian test`](../reference/testing.md) cases.
