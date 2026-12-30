# Composites

A `kind: Composite` document is a named group of resources with parameters, used inside a
document as one resource ([decision 0101](../../decisions/0101-composites.md)). Meridian
expands each instance before anything is sorted or compiled, so a plugin sees only plain
resources and a composite works on every target.

```yaml
apiVersion: meridian/v1
kind: Composite
metadata:
  name: nginx_site
spec:
  parameters:
    name: {type: string}
    port: {type: integer, default: 80}
    root: {type: string, default: "/srv/${{ param.name }}"}
  resources:
    - id: root
      type: file
      state: directory
      params: {path: "${{ param.root }}"}
    - id: vhost
      type: file
      params:
        path: /etc/nginx/sites-enabled/${{ param.name }}.conf
        content: "listen ${{ param.port }}; root ${root.path};"
      dependsOn: [{resource: root}]
```

```yaml
  resources:
    - id: shop
      composite: nginx_site
      with: {name: shop, port: 8443}
      notifies: [{resource: nginx_svc, action: reload}]
    - id: site_${{ each.key }}
      forEach: data.sites
      composite: nginx_site
      with: ${{ each.value }}
```

| `spec` field | Value |
|---|---|
| `parameters` | as a document's: [parameters](parameters.md). An instance gives them in `with`. `sensitive` ones may be given there, from a secret |
| `functions` | its own [functions](expressions.md#the-documents-own-functions) |
| `resources` | resources as in a document, `forEach`, `when` and instances of other composites included |
| `targets` | the targets it can be used with. Left out, any |

## Using one

| Rule | |
|---|---|
| Names | a composite's resource `root` in the instance `shop` is `shop_root`, in plans, errors and the tool's files. A `${root.path}` inside the composite follows the name |
| `with` | a mapping of the composite's parameters, or one expression that gives one, read in the document's scope. A name the composite does not declare is an error |
| `dependsOn` on the instance | goes on every one of its resources |
| `notifies` on the instance | goes on every one of its resources: a change in any fires it |
| `dependsOn: [{resource: shop}]` | waits for every resource of `shop`. One is named as `shop_root` |
| notifying an instance | refused: notify one of its resources |
| `when`, `forEach` on the instance | apply to the whole of it |
| `type`, `params`, `state`, `adopt`, `runtimeWhen` on the instance | refused: they belong on the composite's resources |
| Files | `file()` and `template()` in a composite read beside the composite's file |
| Where | a `Composite` document among the run's files, or beside the documents in the same file. An editor reads those of the file's directory |
| From a module | `composite: acme/web::site` names the composite `site` in the `composites/` of the pinned module `acme/web`. See [what a module ships](../modules.md#composites-and-functions-a-module-ships) |

## Sealed

A composite reads only its parameters, its own functions, `meridian` and `each`. It never
reads the document's `data`, `var`, `cond` or `secret`, so it means the same wherever it is
used; `validate` refuses a read of one.

## Limits

| Limit | |
|---|---|
| Nesting | composites inside one another, at most 16 deep. One that uses itself, directly or through others, is refused by `validate`, naming the circle |
| Size | a document expands to at most 50,000 resources through `forEach` and composites together |
| Ids | an expanded id is at most 128 characters; two that come out the same are the duplicate-id error |

Example: [`examples/language/composites.yaml`](../../../examples/language/composites.yaml).
