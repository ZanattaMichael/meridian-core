# Hyper-V is planned by Meridian from its own cmdlets

| | |
|---|---|
| Area | Targets |
| Status | **proposed**: issue 394 recommended option A and the architect's answers on it; the shape below was made during the work |
| Made in | the first part of the `hyperv` target (issue 394) |
| Where it shows | [Target: `hyperv`](../targets/hyperv.md) |

## Context

Hyper-V has cmdlets and no plan, state or destroy of its own. Issue 394 weighed the
cmdlets (A), HyperVDsc through `dsc` (B) and the community `taliesins/hyperv` OpenTofu
provider (C).

## The choice

- **The cmdlets, with a plan Meridian builds (A).** The artifact is the desired state
  (`hyperv.json`) and one fixed script (`meridian-hyperv.ps1`). The script reads the host or
  carries out steps; the runner compares and decides the steps. No script text comes from a
  document.
- **Only declared params are compared.** A setting the document leaves out stays as the
  host has it. A new `generation`, disk `type` or `parentPath` is a replace; a smaller disk
  fails the plan; a setting a running machine cannot take stops and restarts it, and the
  plan line says so.
- **Objects are found by exact name.** Hyper-V keeps no record of what Meridian made, so
  `adopt` is converge, and destroy removes what the document declares, last first. A `vhd`
  with neither `sizeBytes` nor `parentPath` is only used: never made, never removed.
- **The target owns host objects; the guest belongs to a later ResourceSet.** `dsc` keeps
  accepting HyperVDsc resources; the docs say to declare a machine in one place.
- **Apply waits for an address** of each machine that should be running and is connected to
  a switch, up to `address-wait` (300 s), then fails it `timed-out`. `waitForAddress: false`
  turns the wait off, and reading that machine's `privateAddress` is then refused at
  compile time. This is the on-premises rule the architect proposed for 394, 395 and 398.
- **The machine type is `virtualMachine`**: a native `vm` would collide with the common
  `vm` (issue 151). Switches and disks keep the cmdlet nouns (`vmSwitch`, `vhd`).
- **A remote host is reached by PowerShell remoting as Meridian's own identity** (`host`
  setting). A credential and `spec.endpoint` wait for the shared on-premises endpoint record
  (0078).

## Alternatives

- HyperVDsc through `dsc` (B). Rejected: `Test` says only "out of step", no outputs, no
  destroy beyond `Ensure = Absent`.
- `taliesins/hyperv` through OpenTofu (C). Kept as an alternative: a true plan and state,
  but one maintainer, and it needs WinRM with a password.
- A native `vm`. Rejected: one namespace per target, and `vm` is the common type.
