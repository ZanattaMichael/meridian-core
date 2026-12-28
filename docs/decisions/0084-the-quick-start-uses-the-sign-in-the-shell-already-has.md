# The quick start uses the sign-in the shell already has

| | |
|---|---|
| Area | Operations |
| Status | **proposed**: the owner asked for a bootstrap to set Meridian up and run it quickly, with logs saved locally and sent only by the user, as a file for a GitHub issue (2026-12-28); the owner chose to document each cloud's own SSO login beside the cloud shells, never `az login` (2026-12-28). The rest was made during the work |
| Made in | the quick-start work |
| Where it shows | [Quick start](../quickstart/quickstart.md), [`init`](../reference/cli.md#init), [`doctor`](../reference/cli.md#doctor), [`bug-report`](../reference/cli.md#bug-report) |

## Context

Trying Meridian took several pages: install, find the tool, write a document, sign in. A
failed first run showed up one step at a time, and nothing said where its logs were.

## The choice

- **One script, `quickstart.sh`**, a release file: `install.sh`, then `terraform` or `tofu`
  from `PATH`, else OpenTofu (pinned, checksum-checked) in `~/.meridian/tools`, then
  `meridian init` and `meridian doctor`. No root. Linux and macOS, which covers the three
  cloud shells; Windows runs `install.ps1`, `init` and `doctor`.
- **One starter target, `terraform`**: it runs with `terraform` or `tofu`, which Azure and
  Google Cloud Shell already have. One resource that costs nothing: an empty S3 bucket, an
  empty resource group, an empty Cloud Storage bucket, or a local file for no cloud at all.
- **The cloud is a credential `from: ambient`.** Meridian signs in to nothing and stores
  nothing. The guide names the cloud shells, `aws sso login`, `gcloud auth
  application-default login`, and federated tokens in a pipeline; for Azure, Cloud Shell or
  federation, never `az login`.
- **`doctor` is read-only**: plugin and signature, the `program` setting found and its
  `--version`, the ambient sign-in probe `secret check` uses (no token fetched), the state
  directory and lock. It writes nothing. Issue 218's plugin `Check` call and `--collect` are
  later parts.
- **Logs stay on the machine.** `init` and `doctor` say so. `bug-report --show` prints what
  the archive would hold and writes nothing; the archive writes the home directory as `~`.
  Sending is the user's: attach the file to an issue.

## Alternatives

- `meridian init` installing tools itself. Rejected: a package manager's job; the script
  does it once, visibly, and `doctor` says what is missing.
- An upload command for bug reports. Rejected by the owner's rule: the user sends the data.
