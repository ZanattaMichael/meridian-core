# Inventory and endpoints

A `kind: Inventory` document lists the hosts a run can configure, with labels, vars and
groups. A ResourceSet's `spec.endpoints` chooses among them. The document then runs once
per endpoint, as an instance named `<document>@<endpoint>`, with `targetHost` set to the
endpoint and `endpoint.*` readable in every expression
([decision 0108](../../decisions/0108-inventory-and-endpoints.md)).

```yaml
apiVersion: meridian/v1
kind: Inventory
metadata:
  name: prod
spec:
  endpoints:
    - name: web01
      address: 10.0.1.11
      labels: {role: web, os: debian}
      vars: {rack: a}
    - name: web02
      labels: {role: web, os: alpine}
  groups:
    - name: web
      selector: role=web
      vars: {http_port: 80, rack: z}
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: webserver
spec:
  target: ansible
  endpoints:
    groups: [web]
  resources:
    - id: motd
      type: file
      params:
        path: /etc/motd
        content: "${{ endpoint.name }} in rack ${{ endpoint.vars.rack }}\n"
```

`meridian compile` writes `out/webserver@web01` (rack `a`, host `10.0.1.11`) and
`out/webserver@web02` (rack `z`, host `web02`). The inventory may be in the same file, as
here, or in a file of its own in the directory given to the run.

## `Inventory` fields

| Field | Value |
|---|---|
| `spec.endpoints[].name` | required. Unique; letters, digits, `.`, `_`, `-`, starting with a letter or a digit |
| `address` | a host name or an IP address. Left out, the name. Letters, digits and `. - _ : [ ] %` only |
| `labels` | text to text. Matched by selectors; read as `endpoint.labels.<key>` |
| `vars` | any values, read as `endpoint.vars.<key>` |
| `credential` | the credential the host is reached with, as `targetHost.credential` |
| `spec.groups[].name` | required, unique |
| `members` | endpoint names |
| `selector` | a label selector, as `-l` takes: `role=web,os!=windows` |
| `vars` | read by every member under its own `vars`; groups in the order written, merged key by key |

A group gives at least one of `members` and `selector`. A run reads one `Inventory`; at most
10,000 endpoints.

## `spec.endpoints`

| Field | Value |
|---|---|
| `names` | endpoint names |
| `groups` | group names: their members |
| `selector` | narrows what `names` and `groups` give. Alone, it chooses among every endpoint |
| `assign` | a data key, as `data.configurations`: of the chosen endpoints, the document runs only on those whose data lists its name there ([below](#assign)) |

Instances run in the inventory's order. A ResourceSet gives `targetHost` or `endpoints`, not
both. A selection that matches nothing is an error.

## `assign`

Each endpoint's data names the documents it runs, as Datum's `Configurations`
([decision 0110](../../decisions/0110-configurations-assigned-from-data.md)).

```yaml
# data/role/web.yaml
configurations: [webserver, monitoring]
---
# webserver.yaml
kind: ResourceSet
metadata: {name: webserver}
spec:
  endpoints:
    assign: data.configurations
```

| Rule | |
|---|---|
| Data | resolved for each endpoint ([per endpoint](data.md#per-endpoint)); without a `Data` document, the run's `--data` and `--set` |
| Value | a list of document names (`metadata.name`). Missing or `null` assigns nothing; any other value is an error |
| Choice | `names`, `groups` and `selector` choose first; `assign` only leaves endpoints out |
| Key | `data.` and names of letters, digits, `_` and `-`, joined by dots |
| Nothing assigned | a run left with no document is an error |
| Removed | an instance the data no longer assigns, applied before, is destroyed by the next `apply` once everything else succeeds, with its stored [teardown](../../operations/destroying.md) where its target has one. `plan` names it. `apply --keep-unassigned` and `apply --plan` leave it |

## `endpoint.*`

| Name | Value |
|---|---|
| `endpoint.name` | the endpoint's name |
| `endpoint.address` | its address, or its name |
| `endpoint.labels.<key>` | its labels |
| `endpoint.vars.<key>` | its groups' vars, then its own, merged key by key |
| `endpoint.groups` | the names of the groups it is in, in the order written |

A field or var the endpoint lacks is unset: test it with `defined()` or give a default with
`??`. A document without `spec.endpoints` that reads `endpoint.*` is an error. An endpoint's
values are data: placed literally, never evaluated.

## Instances

| | |
|---|---|
| Name | `<document>@<endpoint>`: in plans, reports, `--out` and the state directory. `@` in a written `metadata.name` is refused |
| Labels | the endpoint's labels, with the document's own over them. `-l os=alpine` selects instances by their endpoint |
| State | each instance has its own, so instances never share a tool's state |
| Host | `targetHost: {from: inline, host: <address>, credential: <credential>}` |
| Data | resolved for its endpoint: layer paths read `%{endpoint.*}` and a layer's `when` reads `endpoint.*` ([per endpoint](data.md#per-endpoint)) |

Example: [`examples/language/inventory.yaml`](../../../examples/language/inventory.yaml).
