# Overlays: `extends`

A document with `spec.extends: <name>` is an overlay on the document of that
`metadata.name` in the run ([decision 0106](../../decisions/0106-extends.md)). Meridian
merges the two into one document under the overlay's name before anything else reads
them, so shared declarations, composites, conditions and every target see one plain
document.

```yaml
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  variables:
    port: 80
  targetHost: {from: inline, host: web1}
  resources:
    - id: nginx
      type: package
      params: {name: nginx}
    - id: conf
      type: file
      params: {path: /etc/site.conf, mode: "0644", content: "port ${{ var.port }}"}
    - id: debug
      type: file
      params: {path: /etc/debug, content: "on"}
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web-prod
spec:
  extends: web
  variables:
    port: 443
  targetHost: {from: inline, host: prod1}
  resources:
    - id: conf
      params: {owner: www}
    - id: debug
      remove: true
    - id: certbot
      type: package
      params: {name: certbot}
```

`web-prod` compiles with `port 443`, `conf` with `mode` and `owner`, no `debug`, and
`certbot` after `nginx`. `web` is not compiled on its own.

## How the two merge

| Field | Merge |
|---|---|
| `metadata.name` | the overlay's |
| `metadata.labels` | the base's, with the overlay's added; the overlay's value of a label is used |
| `target`, `targetVersion`, `when` | the overlay's when it gives one, otherwise the base's. An overlay cannot clear the base's |
| `targetHost`, `endpoint` | the overlay's when it gives one, otherwise the base's |
| `parameters`, `functions`, `variables`, `conditions`, `requires` | by name: the overlay's entry replaces the base's of that name, new names are added. A name the base marks `final` is refused |
| `secrets`, `credentials`, `imports`, `outputs` | by `name`, the same way; the base's order is kept, new ones go last. A secret or credential the base marks `final` is refused |
| `settings` | merged key by key, at every depth; a value that is not a mapping replaces |
| `resources` | by `id`, below |

| Overlay's resource entry | Effect |
|---|---|
| an `id` the base has | `params` and `with` merge key by key, at every depth; lists replace. `state`, `when`, `runtimeWhen`, `forEach`, `adopt`, `composite` given replace. `dependsOn` or `notifies` given replace the base's list |
| an `id` the base has, with `remove: true` | the base's resource is dropped. The entry gives only `id` and `remove`; any other field is refused |
| an `id` the base has, with `include` | refused: an `include` is an entry of its own |
| a new `id` | added after the base's resources, in the overlay's order |
| `include` | added, like a new resource |
| a different `type` for an `id` the base has | refused: remove it and add one of another id |

## Rules

| Rule | |
|---|---|
| Where | the base is a document of the run: in the same file, or another file given to the run. An editor finds it in the files of the overlay's directory |
| Kind | the base is of the overlay's kind |
| Chains | an overlay may itself be a base. Each lays over the merged chain below it, at most 16 documents long. A loop is refused, naming it |
| The base | a document that is extended is left out of the run; one that is not is compiled as written. Two overlays may extend one base |
| `final` | a declaration the base, or any base below it, marks `final` cannot be declared again in an overlay |
| A base already applied | making an applied document a base leaves its state and resources: the overlay plans them anew under its own name. Destroy the base first, or give the overlay the base's name in a file of its own |
| `remove` | only in an overlay, for an `id` its base has |
| Files | `file()` and `template()` in the merged document read beside the overlay's file |
| Expressions | an overlay's values are checked as any document's: the roots an expression may read are the same |
| Single file | an overlay and its base work the same in one file as in two |

Example: [`examples/language/extends.yaml`](../../../examples/language/extends.yaml).
