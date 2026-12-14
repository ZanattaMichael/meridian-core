# The lab runner

One self-hosted GitHub Actions runner carries every substrate a lifecycle lab
needs: container runtimes, a Kubernetes cluster that starts in seconds, hundreds
of machines to reach over SSH, an emulated AWS, and a Windows node for DSC. A
hosted runner gives none of that, and a public repository must never run a
`pull_request` job on a machine it controls.

This page is the host's specification, the setup, and the rules that make it
safe to attach to a public repository. What the lab itself does is in
[Running a lab of environments](../operations/lab.md).

## The host

| Item | Value | Why |
|---|---|---|
| CPU | 16 cores or more | tier 2 runs 500 SSH endpoints and 5 000 fake nodes at once |
| Memory | 64 GB | each Incus instance and each `kind` cluster holds its own copies of the toolchain |
| Disk | 1 TB NVMe | images, cluster state and five toolchains, and the disk is the slowest part of a cold lab run |
| Virtualisation | KVM enabled in the firmware and in the kernel (`/dev/kvm` present) | the Windows VM is a real VM, and Incus VMs need it |
| Operating system | Ubuntu 24.04 LTS | `tools/lab/setup-runner.sh` targets it and refuses another distribution |
| Network | outbound only: GitHub, container registries, cloud APIs | nothing has to reach the host, so nothing may |

The fleet tier of the scale tests wants 32 cores and 128 GB. It is held until
the smaller tier runs: the host above is what tier 2 uses, and tier 3 splits
onto its own machine only if per-stage wall times show contention
(owner's answers of 2026-12-10 on
[issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238) and
[issue 240](https://github.com/ZanattaMichael/meridian-core/issues/240)).

## What the host carries

| Substrate | Serves | Notes |
|---|---|---|
| Docker, Podman | `docker`, `podman` targets, the container endpoint, LocalStack | Docker from `download.docker.com`, Podman from the distribution |
| kind, k3d, KWOK | `kubernetes`, `helm` targets; thousands of fake nodes | one cluster per cell, deleted with the cell |
| Incus | SSH endpoints for `ansible`, `salt`, `puppet`, `openvox`, `chef`, `cloud-init` | system containers for most endpoints, VMs where a container cannot stand in |
| LocalStack 4.14.0 | `cloudformation`, and `terraform`/`opentofu`/`pulumi` on AWS | the same image the CloudFormation workflow uses |
| Windows Server VM | `dsc` (v2 and v3) | a VM on this host, from an evaluation image; see below |
| The command lines | `terraform`, `tofu`, `pulumi`, `packer`, `az`, `aws`, `gcloud` | the versions each target's tests expect |

Incus is the endpoint substrate rather than one virtual machine per endpoint:
500 endpoints as full VMs would not fit on this host, while 500 system
containers do, and a container is a real SSH target with a real package
manager. A case that needs a kernel of its own (a `mount`, a module, a boot
service) gets a VM from the same daemon.

## Install it

```console
$ sudo tools/lab/setup-runner.sh            # install or bring up to date
$ tools/lab/setup-runner.sh --check         # report every component; non-zero if one is missing or off its pin
$ tools/lab/setup-runner.sh --dry-run       # print what would be installed, change nothing
$ sudo tools/lab/setup-runner.sh --only terraform,tofu,kind
$ sudo tools/lab/setup-runner.sh --skip az,aws,gcloud
```

The script is rerunnable: a component at its pin is left alone and one off its
pin is replaced, so it is also how a host is repaired after an upgrade.
`--check` is the assertion a fresh host has to pass, and it needs no root: a
pinned component reporting another version prints `OLD` and fails it. The pin
is matched as a whole version, so `1.17.30`, `1.17.3.1` and `1.17.3-rc1` are not
`1.17.3`, and KWOK's two binaries are reported and matched one by one, while
its installer replaces the host unless both are at the pin. An unknown name in
`--only` or `--skip` is refused. `tools/lab/test-setup-runner.sh` holds those
behaviours to stand-in binaries; it needs no root and no network.

| Component | Pin | Source |
|---|---|---|
| kind | 0.33.0 | GitHub release, sha256 checked |
| k3d | 5.9.0 | GitHub release, sha256 checked |
| KWOK | 0.8.0 | GitHub release; no checksums file is published: not verified |
| terraform | 1.17.3 | `releases.hashicorp.com`, `SHA256SUMS` checked |
| OpenTofu | 1.13.11 | GitHub release, `SHA256SUMS` checked |
| Pulumi | 3.280.0 | GitHub release, checksums file checked |
| Packer | 1.16.3 | `releases.hashicorp.com`, `SHA256SUMS` checked |
| LocalStack | 4.14.0 | Docker image tag |
| Google Cloud CLI | 595.0.0 | pinned archive, not verified |
| Docker, Azure CLI | vendor channel | `download.docker.com`, `packages.microsoft.com`, signed apt repositories |
| Podman, Incus | distribution channel | Ubuntu 24.04 |
| AWS CLI | latest v2, unpinned | `awscli.amazonaws.com`, not verified; `--check` records what landed |

Bumping a pin is one edit at the top of the script, `--check` on the host, and
a commit. The page above is the record of what the lab is proven on.

## Registering the runner

These are repository settings, and only the owner can make them:

1. Settings → Actions → Runners → New self-hosted runner, and take the token
   it shows.
2. Register it with the labels `self-hosted`, `linux` and `meridian-lab`, so a
   job asks for `runs-on: [self-hosted, linux, meridian-lab]`.
3. Run the agent with `--ephemeral`, inside a VM or container that is reset
   after every job: a job then cannot leave a container running, a cluster
   behind, or a file for the next job to trip over.
4. Settings → Actions → General → "Require approval for all outside
   collaborators", because the repository is public and a fork's workflow must
   not reach this machine unheard.

Until all four are done no lab job runs: `.github/workflows/lab.yml` is not in
the repository yet (see [What is not here yet](#what-is-not-here-yet)).

## The rules

- **Never `pull_request`.** The lab workflow is triggered by `schedule`,
  `workflow_dispatch` and `push` to `main` only.
- **The fork-run approval is the only control.** A fork's pull request runs the
  workflow files from its own merge ref, so it can add a job with
  `runs-on: [self-hosted, linux, meridian-lab]` to any workflow. A personal
  repository has no runner groups to bind the runner to one workflow. Whoever
  approves a fork's run reads its `.github/workflows/` diff first, and does not
  approve one that names this runner. Ephemeral reset limits the damage of a
  run; it does not stop one.
- **Ephemeral, reset per job.** The runner is one job long by construction, and
  the machine under it is restored from a snapshot or recreated.
- **No credentials on the host.** A job obtains a cloud credential from its
  provider at run time (decision 0047); the host keeps no key, no token file
  and no password, and the setup script writes none.
- **No inbound.** Nothing connects to the host. A cell that needs a port opens
  it inside the cluster or the container, not on the host's interface.
- **Tags on everything.** Every resource a cell creates carries
  `meridian-lab-run`, `meridian-lab-cell` and `meridian-lab-expires`, so
  `meridian lab sweep` finds it even when the state directory is gone.

## The DSC node

DSC needs Windows, and this host is Linux, so the DSC cells run against a
Windows Server VM on the same machine, from an evaluation image. The image is
supplied, not downloaded: its licence is the owner's to accept.

```console
$ tools/lab/setup-runner.sh --windows-iso /var/lib/libvirt/images/windows-server-eval.iso
```

The hook checks `/dev/kvm`, Incus and that the image exists; it never fetches
install media and does not create the VM. Creating it is not scripted yet. A second
Windows runner, on its own machine, is added only if the DSC cells' wall times
show the VM is the bottleneck — an evaluation licence is not a reason to buy
one.

## What is not here yet

- **The lab workflow itself.** `tools/lab/setup-runner.sh` and this page are in
  the repository; `.github/workflows/lab.yml` needs a token with `workflow`
  scope to land, and the runner needs the token and labels above.
- **The step that runs the setup script's test.** One step in
  `.github/workflows/rust.yml`, before `cargo fmt`, runs
  `tools/lab/test-setup-runner.sh` on every pull request. A workflow file needs
  the same `workflow`-scope token, so it lands with `lab.yml`.
- **Real machines for the fault catalogue**: the faults are proven on the fake
  target until the runner exists ([issue 238](https://github.com/ZanattaMichael/meridian-core/issues/238)).
- **Tiers 2 and 3**: the simulated fleet and the sandbox clouds
  ([issue 240](https://github.com/ZanattaMichael/meridian-core/issues/240),
  [issue 239](https://github.com/ZanattaMichael/meridian-core/issues/239)).

See [decision 0054](../decisions/0054-a-lab-is-a-matrix-over-lifecycle-cases-and-sweep-reads-the-state.md)
for how a lab is a matrix over lifecycle cases, and
[decision 0063](../decisions/0063-a-fault-is-a-document-the-lab-proves.md) for
the fault catalogue that needs these machines.
