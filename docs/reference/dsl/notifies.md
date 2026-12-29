# `notifies`

```yaml
- id: nginx_conf
  type: file
  params: {path: /etc/nginx/nginx.conf, content: "..."}
  notifies:
    - resource: nginx_svc
      action: restart
```

When the notifier changes, the action runs on the notified resource. Otherwise nothing
runs. It sets no order ([`dependsOn`](dependson.md)) and carries no data
([references](references.md)).

## Fields

`notifies` is a list. Each entry is a mapping:

| Field | Required | Value |
|---|---|---|
| `resource` | yes | the `id` of the resource to act on, in the same document, or in the document `document` names |
| `document` | no | the `metadata.name` of another document of the workflow. See [Across documents](#across-documents) |
| `action` | yes | what to do to it. One word, from the list the target accepts for that type of resource |
| `on` | no | `changed`, the default and only value. Any other is refused by `validate` (`unknown event "always" (expected "changed", ...)`) |
| `when` | no | a [condition](conditions.md#where-a-when-can-be-written) on the notify itself. False, and the entry is dropped; both resources stay |
| `ifMissing` | no | `error` (the default) or `skip`: what happens when a [`when`](conditions.md#when) removed the notified resource. See [`ifMissing`](conditions.md#ifmissing) |

The resource that carries `notifies` is the **notifier**. The one it names is
the **notified** resource.

## Rules

| Rule | Checked by | Message |
|---|---|---|
| The resource named must be in the document | `validate` | `resource "a" notifies unknown resource "b"` |
| A `document` entry must name one loaded document other than its own, and a resource it declares | `validate` | `no document named "x" is loaded`, `ResourceSet "web" declares no resource "x"` |
| A resource cannot notify itself | `validate` | `resource "a" cannot notify itself` |
| `action` must be given | `validate` | `missing required field` |
| The target must be able to perform that action on that type of resource | `compile` | `[unsupported-action]`, with the reason |

A notify is not part of the sort:

- Two resources may notify each other.
- A notify does not order the two; use `dependsOn`. (Puppet orders a notifier first by
  itself. Ansible handlers and delayed Chef notifications run at the end.)

```mermaid
flowchart LR
    pkg["nginx_pkg"] -->|"dependsOn: order"| conf["nginx_conf"]
    pkg -->|"dependsOn: order"| svc["nginx_svc"]
    conf -.->|"notifies: restart, only if conf changed"| svc
```

## Across documents

```yaml
# kind: Infrastructure, metadata.name: vault, target: bicep
- id: tls_cert
  type: Microsoft.KeyVault/vaults/secrets
  notifies:
    - resource: nginx_svc
      document: web-hosts
      action: restart
```

When `tls_cert` changes, Meridian runs `restart` on `nginx_svc` of `web-hosts` after that
document's stage applies. No tool sees the entry.

| What | Behaviour |
|---|---|
| Order | the notified document is applied after the notifier's. A notify on a document the notifier already waits on is a cycle, refused by `validate` |
| Who runs the action | the notified document's target, as a [Meridian-run notify](../../concepts/dependencies.md#meridian-run-notifies). A target that cannot run that action on that type refuses at `compile`: `web-hosts/... notifies nginx_svc (service) with "restart" from another document, and target "ansible" cannot run that action itself` |
| Plan | the notified stage lists `would restart nginx_svc (vault/tls_cert changes)`; `may` when the notifier's tool cannot preview |
| Apply | the action is recorded as pending on the notified stage, then run after that stage applies, even when the stage changed nothing |
| Notified document left out (`-l`) | a warning; the action stays pending and runs at that document's next apply. A document never applied keeps nothing |
| Notified resource removed by its `when` | a warning; the action is not run |

Example: [`notify-across-documents.yaml`](../../../examples/language/notify-across-documents.yaml),
a Key Vault secret that restarts a web app deployed by another document.

Which targets can run an action this way: the Meridian-run rows of
[Actions, by target](#actions-by-target). Configuration management and container targets
follow ([issue 262](https://github.com/ZanattaMichael/meridian-core/issues/262)).

## Native and synthetic

```mermaid
flowchart TD
    N["a notify in the document"] --> Q{"Does the tool have its own way<br/>to react to a change?"}
    Q -->|yes| NAT["native<br/>the tool's mechanism is written"]
    Q -->|no| Q2{"Can a real reaction be built<br/>from something the tool has?"}
    Q2 -->|yes| SYN["synthetic<br/>built, visible in the tool's output,<br/>and the compile warns"]
    Q2 -->|no| REF["refused<br/>the document does not compile"]
```

**Native** means the tool has the mechanism: Ansible's handlers, Puppet's
`notify`, Chef's `notifies`, the DSC runner's `notify`, Compose's `depends_on`
with `restart: true`.

**Synthetic** means the plugin builds it from something else. The compile warns:

```
warning: kubernetes: web: restarts by rolling its pods whenever the content of "web_config" changes; the trigger is the annotation meridian.dev/restart-on-web-config on its pod template
```

**Refused** otherwise:

```
cfn.yaml:9:18: cloudformation: resource "a" [unsupported-action]: notifies resource "b" with action "restart", which this target cannot express: CloudFormation has no way to act on one resource because another changed
```

## Actions, by target

A target accepts only actions its tool can perform on that type.

| Target | Kind | Notified resource | Actions |
|---|---|---|---|
| `ansible` | native | `service` | `restart`, `reload`, `start`, `stop` |
| | | `exec` | `run` |
| `chef` | native | `service` | `restart`, `reload`, `start`, `stop` |
| | | `exec` | `run` |
| `puppet`, `openvox` | native | `service` | `restart` (or `refresh`) |
| | | `exec` | `run` |
| `salt` | native | `service` | `restart`, `reload`, `start`, `stop` |
| | | `exec` | `run` |
| `dsc` | native | any DSC resource | `refresh` |
| `cloud-init` | synthetic | `service` | `start`, `stop`, `restart`, `reload` |
| | | `exec` | `run` |
| `docker` | native from a service, synthetic from a config, secret, network or volume | `service` | `restart` |
| `podman` | native | a unit | `restart` |
| `kubernetes`, `helm` | synthetic | a Deployment, StatefulSet or DaemonSet | `restart` |
| `terraform`, `opentofu`, `vsphere` | synthetic | a managed resource | `replace` |
| `pulumi` | synthetic | a resource | `replace` |
| `cloudformation`, `pulumi` | [Meridian-run](../../concepts/dependencies.md#meridian-run-notifies) | an EC2 instance, ECS service or Lambda function | `restart`, `start`, `stop`; `redeploy`; `run` |
| `bicep`, `arm` | Meridian-run | a web app, VM or container group | `restart`, `start`, `stop` and others ([bicep](../../targets/bicep.md#notifications)) |
| `nomad` | [Meridian-run](../../concepts/dependencies.md#meridian-run-notifies) | a job | `restart` |
| `packer`, `hyperv` | refused | | |

An action is never substituted. `reload` on Puppet is refused:

```
puppet: resource "nginx_conf" [unsupported-action]: notifies resource "nginx_svc" with action "reload", which this target cannot express: Puppet's refresh restarts a service; it takes no argument and cannot be told to reload instead. ...
```

**The notified type matters.** A package cannot be restarted:

```
na.yaml:12:7: ansible: resource "b" [unsupported-action]: resource type "package" cannot be notified on this target, got action "restart"
```

## What a notify becomes

Ansible: a handler named after the action and resource, run once at the end of the play
if a notifier changed:

```yaml
tasks:
  - name: nginx_conf
    ansible.builtin.copy: {...}
    notify:
      - reload nginx_svc
handlers:
  - name: reload nginx_svc
    ansible.builtin.service:
      name: nginx
      state: reloaded
```

Kubernetes: a checksum of the notifier in an annotation on the workload's pod template, so
a change rolls the pods:

```yaml
spec:
  template:
    metadata:
      annotations:
        meridian.dev/restart-on-web-config: 3e7aa8895791e35c
```

Terraform: `replace_triggered_by`, which replaces the resource. The only action is
`replace`.

Each target page shows its form.

## When to use it

| You want | Use |
|---|---|
| a service picks up a changed configuration file | `notifies` with `restart` or `reload` |
| a command runs when something changed | `notifies` an `exec` with `run` |
| pods roll when a ConfigMap changes | `notifies` the workload with `restart` |
| B simply runs after A, every time | [`dependsOn`](dependson.md) |

See the [capability matrix](../capability-matrix.md) and
[dependencies and notifications](../../concepts/dependencies.md).
