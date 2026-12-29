# `dependsOn`

```yaml
- id: nginx_conf
  type: file
  params: {path: /etc/nginx/nginx.conf, content: "..."}
  dependsOn:
    - resource: nginx_pkg
```

Order only. Data is a [reference](references.md); reacting to change is
[`notifies`](notifies.md).

## Fields

`dependsOn` is a list. Each entry is a mapping:

| Field | Required | Value |
|---|---|---|
| `resource` | yes | the `id` of another resource in the same document, or in the document `document` names |
| `document` | no | the `metadata.name` of another document of the workflow. See [Across documents](#across-documents) |
| `when` | no | a [condition](conditions.md#where-a-when-can-be-written) on the entry itself. False, and the entry is dropped; both resources stay |
| `ifMissing` | no | `error` (the default) or `skip`: what happens when a [`when`](conditions.md#when) removed the resource this entry names. See [`ifMissing`](conditions.md#ifmissing) |

## Rules

| Rule | Checked by | Message |
|---|---|---|
| The resource named must be in the document | `validate` | `resource "a" depends on unknown resource "s2"` |
| A resource cannot depend on itself | `validate` | `resource "a" cannot depend on itself` |
| The dependencies must not form a cycle | `validate` | `dependency cycle among 2 resources: a -> b -> a` |
| An entry naming a resource its `when` removed must say `ifMissing: skip` | `compile` | `resource "conf" depends on "pkg", which its when removed from this run; ...` |
| A `document` entry must name one loaded document other than its own, and a resource it declares | `validate` | `no document named "x" is loaded`, `ResourceSet "web" declares no resource "x"`, `"a" is this document` |
| Documents must not wait on each other | `validate` | `these documents wait on each other, so none of them can be applied first: ...` |

## Across documents

```yaml
- id: app_conf
  type: file
  dependsOn:
    - resource: schema
      document: database
```

The whole document `database` is applied before this one. The entry never reaches either
tool: Meridian orders the two stages, as it does for a `targetHost` or an
[import](outputs-and-hand-offs.md#imports). Order within each document is unchanged.
A run that leaves `database` out (`-l`) applies this document anyway.

## How the order is worked out

Meridian sorts before any plugin sees the document:

1. Each resource as early as its dependencies allow.
2. Ties in written order.

### A worked example

Four resources, written out of order:

```yaml
resources:
  - id: svc
    type: service
    params: {name: nginx}
    dependsOn: [{resource: conf}]
  - id: conf
    type: file
    params: {path: /etc/nginx/nginx.conf, content: "x"}
    dependsOn: [{resource: pkg}]
  - id: motd
    type: file
    params: {path: /etc/motd, content: "hi"}
  - id: pkg
    type: package
    params: {name: nginx}
```

The graph (an arrow reads "must come before"):

```mermaid
flowchart LR
    pkg --> conf --> svc
    motd
```

The sort, step by step:

| Step | Ready (dependencies all placed) | Placed | Why |
|---|---|---|---|
| 1 | `motd`, `pkg` | `motd` | both are ready; `motd` is written first |
| 2 | `pkg` | `pkg` | |
| 3 | `conf` | `conf` | `pkg` is placed, so `conf` is ready |
| 4 | `svc` | `svc` | |

Result: `motd`, `pkg`, `conf`, `svc`, which is the task order on Ansible.

### A cycle

```mermaid
flowchart LR
    a --> b --> a
```

Refused, naming the resources on the cycle:

```
cycle.yaml:8:7: spec.resources[0].dependsOn: dependency cycle among 2 resources: a -> b -> a
```

Every command finds it, before loading a plugin. Every resource counts, whatever its
`when`. Notifies do not form cycles.

## What a dependency becomes

What the plugin writes:

```mermaid
flowchart TD
    D["dependsOn in the document"] --> S["Meridian sorts the resources"]
    S --> F["Tool runs a file top to bottom<br/>ansible, chef"]
    S --> R["Tool orders by declared relationships<br/>puppet, openvox, salt, dsc, terraform, opentofu, vsphere,<br/>pulumi, cloudformation, bicep, arm, podman"]
    S --> O["Tool has its own rules<br/>docker"]
    S --> N["Tool does not order<br/>kubernetes, hyperv"]
    F --> F2["nothing is written:<br/>the resources are emitted in order"]
    R --> R2["the tool's keyword:<br/>require, dependsOn, depends_on, DependsOn, Requires= and After="]
    O --> O2["depends_on between services;<br/>the rest Compose creates first anyway"]
    N --> N2["Meridian orders it: manifests in waves,<br/>Hyper-V steps one by one"]
```

| Tool orders by | Targets | What `dependsOn` becomes |
|---|---|---|
| position in the file | `ansible`, `chef` | nothing written; the resources are emitted in order |
| declared relationships | `puppet`, `openvox`, `salt`, `dsc`, `terraform`, `opentofu`, `vsphere`, `pulumi`, `cloudformation`, `bicep`, `arm`, `podman` | the tool's own keyword |
| its own rules | `docker` | `depends_on` between services |
| nothing: Meridian runs the steps | `hyperv` | the order Meridian makes objects in, and removes them last first |
| the fixed shape of a build | `packer` | the order of the provisioners and the chain of post-processors; a dependency that contradicts the shape is refused |
| the stages of a first boot | `cloud-init` | nothing written; a dependency that points backwards through the stages is refused |
| nothing | `kubernetes` | Meridian applies the manifests in waves and waits for each wave |
| nothing | `nomad` | Meridian registers the jobs one at a time in order and waits for each |
| the kind of each object | `helm` | nothing written where Helm's own install order already agrees; refused where it does not, or with `ordering: releases` one release per wave |

- **File-ordered tools run independent resources in sequence**, with a warning:

  ```
  warning: ansible: resources "motd", "pkg" are independent but will run in sequence; this target flattens the dependency graph and cannot express parallelism
  ```

- **A reference that implies order is not repeated.** On Terraform, OpenTofu, Pulumi,
  CloudFormation and Bicep, `${web_sg.id}` in `web` already orders them. Use `dependsOn`
  for order the tool cannot see, such as an IAM role an instance needs.

## When to use it, and when not

| You want | Use |
|---|---|
| B must not start until A is finished | `dependsOn` |
| B needs a value A produces | a [reference](references.md); the order follows |
| B should be restarted when A changes | [`notifies`](notifies.md) |
| document 2 must run after document 1 | nothing to write: [Infrastructure runs before ResourceSet](how-it-fits-together.md#step-4-documents-become-stages), and a `targetHost` taken from an output makes the wait explicit. Otherwise `dependsOn` with [`document`](#across-documents) |

See [dependencies and notifications](../../concepts/dependencies.md).
