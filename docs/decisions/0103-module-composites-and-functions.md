# Composites and functions a module ships

| | |
|---|---|
| Area | Language, modules |
| Status | **proposed**: issue 448 part 5, after the owner's go-ahead on 2026-12-29 |
| Made in | issue 448 part 5 |
| Where it shows | [Modules](../reference/modules.md#composites-and-functions-a-module-ships) |

## Context

Issue 448 part 5: modules ship composites and functions, named `<module>::<name>`. The
module layout reserved `composites/` and `functions/` for this.

## The choice

- **`composites/`** holds `Composite` documents; **`functions/`** holds `Definitions`
  documents with only `functions`. Any other kind or declaration there is an error.
- **Names.** `composite: acme/web::site` names a shipped composite. A document takes a
  shipped function in as `port_files: {from: acme/web::port_files}` and calls it by its own
  name: an expression has no `::`, so a call reads as any other.
- **Inside a module** a composite names the module's others by their plain name.
- **Sealed.** A shipped function reads its arguments and `meridian`, never `data` or
  `param`, as a composite reads only its parameters: what a module ships means the same in
  every project.
- **Only pinned modules**, read in place as `@<module>:<path>` is. Modules are opened only
  when a document names something with `::`, so a project that names nothing is unchanged.
- **No impersonation.** A project's own composite may not have `::` in its name.

## Alternatives

- `acme/web::port_files(x)` in expressions. Not taken: a module name holds `/`, which the
  expression language reads as division.
