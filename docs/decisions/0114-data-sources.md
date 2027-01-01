# Data sources

| | |
|---|---|
| Area | Language, plugins |
| Status | **proposed**: issue 448, owner's choice on 2026-12-31 to build it |
| Made in | issue 448 |
| Where it shows | [Layered data, from a data source](../reference/dsl/data.md#from-a-data-source) |

## Context

Plan 7.2 lists `from:` on a `Data` layer: values from somewhere other than a file in the
repository (`consul`, `ssm`, `http`). There was no plugin kind for it.

## The choice

- **`from: <name>`** with `settings` on a layer, instead of `path`, `paths` or `values`.
- **`env` is built in**, with a required `prefix`, so a layer never takes in the whole
  environment.
- **Any other name is a plugin's data source**: an optional `DataSource` service
  (`Read`), listed in `DescribeResponse.data_sources`. Field 36 is new, so the protocol
  version did not change. Plugins are started only when a layer names one.
- **Values are data**: placed literally; `meridian` as a top-level key is refused; at most
  10,000 keys; read once per run, before the merge.
- **Settings are literal**, and credentials never go in them.

## Alternatives

- Running a command for values (Datum handlers). Refused: data is never run.
- Reading per endpoint with `%{endpoint.*}` in settings. One read per run; `when` chooses.
