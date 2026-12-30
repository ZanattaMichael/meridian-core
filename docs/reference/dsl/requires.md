# Requirements: `spec.requires`

What must be true of a run for the document to mean what it says. A run checks it before
anything is resolved and names everything unmet at once; `validate` checks how it is written
(plan 9.6).

```yaml
spec:
  requires:
    meridian: ">=0.3"
    environment: [AWS_PROFILE]
    data: [env, network.cidr]
    plugins: [target/terraform]
    targets:
      terraform: ">=1.6 <2"
    tools: [git]
```

| Key | Requires |
|---|---|
| `meridian` | the `meridian` command's version is in the range |
| `environment` | each environment variable is set and not empty |
| `data` | each data key, dotted, holds a value that is not null |
| `plugins` | each target plugin is installed: `target/<name>` |
| `targets` | per target, the version of the tool its plugin reports is in the range |
| `tools` | each program is on `PATH` |
| `endpoints`, `facts` | not available yet: they come with per-endpoint data (issue 448 part 6) |

A range is requirements separated by spaces, all of which hold: `>=1.6 <2`, `=1.2.3`, `!=2.0`.

```
error: what the documents require is not here:
  ResourceSet "web": the environment variable AWS_PROFILE is not set
  ResourceSet "web": data.network.cidr has no value: give it with --data or --set, or in a layer
  ResourceSet "web": terraform >=1.6 <2 is required, and this is 1.5.7
```

| Rule | |
|---|---|
| Nothing runs | a program is looked for on `PATH`, never run, so a program's name has no path and no `version`. For a target's tool, give its range under `targets` |
| Nothing is shown | an environment variable is tested for being set; its value is never read out |
| Which documents | the documents the run selects (`-l`), and every [`Definitions` document](definitions.md) of the run |
| Add up | a `Definitions` document's requirements, a document's and each other document's are all checked; none replaces another |
| `describe` | prints them on one line: `requires      meridian >=0.3; environment: AWS_PROFILE; data: env, network.cidr` |
