# Repeating resources and templates

`forEach` repeats a resource once per item. `file()` reads text from beside the document.
`template()` renders a file with `${{ }}` and `for` and `if` blocks ([decision 0098](../../decisions/0098-foreach-and-file-templates.md)).

| Way | Write |
|---|---|
| **One file** | `forEach` with interpolations in place: `content: "${{ each.value.motd }}"` |
| **A repository** | `forEach` with `template('templates/vhost.conf.tmpl', {...})`, the `.tmpl` files beside the document |

## `forEach`

```yaml
resources:
  - id: vhost_${{ each.key }}
    type: file
    forEach: data.sites
    when: each.value.enabled ?? true
    params:
      path: /etc/nginx/sites-enabled/${{ each.key }}.conf
      content: "${{ template('templates/vhost.conf.tmpl', {name: each.key, site: each.value}) }}"
    notifies:
      - {resource: nginx_svc, action: reload}
```

| Over | `each.key` | `each.value` | `each.index` |
|---|---|---|---|
| a mapping | the key | the value | 0, 1, ... in key order |
| a list | the index as text | the item | 0, 1, ... |
| `null` | nothing is repeated | | |

| Rule | |
|---|---|
| `forEach` | an expression, written bare. Reads `data`, `param`, `var`, `cond`, `meridian`; not `secret`, not `each` |
| `id` | must read `each`, and give a different id for every item. Two items with one id, or an item with the id of another resource, are an error naming the items. A placed id is letters, digits, `_`, `-` and `.`, starting with a letter or digit, at most 128 long |
| items | 10,000 at most |
| `when` | decided per item, with `each`. A false one leaves that item out |
| everything else | may read `each`: `state`, `adopt`, `params` |
| `dependsOn`, `notifies` | name one repeated resource by the id it gets: `resource: vhost_shop` |

An `id` with `${{ }}` is refused outside a `forEach`.

## `include`

An entry with `include` places the resources an expression builds, usually a call of one
of the document's [functions](expressions.md#the-documents-own-functions)
([decision 0102](../../decisions/0102-include.md)).

```yaml
spec:
  functions:
    port_files:
      args: [ports]
      result: >-
        map(ports, 'p', {
          id: format('port_%d', p),
          type: 'file',
          params: {path: format('/etc/ports/%d', p), content: 'open'},
          dependsOn: ['ports_dir']
        })
  resources:
    - id: ports_dir
      type: file
      state: directory
      params: {path: /etc/ports}
    - include: port_files(data.ports)
```

| Rule | |
|---|---|
| `include` | an expression, written bare, giving a list of resources or `null`. Reads what `forEach` reads; not `secret`. The entry has no other field |
| a resource it gives | a mapping of `id`, `type`, `state`, `params`, `dependsOn` and `notifies`. `dependsOn` is a list of ids, or of `{resource}`; `notifies` a list of `{resource, action, on}`. `id` and `type` are required |
| refused in it | `when`, `forEach`, `runtimeWhen`, `adopt`, `composite`: expressions and the tool's own code |
| values | placed literally, as a placed value is: text in them is never an interpolation, a `${id.attr}` reference or an expression of the tool's |
| ids | a placed id, as for `forEach`. One that another resource has is an error |
| order | the resources take the entry's place |
| edges | written resources may depend on, and notify, the ids it gives |
| in a composite | allowed. Its resources are named `<instance>_<id>`, as the composite's others |
| items | 10,000 at most per `include` |

| You want | Use |
|---|---|
| the same resources with different values | a [composite](composites.md) |
| one resource repeated per item | `forEach` |
| resources whose number and shape are computed | a function with `include` |

## `file()`

```yaml
content: ${{ file('templates/motd.txt') }}
```

The file's text, as written. Nothing in it is placed.

## `template()`

```yaml
content: "${{ template('templates/vhost.conf.tmpl', {name: each.key, site: each.value}) }}"
```

```
server {
    server_name ${{ name }};
    ${{ for port in site.ports }}
    listen ${{ port }};
    ${{ end }}
    ${{ if site.tls ?? false }}
    ssl_certificate /etc/ssl/${{ name }}.pem;
    ${{ else }}
    # plain http
    ${{ end }}
}
```

| In a template | |
|---|---|
| `${{ expr }}` | placed as text, as in a value. A list or mapping is an error: use `join` or `toJson` |
| `${{ for x in expr }}` ... `${{ end }}` | the lines between, once per item. Over a mapping, `x.key` and `x.value` |
| `${{ if cond }}` ... `${{ else }}` ... `${{ end }}` | the lines of the branch the condition picks; `else` is optional |
| names | each key of `vars`, the loop names, and what the document reads: `data`, `var`, `cond`, `meridian` |
| a block tag | must be alone on its line; the line leaves nothing behind |
| `template()` inside a template | allowed, 8 deep at most |

The rendered text is placed as a value: it is [literal](interpolation.md#values-from-data-are-literal),
so `${...}` and a tool's own `{{ }}` in it reach the tool as text.

## Paths

| Rule | |
|---|---|
| relative | to the directory of the document's file |
| `..`, an absolute path | refused |
| a link to outside that directory | refused |
| size | 1 MiB at most, UTF-8 text; a template renders 16 MiB at most |

```
site.yaml:12:7: spec.resources[1].params.content: resource "f": in ${{ file('../secret.txt') }}: file("../secret.txt"): the path is relative to the document's directory and may not leave it (no absolute path, no ..)
open.tmpl:1: this block has no end
```

See [`examples/templates`](../../../examples/templates/sites.yaml).
