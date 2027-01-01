# Target: `hyperv`

<img src="../branding/logos/meridian-hyperv.svg" width="72" alt="Meridian Hyper-V plugin logo">

Compiles an Infrastructure document into the desired state of a
[Hyper-V](https://learn.microsoft.com/windows-server/virtualization/hyper-v/hyper-v-overview)
host, and plans and applies it with Hyper-V's own PowerShell cmdlets. Hyper-V
has no plan of its own: Meridian reads the host and builds one
([decision 0077](../decisions/0077-hyper-v-is-planned-by-meridian-from-its-own-cmdlets.md)).

> **Experimental.** Not yet tested on a real Hyper-V host: its tests run the script against
> stand-in Hyper-V cmdlets only. Every compile warns so. Review the plan before you apply it.

## What it does and does not support

| | |
|---|---|
| Resource types | `vmSwitch`, `vhd`, `virtualMachine`, `vmNetworkAdapter`, `vmCheckpoint` ([below](#resource-types)). The common `vm` is refused: a native `vm` would collide with it |
| Document kind | `Infrastructure` |
| Owns | Objects on the Hyper-V host. What runs inside a guest belongs to a later ResourceSet (`dsc`, `ansible`, ...) |
| `dependsOn` | Yes. A reference (`switch: ${lan}`) orders too |
| `notifies` | No. Refused: Hyper-V has no way to react to a change |
| `runtimeWhen` | No. Refused |
| `adopt` | Converge: an object is found by its name, so one that exists is made what the document says |
| `state: absent` | Yes: the object is removed. An absent object takes only what finds it: its name (`path` for a `vhd`), and `vm` with `name` for an adapter or a checkpoint |
| Plan | Yes, built by Meridian: the script reads each object, and only the params the document sets are compared |
| Apply | Yes, then waits for each running machine's address ([below](#waiting-for-an-address)) |
| Destroy | Yes, last first: a checkpoint, then an adapter, then its machine. A `vhd` the document only uses is never removed |
| Outputs | `${id.id}` (switch, machine, adapter, checkpoint), `${id.privateAddress}` (machine), `${id.path}` (disk) |
| Credentials, `spec.endpoint` | Not yet: refused. A remote host is reached as the identity Meridian runs as ([below](#reaching-the-host)) |
| Secrets | No |
| Compiles to | `hyperv.json` (the desired state) and `meridian-hyperv.ps1` (the same script for every document) |
| Needs | PowerShell 7 (`pwsh`) and the Hyper-V PowerShell module, on the host or on a machine that reaches it by PowerShell remoting |
| Binary | `meridian-target-hyperv` |
| Tested against | The script under real PowerShell 7.6 with Hyper-V's cmdlets mocked. Not yet against a real Hyper-V host: that needs a self-hosted Windows Server runner |

## A first document

[`examples/hyperv/lab-web.yaml`](../../examples/hyperv/lab-web.yaml): an
internal switch, a differencing disk on a prepared template, a machine
booting from it, a second adapter and a checkpoint taken once it is made.

```yaml
apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: lab-web
spec:
  target: hyperv
  resources:
    - id: lan
      type: vmSwitch
      params:
        name: lab-lan
    - id: template
      type: vhd
      params:
        path: D:\Templates\ubuntu-24.04.vhdx
    - id: disk
      type: vhd
      params:
        path: D:\VMs\web-01.vhdx
        parentPath: ${template}
    - id: web
      type: virtualMachine
      params:
        name: web-01
        processorCount: 2
        memoryStartupBytes: 4GB
        secureBoot: false
        vhd: ${disk}
        switch: ${lan}
    - id: mgmt
      type: vmNetworkAdapter
      params:
        vm: ${web}
        name: mgmt
        switch: ${lan}
    - id: baseline
      type: vmCheckpoint
      params:
        vm: ${web}
        name: baseline
  outputs:
    - name: web_address
      value: ${web.privateAddress}
```

The template is a prepared image, so the plan below reads it rather than
making it (`$ meridian plan`, against a host that has it):

```
lab-web (Infrastructure, target hyperv)
  + create lan: New-VMSwitch lab-lan
  + create disk: New-VHD D:\VMs\web-01.vhdx
  + create web: New-VM web-01
  + create mgmt: Add-VMNetworkAdapter web-01/mgmt
  + create baseline: Checkpoint-VM web-01/baseline
  5 changes to make
```

A later ResourceSet configures the guest with `targetHost: {from: infrastructure,
ref: lab-web, output: web_address}` ([hand-offs](../reference/dsl/outputs-and-hand-offs.md#targethost)).

## Resource types

Params are the cmdlets' own parameter names. A size is bytes or text such as
`40GB`, read as PowerShell reads it (1 KB = 1024 bytes). A reference to
another object is its id alone: `${lan}`.

### `vmSwitch`

| Param | Value |
|---|---|
| `name` | The switch's name. The id unless given |
| `switchType` | `Internal` (default), `Private` or `External` |
| `netAdapterName` | The host adapter an `External` switch is bound to. Required for, and only for, `External` |
| `allowManagementOS` | `External` only: whether the host keeps a connection through it |
| `notes` | Text Hyper-V keeps with it |

### `vhd`

| Param | Value |
|---|---|
| `path` | Required. The full path of a `.vhdx` or `.vhd` file on the host |
| `sizeBytes` | The size. Grows with `Resize-VHD`; a smaller size fails the plan, because shrinking loses data |
| `parentPath` | The parent of a differencing disk: a path or `${template}` |
| `type` | `Dynamic` (default), `Fixed`, or `Differencing` (default with `parentPath`). A new type or parent replaces the disk |

A `vhd` with `sizeBytes` or `parentPath` is made by Meridian. One with neither
is only used: the plan fails if it is not there, and destroy leaves it.

### `virtualMachine`

| Param | Value |
|---|---|
| `name` | The machine's name. The id unless given |
| `generation` | `2` (default) or `1`. A new generation replaces the machine |
| `processorCount`, `memoryStartupBytes`, `dynamicMemory` | As `Set-VM`. `memoryStartupBytes` is `1GB` unless given |
| `secureBoot` | Generation 2 only. As `Set-VMFirmware -EnableSecureBoot` |
| `vhd` | The disk it boots from: a path or `${disk}`. Attached when the machine is made, added when changed |
| `switch` | The switch its first network adapter is connected to: a name or `${lan}` |
| `path` | Where Hyper-V keeps its configuration. Read only when the machine is made |
| `notes` | Text Hyper-V keeps with it |
| `running` | `true` (default) or `false` |
| `waitForAddress` | `true` (default) or `false`. See [below](#waiting-for-an-address) |

`processorCount`, `memoryStartupBytes`, `dynamicMemory` and `secureBoot` can
only change while the machine is off: a running machine is stopped
(`Stop-VM`), changed and started again, and the plan line says so.

### `vmNetworkAdapter`

An adapter on a machine, found by the machine's name and its own. A machine
made by this document has one adapter already: its `switch` connects that one,
and each `vmNetworkAdapter` adds another.

| Param | Value |
|---|---|
| `vm` | Required. The machine it is on: a name, or `${web}` |
| `name` | The adapter's name inside the machine. The id unless given |
| `switch` | The switch it is connected to: a name, or `${lan}` |
| `macAddress` | A fixed MAC address: 12 hex digits, `00155D010203` or `00-15-5D-01-02-03`. Hyper-V gives it a dynamic one unless given |

The plan reads `Get-VMNetworkAdapter`'s `SwitchName`, `MacAddress` and
`DynamicMacAddressEnabled` for the adapter and compares only the params the
document declares. An adapter Hyper-V gave a dynamic address to is not in step
with a declared `macAddress`, even when the address it has is the one the
document names: the plan pins it with `Set-VMNetworkAdapter -StaticMacAddress`.

### `vmCheckpoint`

A checkpoint of a machine (`Checkpoint-VM`), found by the machine's name and
its own. It cannot be changed once taken: a change to its params is a new
checkpoint, not an edit, so the plan compares nothing but its existence.

| Param | Value |
|---|---|
| `vm` | Required. The machine it is taken of: a name, or `${web}` |
| `name` | The checkpoint's name. The id unless given |

`destroy` removes a checkpoint the document declares, last first, so a
checkpoint is gone before the machine it belongs to.

## Waiting for an address

After an apply, Meridian waits for each machine that should be running, is
connected to a switch and does not set `waitForAddress: false`, until it
reports an address through Hyper-V's data exchange. The first IPv4 address
that is not link-local is `privateAddress`; IPv6 if there is none.

- The limit is the `address-wait` setting, 300 seconds by default. Past it the
  machine fails as `timed-out`; what was made stays, and the next apply finds
  it and waits again.
- A Linux guest needs `hv_kvp_daemon` (`linux-cloud-tools` on Ubuntu), and the
  switch must hand out addresses.
- Reading `${id.privateAddress}` of a machine apply does not wait for is
  refused at compile time.

## Reaching the host

Every call is
`pwsh -NoProfile -NonInteractive -File meridian-hyperv.ps1 -Action <read|apply> -Path <file>`
in the work directory. With the `host` setting the script runs on that host
through `Invoke-Command -ComputerName` as the identity Meridian runs as
(Kerberos in a domain). No password is handed over and none is accepted.

The script finds each object by its exact name with `Where-Object`, never
with a cmdlet's `-Name`, which reads wildcards. Two machines or switches with
one name on the host fail the read. An adapter and a checkpoint are found
inside their machine: `Get-VMNetworkAdapter -VM` then its `Name`, and
`Get-VMSnapshot -VMName` then its `Name`, so two adapters with one name on
two machines are two objects.

## Settings

| Setting | Variable | Default | |
|---|---|---|---|
| `program` | `MERIDIAN_HYPERV` | `pwsh` | The PowerShell 7 program |
| `args` | `MERIDIAN_HYPERV_ARGS` | | Extra arguments before `-File`, such as `-ExecutionPolicy RemoteSigned` |
| `host` | `MERIDIAN_HYPERV_HOST` | this machine | The host to reach by PowerShell remoting |
| `address-wait` | `MERIDIAN_HYPERV_ADDRESS_WAIT` | `300` | Seconds to wait for a machine's address |

## Hyper-V and `dsc`

The `dsc` target still accepts HyperVDsc resources such as `VMHyperV`.
Declare each machine in one of the two places: Meridian does not reconcile a
machine both declare, and the last apply wins. Only `hyperv` reports outputs.

## What is checked at compile time

| Refused | Rule |
|---|---|
| A type other than the five | `unsupported-resource-type` |
| A param the type does not take | `unsupported-param` |
| A value of the wrong kind or outside the list (`switchType`, `type`, `generation`, sizes, a MAC address that is not 12 hex digits) | `invalid-param` |
| `External` without `netAdapterName`; `netAdapterName` or `allowManagementOS` on another type | `missing-param`, `invalid-param` |
| A `vhd` with no `path`; `Differencing` with no `parentPath`; a `type` with neither size nor parent; a type that disagrees with `parentPath` | `missing-param`, `invalid-param` |
| An adapter or a checkpoint with no `vm` | `missing-param` |
| `secureBoot` on generation 1 | `invalid-param` |
| A disk path that is not a full `.vhdx` or `.vhd` path; a machine `path` that is not full | `invalid-path` |
| Two switches or machines with one name, two disks with one path, two machines booting from one disk, two adapters or checkpoints with one name on one machine | `duplicate-resource` |
| A name over 100 characters, with a line break or with a space at either end | `invalid-name` |
| `${x}` naming the wrong kind of object | `invalid-reference` |
| An output of a field the type does not report, or of an object the document removes | `invalid-reference`, `unsupported-output` |
| `${id.privateAddress}` of a machine apply does not wait for | `unsupported-output` |
| A param beside `state: absent` | `param-conflicts-with-state` |
| `notifies`, `runtimeWhen` | `unsupported-action`, `unsupported-runtime-condition` |

## Reading a failure

A failed step is reported on its resource with the cmdlet's own message,
cause `resource-failed` unless the message says otherwise (`unreachable`,
`auth-failed`). The steps done before it are listed as changes. A machine
that reports no address in time is `timed-out`.

## How it is tested

| Test | What it proves |
|---|---|
| `plugins/hyperv/tests/compile.rs` | Every mapping and refusal, the example's golden files |
| `plugins/hyperv/tests/run.rs` | The plan, the steps handed over, the wait and its timeout, destroy, failures, against a stand-in for `pwsh` |
| `plugins/hyperv/tests/script.rs` | The real script under PowerShell 7 with Hyper-V's cmdlets mocked (`tests/script/Mock-HyperV.ps1`): a whole lifecycle, a stop-change-start, a move to another switch, a grown disk, an adapter and a checkpoint made, read and removed, destroy, a failed cmdlet. Runs when `MERIDIAN_TEST_PWSH` names `pwsh`, in [`hyperv.yml`](../../.github/workflows/hyperv.yml) on Linux and Windows |

Not yet tested against a real Hyper-V host. GitHub's hosted runners have no
nested virtualisation; a real test needs a self-hosted Windows Server runner
with the Hyper-V role.

## Not yet

- The common `vm`, once on-premises endpoints are settled.
- `spec.endpoint` with a credential for the host, and a real-host test.
- Failover-cluster roles and System Center VMM.
- First boot (a cloud-init NoCloud seed or an unattend file).
