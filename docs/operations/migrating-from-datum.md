# Migrating from Datum

Meridian reads a configuration repository as Datum does: layers in an order, a merge rule
per key, and each machine's result. This page maps a Datum project onto Meridian's
documents. The step-by-step build is [a repository as a document](../quickstart/repository-as-a-document.md).

## What maps to what

| Datum | Meridian |
|---|---|
| `Datum.yml` | a [`Data`](../reference/dsl/data.md) document |
| `ResolutionPrecedence` | `spec.layers`, **least specific first** (Datum lists most specific first) |
| `AllNodes` (the nodes) | a [`kind: Inventory`](../reference/dsl/inventory.md): endpoints with `labels` and `vars` |
| `AllNodes\$(Node.Environment)\$(Node.NodeName)` | `path: data/node/%{endpoint.labels.env}/%{endpoint.name}.yaml`, resolved for each endpoint ([per endpoint](../reference/dsl/data.md#per-endpoint)) |
| `Roles\$(Node.Role)` | `path: data/role/%{endpoint.labels.role}.yaml`, or `paths: data/role/*.yaml` for every file |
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
| `Configurations:` in a node's data | `spec.endpoints.assign: data.configurations` on each configuration's document: it runs on the endpoints whose data lists it ([assign](../reference/dsl/inventory.md#assign)) |
| a configuration's parameters in a node's data | looked up as `data.<document>.<name>` ([decision 0107](../decisions/0107-parameters-looked-up-in-data.md)) |
| a composite resource (DSC composite configuration) | a [`Composite`](../reference/dsl/composites.md) document |
| `Get-DatumRsop` | `meridian explain <key>`: the value and each layer that set it |
| a node file | `path: data/node/%{endpoint.name}.yaml`, or a layer with `when: endpoint.name == 'web07'` |
| `Get-DatumRsop` for one node | `meridian explain <key> --endpoint web07` |

## What Meridian does not do

| Datum | Meridian |
|---|---|
| Datum handlers: `[x= ... =]` (`Datum.InvokeCommand`) runs PowerShell while the data is read | refused. Data is never run: a value is literal. A computed value is a [function](../reference/dsl/expressions.md#the-documents-own-functions) or a `${{ }}` expression in a document. Values from outside the repository come from a [`from:` layer](../reference/dsl/data.md#from-a-data-source): `env` or a plugin's data source |
| Datum.ProtectedData: encrypted values in the data | a [secret](../reference/dsl/secrets.md) from a provider; data holds no secret, and a `sensitive` parameter is never looked up in it |
| A node's data removing a configuration it ran before tears it down | `apply` destroys an instance the data no longer assigns, once the rest succeeds; `--keep-unassigned` leaves it ([decision 0115](../decisions/0115-teardown-of-unassigned-instances.md)) |

## Steps

1. Write a `Data` document from `Datum.yml`, reversing `ResolutionPrecedence`.
2. List the nodes of `AllNodes` in a `kind: Inventory`: `NodeName` as `name`, the other
   properties as `labels`.
3. Turn `$(Node.<Property>)` in each path into `%{endpoint.labels.<property>}` (or
   `%{endpoint.name}`); other values come from `--set` or a `--data` file.
4. Copy each `lookup_options` entry to `spec.merge.keys`.
5. Import each configuration as a document: `meridian import -r --from dsc <project>`
   writes one ResourceSet per node ([importing](importing.md)); keep one, declare its
   inputs as `spec.parameters`, and give it `spec.endpoints.assign: data.configurations`.
6. Check the merged values with `meridian explain`, and record them as
   [`meridian test`](../reference/testing.md) cases.
