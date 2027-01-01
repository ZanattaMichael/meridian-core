# A repository as a document

This guide builds one implementation, a web server with its sites, in a directory:
data in layers, shared functions, a composite and a document whose parameters come
from the data. Every step compiles. The finished repository is
[`examples/data/repository`](../../examples/data/repository/data.yaml); the same
implementation in one file is
[`examples/data/repository-in-one-file.yaml`](../../examples/data/repository-in-one-file.yaml).
Both compile to the same playbook.

<p align="center"><img src="../graphics/meridian-layered-config.svg" alt="Layered configuration: a Data document's layers merge per key into data; parameters are looked up in it; Definitions, composites and extends overlays make one document per configuration; each target gets literal values" width="100%"></p>

```
repository/
  data.yaml                  kind: Data: the layers and how each key merges
  definitions.yaml           kind: Definitions: functions every document reads
  composites.yaml            kind: Composite: one site
  webserver.yaml             kind: ResourceSet: the configuration
  data/common.yaml
  data/environment/dev.yaml
  data/environment/prod.yaml
  data/role/monitored.yaml
```

## 1. The document

Start with the configuration and its parameters. Each has a default, so it compiles alone.

```yaml
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: webserver
spec:
  target: ansible
  parameters:
    port: {type: integer, default: 80, min: 1, max: 65535}
    tls: {type: bool, default: false}
  targetHost: {from: inline, host: web1.example.internal}
  resources:
    - id: tls_conf
      type: file
      when: param.tls
      params: {path: /etc/nginx/conf.d/tls.conf, content: "ssl_protocols TLSv1.2 TLSv1.3;\n"}
```

```
meridian compile repository --out out
```

Reference: [parameters](../reference/dsl/parameters.md).

## 2. The layers

A `Data` document lists the layers, least specific first, and how each key merges.
`%{env}` is filled from `--set env=...`; a glob reads every role file in name order.

```yaml
apiVersion: meridian/v1
kind: Data
metadata:
  name: shop
spec:
  layers:
    - name: common
      path: data/common.yaml
    - name: environment
      path: data/environment/%{env}.yaml
    - name: roles
      paths: data/role/*.yaml
      optional: true
  merge:
    keys:
      packages: {strategy: append, unique: true}
      webserver: {strategy: deep}
```

```yaml
# data/common.yaml
domain: example.internal
packages: [nginx, curl]
sites: [shop]
# data/environment/prod.yaml
domain: example.com
sites: [shop, admin]
webserver: {port: 443, tls: true}
# data/role/monitored.yaml
packages: [node-exporter]
```

```
$ meridian explain data.packages repository --set env=prod
data.packages = ["nginx","curl","node-exporter"]    merge: append, unique
  common  data/common.yaml          ["nginx","curl"]
  roles   data/role/monitored.yaml  ["node-exporter"]
```

Reference: [layered data](../reference/dsl/data.md).

## 3. Parameters from the data

`data.webserver` holds the parameters of the document named `webserver`. With
`--set env=prod` the document gets `port: 443` and `tls: true` with nothing written in it.
`--param port=9443` still wins.

Reference: [giving values](../reference/dsl/parameters.md#giving-values).

## 4. Repeats from the data

```yaml
    - id: pkg_${{ each.value }}
      type: package
      forEach: data.packages
      params: {name: "${{ each.value }}"}
```

Reference: [repeating resources](../reference/dsl/templates.md).

## 5. Shared functions

A `Definitions` document in the directory is read into every document of the run.

```yaml
apiVersion: meridian/v1
kind: Definitions
metadata:
  name: shop
spec:
  functions:
    fqdn:
      args: [host]
      result: "host + '.' + data.domain"
```

`targetHost.host: ${{ fqdn('web1') }}` is `web1.example.com` in production.

Reference: [shared declarations](../reference/dsl/definitions.md).

## 6. A composite per site

A `Composite` groups the resources of one site. The document uses it once per entry of
`data.sites`:

```yaml
    - id: site_${{ each.value }}
      composite: nginx_site
      forEach: data.sites
      with: {name: "${{ each.value }}", port: "${{ param.port }}"}
```

Production compiles `site_shop_root`, `site_shop_vhost`, `site_admin_root` and
`site_admin_vhost`.

Reference: [composites](../reference/dsl/composites.md).

## 7. Test it

```
cd examples/data && meridian test
```

[`tests/repository.test.yaml`](../../examples/data/tests/repository.test.yaml) checks
production and development, and that a value set on the command line wins.
[`tests/repository-in-one-file.test.yaml`](../../examples/data/tests/repository-in-one-file.test.yaml)
checks the single file against the same playbook.

## One file

The single file holds the same documents, separated by `---`, with the layers as
`values` and a `when` on each environment's layer:

```yaml
    - name: prod
      when: input.env == 'prod'
      values:
        domain: example.com
        sites: [shop, admin]
        webserver: {port: 443, tls: true}
```

## A structural difference

When an environment needs other resources, not other values, write an overlay with
[`extends`](../reference/dsl/extends.md). Example:
[`examples/language/extends.yaml`](../../examples/language/extends.yaml).

## Many hosts

To run the repository on several hosts, each with its own data:

1. List the hosts in a [`kind: Inventory`](../reference/dsl/inventory.md), with labels.
2. Give the document `spec.endpoints`. Each host gets an instance, `webserver@web01`.
3. Name layers by the host: `path: data/node/%{endpoint.name}.yaml`,
   `when: endpoint.labels.os == 'debian'` ([per endpoint](../reference/dsl/data.md#per-endpoint)).
4. To let each host's data choose what runs, list document names in the data
   (`configurations: [monitoring]`) and give those documents
   `spec.endpoints.assign: data.configurations` ([assign](../reference/dsl/inventory.md#assign)).
5. Check one host with `meridian explain data.nginx . --endpoint web01`.

Example: [`examples/data/per-endpoint/`](../../examples/data/per-endpoint/).
