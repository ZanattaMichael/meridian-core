# Target: `vsphere`

<img src="../branding/logos/meridian-vsphere.svg" width="72" alt="Meridian vSphere plugin logo">

Compiles an Infrastructure document for VMware vSphere and runs it with `tofu`, through the
[hashicorp/vsphere provider](https://registry.terraform.io/providers/hashicorp/vsphere/latest/docs).
It is the [`opentofu`](opentofu.md) target with vSphere's types, its endpoint and its login.

> **Experimental.** Not yet tested against a real vCenter: its tests run against vcsim, VMware's
> vCenter simulator, only. Every compile warns so. Review the plan before you apply it.

## What it does and does not support

| | |
|---|---|
| Resource types | The provider's own, without `vsphere_`: `virtual_machine`, `folder`, `tag`, `distributed_virtual_switch`, `content_library_item`, ...; `data.<type>` (`data.datacenter`); and `provider`, `variable`, `local`, `module`, `backend`, `encryption` as on `opentofu` |
| Common types (`vm`, `network`, `disk`, ...) | Not yet. Refused (issue 151) |
| Endpoint | `vcenter`, with `server`. See [Where it is applied](#where-it-is-applied) |
| Credential | `usernamePassword` with `allowPassword: true`, or `from: ambient` |
| `dependsOn`, outputs, secrets, `adopt`, plan, destroy | As [`opentofu`](opentofu.md) |
| `notifies` | Synthetic: `replace` only, as `opentofu` |
| `runtimeWhen` | No. Refused |
| Compiles to | `main.tofu.json` |
| Runs | `tofu`, version 1.8 or later, set by `MERIDIAN_TOFU` and `MERIDIAN_TOFU_ARGS` as on `opentofu` |
| Plugin binary | `meridian-target-vsphere` |
| Import | No |

## A first document

`examples/vsphere/lab-web.yaml` clones a template into a folder of its own:

```yaml
apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: lab-web
spec:
  target: vsphere
  secrets:
    - name: vcenter_password
      from: keyring
      key: meridian:vcenter
  credentials:
    - name: vcenter
      type: usernamePassword
      user: meridian
      password: ${{ secret.vcenter_password }}
      allowPassword: true
      domain: vsphere.local
  endpoint:
    type: vcenter
    server: vcenter.lab.example
    credential: vcenter
  resources:
    - id: dc
      type: data.datacenter
      params:
        name: lab
    # ... cluster, datastore, network and template data sources
    - id: web
      type: virtual_machine
      params:
        name: web-01
        resource_pool_id: ${cluster.resource_pool_id}
        datastore_id: ${datastore.id}
        num_cpus: 2
        memory: 4096
        guest_id: ${template.guest_id}
        network_interface:
          - network_id: ${network.id}
        disk:
          - label: disk0
            size: 40
        clone:
          - template_uuid: ${template.id}
  outputs:
    - name: web_address
      value: ${web.default_ip_address}
```

`virtual_machine` becomes `vsphere_virtual_machine.web`; `${dc.id}` becomes
`${data.vsphere_datacenter.dc.id}`.

## Where it is applied

`spec.endpoint` of type `vcenter` ([decision 0078](../decisions/0078-an-on-premises-endpoint-is-a-kind-per-vendor-with-a-server.md)):

| What | Where it goes |
|---|---|
| `server` | the provider's `vsphere_server`, in `main.tofu.json` |
| the credential's `user` (`user@domain` when `domain` is given and the user has no `@` or `\`) | `VSPHERE_USER`, in `tofu`'s environment |
| the credential's `password` | `VSPHERE_PASSWORD`, in `tofu`'s environment, from protected memory |

The provider logs in with a password only, so the credential needs `allowPassword: true`
([decision 0047](../decisions/0047-credentials-come-from-providers-and-passwords-only-on-request.md));
the plan line and a warning name it. Nothing of the login is written to a file or a command line.

- **No endpoint**: the provider reads `VSPHERE_SERVER`, `VSPHERE_USER` and `VSPHERE_PASSWORD`
  from the environment Meridian runs in.
- **`from: ambient`**: the server is compiled; the login is the environment's.
- **A provider of your own**: declare `type: provider` with id (or `name`) `vsphere` to set
  `version`, `allow_unverified_ssl` or an `alias`. The server is added to it;
  a `vsphere_server` that differs from `endpoint.server` is refused.

Without a provider of its own, the document gets one with id `vsphere_provider` and source
`hashicorp/vsphere`.

## Refused

| What | Rule | Message |
|---|---|---|
| A type with the prefix | `unsupported-resource-type` | `a type on target "vsphere" is written without the provider's prefix: folder, not vsphere_folder` |
| A common type | `unsupported-resource-type` | `the common type "vm" is not mapped to vSphere yet (issue 151)` |
| Another endpoint type | `unsupported-credential` | `target "vsphere" is applied to a vCenter Server (spec.endpoint.type: vcenter), not a cloud` |
| A credential of another type | `unsupported-credential` | `the hashicorp/vsphere provider logs in to a vCenter with a user and a password, as a usernamePassword credential, not aws` |
| A provider `vsphere_server` that differs from the endpoint | `invalid-param` | `vsphere_server is spec.endpoint.server (...) on target "vsphere"` |

## Testing

- `cargo test -p meridian-target-vsphere`: compile golden files and the login handover,
  against a stand-in `tofu`.
- `.github/workflows/vsphere.yml`: plan, apply, outputs and destroy against
  [vcsim](https://github.com/vmware/govmomi/tree/main/vcsim), the vCenter simulator, with
  `MERIDIAN_TEST_VCSIM=1`. vcsim boots no guest, so it proves the API calls, not the machines.
  It skips draft pull requests.
- A real vCenter (`MERIDIAN_TEST_REAL_VSPHERE`) waits on lab hardware.
