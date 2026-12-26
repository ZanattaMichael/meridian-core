# Deploying a platform across tools

One workflow, four tools: Bicep creates the network, two servers and an AKS cluster; the
Kubernetes target deploys the application to that cluster; DSC configures the Windows
server; Ansible configures the Linux proxy. The deployment runs in Meridian's container
image. The whole file is
[`examples/platform/azure-platform.yaml`](../../examples/platform/azure-platform.yaml).

```mermaid
flowchart LR
    subgraph cloud["layer=cloud"]
        P["platform<br/>Bicep"]
    end
    subgraph workload["layer=workload"]
        S["shop<br/>Kubernetes"]
    end
    subgraph hosts["layer=hosts"]
        W["windows-app<br/>DSC"]
        X["proxy<br/>Ansible"]
    end
    P -->|"AKS cluster<br/>dependsOn platform/aks"| S
    P -->|"output windows_address"| W
    P -->|"output proxy_address"| X
```

## What each document does

| Document | Kind, target | Labels | Makes | Types |
|---|---|---|---|---|
| `platform` | Infrastructure, `bicep` | `layer=cloud` | a network with three subnets, two firewalls, two addresses, a Linux vm, a Windows VM and its NIC, an AKS cluster | common: `network`, `subnet`, `firewall`, `address`, `vm`. Azure's own: `Microsoft.Network/networkInterfaces`, `Microsoft.Compute/virtualMachines`, `Microsoft.ContainerService/managedClusters` |
| `shop` | Infrastructure, `kubernetes` | `layer=workload` | a namespace, a ConfigMap, a Deployment and a LoadBalancer Service on the cluster | Kubernetes objects |
| `windows-app` | ResourceSet, `dsc` | `layer=hosts`, `os=windows` | IIS, ASP.NET and a site on the Windows server | DSC resources (`PSDscResources/*`, `WebAdministrationDsc/WebSite`) |
| `proxy` | ResourceSet, `ansible` | `layer=hosts`, `os=linux` | nginx in front of the Windows site, a cron job, a firewall rule, a kernel setting | shared: `package`, `file`, `service`, `cron`. Ansible's own: `community.general.ufw`, `ansible.posix.sysctl` |

## How the tools hand over

| From | To | How |
|---|---|---|
| a common type | an Azure type in the same document | its id: the Windows NIC reads `${windows_subnet.id}`, `${windows_ip.id}` and `${windows_fw.id}`; AKS reads `${aks_subnet.id}` ([outputs every target promises](../reference/dsl/common-infrastructure-types.md#outputs-every-target-promises)) |
| `platform` | `windows-app`, `proxy` | `targetHost: {from: infrastructure, ref: platform, output: ...}`. Each is deferred until `platform` has been applied ([`targetHost`](../reference/dsl/outputs-and-hand-offs.md#targethost)) |
| `platform` | `shop` | `dependsOn: [{document: platform, resource: aks}]` orders the stages ([across documents](../concepts/dependencies.md#across-documents)); the cluster is reached by its kubeconfig context `platform-aks` |
| the run | `platform` | the Windows password, `secret.win_admin_password`, read from `PLATFORM_WIN_ADMIN_PASSWORD` and passed as a `@secure()` parameter ([Bicep secrets](../targets/bicep.md#secrets)) |

## Creating the Kubernetes cluster

The cluster is a resource of `platform`, written as Azure's own type:

```yaml
- id: aks
  type: Microsoft.ContainerService/managedClusters@2024-05-01
  params:
    name: platform-aks
    location: ${resourceGroup().location}
    identity:
      type: SystemAssigned
    properties:
      dnsPrefix: platform
      agentPoolProfiles:
        - name: system
          mode: System
          count: 2
          vmSize: Standard_D2s_v5
          osType: Linux
          vnetSubnetID: ${aks_subnet.id}
      networkProfile:
        networkPlugin: azure
        serviceCidr: 10.41.0.0/16
        dnsServiceIP: 10.41.0.10
```

`serviceCidr` must not overlap the network (`10.40.0.0/16`). After `platform` applies,
write the context the `shop` document names:

```
az aks get-credentials --resource-group platform-prod --name platform-aks
```

`kubectl` then reaches the cluster as `platform-aks`. Change the node pool (`count`,
`vmSize`) in the document and apply `layer=cloud` again; Bicep updates the cluster in
place.

## Running it layer by layer

`shop` cannot be planned until the cluster and its context exist, so the layers run in
order:

| Step | Command | Needs |
|---|---|---|
| 1 | `meridian apply azure-platform.yaml -l layer=cloud` | `az`, signed in; `PLATFORM_WIN_ADMIN_PASSWORD` |
| 2 | `az aks get-credentials -g platform-prod -n platform-aks` | `az` |
| 3 | `meridian apply azure-platform.yaml -l layer=workload` | `kubectl` |
| 4 | `meridian apply azure-platform.yaml -l layer=hosts,os=linux` | `ansible-playbook`, the `community.general` and `ansible.posix` collections, SSH to the proxy |
| 5 | `meridian apply azure-platform.yaml -l layer=hosts,os=windows` | `pwsh` with `Dsc.PipelineRunner`, WinRM to the Windows server, the runner's credential `svcDeploy` |

Steps 3 to 5 read the outputs of the last apply of `platform` from the record, so every
step must use the same state ([state, runs and backends](../reference/state.md)). Each
step can be planned first (`plan -l ...`), or saved and applied exactly
([a saved plan](pull-requests.md)).

`meridian destroy azure-platform.yaml` removes everything, last stage first: the proxy's
and the Windows server's configuration by their inverses, the Kubernetes objects, then the
Bicep deployment ([destroying](destroying.md)).

## The deployment image

Meridian's [container image](../quickstart/install.md#container-image) holds `meridian` and
every plugin, but none of the tools. A deployment image adds the tools this workflow runs.
Not built in CI; pin the versions you test with.

```dockerfile
FROM ghcr.io/zanattamichael/meridian:0.2.0
USER root
RUN apk add --no-cache ansible kubectl openssh-client python3 py3-pip \
        icu-libs krb5-libs libgcc libintl libssl3 libstdc++ tzdata zlib \
 && python3 -m venv /opt/az \
 && /opt/az/bin/pip install --no-cache-dir azure-cli \
 && ln -s /opt/az/bin/az /usr/local/bin/az \
 && ansible-galaxy collection install -p /usr/share/ansible/collections \
        community.general ansible.posix
USER meridian
```

The `windows-app` stage needs PowerShell remoting to reach WinRM. Run step 5 on a Windows
runner, where WinRM is built in, with Meridian from `install.ps1` and the modules:

```powershell
Install-Module Dsc.PipelineRunner, PSDscResources, WebAdministrationDsc -Scope CurrentUser
```

## In a pipeline

Not executed. GitHub Actions, one job per layer, the record carried between jobs as an
artifact ([running in a pipeline](running-in-a-pipeline.md#github-actions)). `azure/login`
signs `az` in with the job's OIDC identity: a federated credential, with no secret.
GitHub's job containers mount the workspace as the runner's user, so the container runs as
root.

```yaml
name: platform

on:
  push:
    branches: [main]

permissions:
  contents: read
  id-token: write

concurrency:
  group: platform

env:
  MERIDIAN_PLUGIN_SIGNATURES: require

jobs:
  cloud:
    runs-on: ubuntu-latest
    environment: production
    container:
      image: ghcr.io/example/platform-deploy:0.2.0   # the deployment image above
      options: --user root
    steps:
      - uses: actions/checkout@v4
      - uses: azure/login@v2
        with:
          client-id: ${{ vars.AZURE_CLIENT_ID }}
          tenant-id: ${{ vars.AZURE_TENANT_ID }}
          subscription-id: ${{ vars.AZURE_SUBSCRIPTION_ID }}
      - run: meridian apply examples/platform/azure-platform.yaml -l layer=cloud
        env:
          PLATFORM_WIN_ADMIN_PASSWORD: ${{ secrets.PLATFORM_WIN_ADMIN_PASSWORD }}
      - uses: actions/upload-artifact@v4
        if: always()
        with: {name: record-cloud, path: .meridian/, include-hidden-files: true}

  workload:
    needs: cloud
    runs-on: ubuntu-latest
    environment: production
    container:
      image: ghcr.io/example/platform-deploy:0.2.0
      options: --user root
    steps:
      - uses: actions/checkout@v4
      - uses: actions/download-artifact@v4
        with: {name: record-cloud, path: .meridian/}
      - uses: azure/login@v2
        with:
          client-id: ${{ vars.AZURE_CLIENT_ID }}
          tenant-id: ${{ vars.AZURE_TENANT_ID }}
          subscription-id: ${{ vars.AZURE_SUBSCRIPTION_ID }}
      - run: az aks get-credentials -g platform-prod -n platform-aks
      - run: meridian apply examples/platform/azure-platform.yaml -l layer=workload

  linux:
    needs: cloud
    runs-on: ubuntu-latest
    environment: production
    container:
      image: ghcr.io/example/platform-deploy:0.2.0
      options: --user root
    steps:
      - uses: actions/checkout@v4
      - uses: actions/download-artifact@v4
        with: {name: record-cloud, path: .meridian/}
      - run: meridian apply examples/platform/azure-platform.yaml -l layer=hosts,os=linux

  windows:
    needs: cloud
    runs-on: windows-latest
    environment: production
    steps:
      - uses: actions/checkout@v4
      - uses: actions/download-artifact@v4
        with: {name: record-cloud, path: .meridian/}
      - shell: pwsh
        run: |
          irm https://github.com/ZanattaMichael/meridian-core/releases/download/v0.2.0/install.ps1 | iex
          Install-Module Dsc.PipelineRunner, PSDscResources, WebAdministrationDsc -Scope CurrentUser -Force
          meridian apply examples/platform/azure-platform.yaml -l "layer=hosts,os=windows"
```

The jobs after `cloud` each start from `cloud`'s record and run in parallel; they touch
different stages. To keep the record between runs of the workflow, use a
[backend](../reference/state.md#writing-a-backend) instead of an artifact. The Ansible
job's SSH key and the DSC runner's `svcDeploy` credential come from the engine's secrets
([credentials](../reference/dsl/credentials.md)).

## Mixed types

Each document mixes what moves between tools with what one tool alone has:

| Document | Moves to another tool | This tool only |
|---|---|---|
| `platform` | the common types: the same five compile for Terraform on Azure | the Windows VM, its NIC and AKS |
| `proxy` | `package`, `file`, `service`, `cron`: the same four compile for Puppet, Chef, Salt or cloud-init | `community.general.ufw`, `ansible.posix.sysctl` |
| `windows-app`, `shop` | nothing: DSC and Kubernetes have no shared dialect | every resource |

`validate --portable` refuses `proxy` and names `allow_http` and `backlog`, the resources
that keep it on Ansible; `meridian lint` marks them (rule `native-type`). See
[configuration management](../reference/dsl/configuration-management.md#native-types-beside-the-shared-types)
and [infrastructure as code](../reference/dsl/infrastructure-as-code.md#common-types-beside-the-native-ones).
