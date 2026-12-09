# A dependency or a notify can name another document

| | | |
|---|---|---|
| Area | Language, Runs |
| Status | **proposed** |
| Made in | the pull request "Cross-document dependsOn and notifies" (issue 262, part 1) |
| Where it shows | [Dependencies: across documents](../concepts/dependencies.md#across-documents), [`dependsOn`](../reference/dsl/dependson.md#across-documents), [`notifies`](../reference/dsl/notifies.md#across-documents) |

## Context

`dependsOn` and `notifies` named a resource of the same document only. A change
in one tool could not trigger an action in another, such as a Key Vault secret
restarting a service another document configures. Only Meridian sees both
stages.

## The choice

- **`document: <metadata.name>`** on a `dependsOn` or `notifies` entry names a
  resource of that document. `validate` refuses a name no document has, one both
  kinds share, the entry's own document, and a resource the document does not
  declare.
- **Stage edges.** A dependency makes the named document's stage run first; a
  notify makes the notified document's stage run after the notifier's. Both join
  the `targetHost` and import edges, so a loop is refused by the existing cycle
  check, naming the documents. A notify on a document the notifier waits on is
  such a loop.
- **No tool sees the entry.** The resource graph a target is handed leaves it
  out; the target's own checks skip it.
- **The notified target runs the action** through `Act`, as a Meridian-run
  notify (decision 0056), after the notified stage applies, whether that stage
  changed anything or not. A target whose `acts` do not cover the action on that
  type refuses the notified document at `compile`.
- **Pending from the notifier's apply.** The action is recorded as pending on
  the notified stage when the notifier applies, so a run that stops, fails or
  leaves that document out runs it at its next apply. A document never applied
  keeps nothing. The notifier is written `<document>/<resource>`.
- **Plan.** The notified stage lists the action `would`, or `may` when the
  notifier's tool cannot preview.

## Alternatives

- A separate list (`notifiesDocuments`). Rejected: the entry's fields, `when`
  and `ifMissing` are the same, and error paths keep their index.
- Ordering only by kind (Infrastructure first). Rejected: a ResourceSet can
  notify an Infrastructure document, and two ResourceSets can notify each other
  in one direction.
- `Act` on the configuration management and container targets in this change.
  Deferred to the next parts of issue 262; until then those targets refuse a
  notify from another document.
