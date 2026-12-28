# An on-premises endpoint is a kind per vendor, with a server

| | |
|---|---|
| Area | Language |
| Status | **proposed**: from the architect answer on issue 393 (2026-12-27); built for vSphere in the work on issue 393 |
| Made in | the work on the `vsphere` target (issue 393) |
| Where it shows | [Credentials: on-premises endpoints](../reference/dsl/credentials.md#reaching-an-on-premises-endpoint), [Target: `vsphere`](../targets/vsphere.md) |

## Context

`spec.endpoint` took `cloud` and `cluster` only, each located by its credential. A vCenter or a
Hyper-V host is located by an address, and its login is a user and a password or a
certificate. Issues 393 to 398 ask for vSphere, Hyper-V, Proxmox, ESXi, libvirt and
VirtualBox.

## The choice

- **One target per vendor.** Where a plan-capable provider exists, the target compiles through
  the `opentofu` stages and runs `tofu` (`vsphere`); where none does, it has its own runner
  (Hyper-V, decision 0077).
- **One endpoint type per vendor**: `vcenter`, `hyperv`, and later `esxi`, `proxmox`,
  `libvirt`. Each lists the existing credential types that reach it:

  | `endpoint.type` | Credential types |
  |---|---|
  | `vcenter` | `usernamePassword` (with `allowPassword: true`) |
  | `hyperv` | `usernamePassword`, `certificate` |

- **`endpoint.server`** names the address: a host name or an IP address, optionally `:port`,
  no scheme, never interpolated. Required for an on-premises type, refused for `cloud` and
  `cluster`.
- **Capability `onprem_credentials`.** A target that takes an on-premises endpoint says so; the
  host refuses the document for any other. The server reaches the emitter in
  `ResourceGraph.endpoint`; the emitter refuses an endpoint type its tool does not reach.
- **Handover as decision 0029.** The credential reaches the tool in its own environment
  (`VSPHERE_USER`, `VSPHERE_PASSWORD`); the server, which is not secret, is compiled where the
  tool reads it (`vsphere_server`).

## Alternatives

- One `onprem` credential type with per-vendor fields. Rejected: it re-creates
  `usernamePassword`, `token` and `certificate`, and its refusals cannot name the vendor.
- `vsphere_*` types and a credential on `opentofu`/`terraform` only. Rejected: Hyper-V and
  VirtualBox have no plan-capable provider, and the issues ask for a target, a page and a logo.
- The tool's environment only. Rejected: the document could not name its own credential.
