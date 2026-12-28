# Target: `hyperv`

TODO(plugin): one sentence on what Meridian compiles a document to for this
tool, and which command runs it.

## What it does and does not support

TODO(plugin): open with this, before anything else. List what a document can
ask of this target, and just as plainly what it refuses and why.

| | |
|---|---|
| Category | infrastructure as code |
| Compiles to | TODO(plugin) |
| Runs with | TODO(plugin) |
| Resource types | `file` |
| `notifies` | refused |
| `runtimeWhen` | refused |
| Outputs | none |

## What you need installed

TODO(plugin): the tool, the versions you tested, and the environment variable
that names the program when it is not on `PATH` (`MERIDIAN_HYPERV`).

## A worked example

The document is [`examples/hyperv/site.yaml`](../../examples/hyperv/site.yaml),
which a test compiles with the real plugin.

TODO(plugin): show the document, the files it compiles to, and what `meridian
plan` and `meridian apply` print.

## Refusals

TODO(plugin): what the plugin refuses, under which rule, what triggers it,
and what the author should do instead. The rules are the general ones in
docs/reference/refusal-rules.md unless the plugin declares its own.
