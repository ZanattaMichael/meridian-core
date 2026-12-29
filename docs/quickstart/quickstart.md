# Quick start

Install Meridian, make one resource that costs nothing, and remove it again, in about
ten minutes. Meridian signs in to nothing and stores no credential: it uses the sign-in
your shell already has.

<p align="center"><img src="../graphics/meridian-quickstart.svg" alt="The Meridian quick start: one script installs Meridian, finds or installs terraform or OpenTofu, writes a starter project with meridian init and checks it with meridian doctor; then plan, apply and destroy one free resource, with logs kept on the machine and sent nowhere" width="100%"></p>

## 1. Pick where to run it

| Where | Sign-in | Tool |
|---|---|---|
| [AWS CloudShell](https://console.aws.amazon.com/cloudshell) | already signed in | OpenTofu is installed for you |
| [Azure Cloud Shell](https://shell.azure.com) (Bash) | already signed in | `terraform` is there |
| [Google Cloud Shell](https://shell.cloud.google.com) | already signed in | `terraform` is there |
| your own Linux or macOS machine | [below](#signing-in-on-your-own-machine) | `terraform` or `tofu` if you have one; else OpenTofu is installed for you |
| anywhere, no cloud account | none: `local` writes a file | as above |

## 2. Run the quick start

Name the cloud: `aws`, `azure`, `gcp`, or `local`.

```
curl -fsSL https://github.com/ZanattaMichael/meridian-core/releases/latest/download/quickstart.sh | sh -s -- aws
```

It needs no root, and does four things:

1. Installs Meridian into `~/.meridian/bin` with [`install.sh`](install.md#linux-and-macos),
   checked against the release's checksums.
2. Uses `terraform` or `tofu` from `PATH`. With neither, it installs OpenTofu 1.11.5
   (`MERIDIAN_TOFU_VERSION`) into `~/.meridian/tools`, checked against OpenTofu's checksums.
3. Runs [`meridian init`](../reference/cli.md#init), which writes `meridian-quickstart/`:

   | Cloud | `site.yaml` makes |
   |---|---|
   | `aws` | an empty S3 bucket |
   | `azure` | an empty resource group, in the subscription `az account show` names |
   | `gcp` | an empty Cloud Storage bucket, in `gcloud`'s current project |
   | `local` | `meridian-quickstart/hello.txt` |

4. Runs [`meridian doctor`](../reference/cli.md#doctor), which checks the plugin, the tool,
   the sign-in and the state directory, and prints the fix for anything that fails.

A second argument names another directory: `sh -s -- gcp my-first-project`. Run again on a
directory that already holds a project, the script only runs `meridian doctor` there.

On Windows, install with [`install.ps1`](install.md#windows) and then run
`meridian init --cloud local` and `meridian doctor` yourself.

## 3. Plan, apply, destroy

```
export PATH="$HOME/.meridian/bin:$PATH"
cd meridian-quickstart
meridian plan site.yaml
meridian apply site.yaml
meridian destroy site.yaml
```

`plan` shows the one resource to be added; `apply` makes it; `destroy` removes it.

Next: [your first ResourceSet](first-resourceset.md), or the
[worked workflows](workflows.md).

## Signing in on your own machine

Each cloud's own login, run by you. Meridian never runs one, and keeps nothing from it.

| Cloud | Laptop | Pipeline |
|---|---|---|
| AWS | `aws sso login --profile NAME`, then `export AWS_PROFILE=NAME` (IAM Identity Center) | OIDC: `AWS_ROLE_ARN` with `AWS_WEB_IDENTITY_TOKEN_FILE` |
| Azure | use Azure Cloud Shell | federated sign-in: `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_FEDERATED_TOKEN_FILE` |
| Google Cloud | `gcloud auth application-default login` | workload identity federation |

`meridian doctor` says whether the sign-in is found, without fetching a token.

## Logs

Every run's tool output is saved on your machine, masked, under
`meridian-quickstart/.meridian/runs/<run>/logs`. Nothing is sent anywhere.
`meridian logs` shows the last run's.

To report a problem:

```
meridian bug-report --show     # prints everything the file would hold; writes nothing
meridian bug-report            # writes meridian-bug-report-<run>.tar.gz
```

Read it, then attach the file to an
[issue](https://github.com/ZanattaMichael/meridian-core/issues). It holds the run's record,
events, logs and versions, with no secret value and your home directory written `~`.
See [`bug-report`](../reference/cli.md#bug-report).

## Settings

`quickstart.sh` reads `install.sh`'s settings (`MERIDIAN_VERSION`, `MERIDIAN_INSTALL_DIR`,
`MERIDIAN_VERIFY`, `MERIDIAN_DOWNLOAD_BASE`) and:

| Setting | Meaning |
|---|---|
| `MERIDIAN_SKIP_INSTALL` | `1` to use the `meridian` already on `PATH` |
| `MERIDIAN_TOFU_VERSION` | the OpenTofu to install when there is no `terraform` or `tofu`. Default `1.11.5` |
| `MERIDIAN_TOOLS_DIR` | where it goes. Default `~/.meridian/tools` |
