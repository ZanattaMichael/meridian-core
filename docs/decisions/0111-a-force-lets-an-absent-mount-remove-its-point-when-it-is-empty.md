# A `force` lets an absent mount remove its point, when it is empty

| | |
|---|---|
| Area | Language |
| Status | **proposed**: issue 373, on the owner's decision of 2026-12-16 on issue 340 and the architect's answer of 2026-12-17 |
| Made in | issue 373 |
| Where it shows | [Resource types: `mount`](../reference/resource-types.md#mount), [Ansible](../targets/ansible.md), [Chef](../targets/chef.md), [Puppet](../targets/puppet.md), [Salt](../targets/salt.md), [cloud-init](../targets/cloud-init.md), [Destroying what was applied](../operations/destroying.md) |

## Context

A shared `mount` in `absent` unmounts the device and takes its line out of `/etc/fstab`, and
leaves the mount point where it was. That is deliberate: a path such as `/srv` or
`/var/lib/docker` usually existed before Meridian, and the tool's own removal deletes an empty
directory — Ansible's `state: absent`, Chef's `directory :delete` and Salt's `file.absent` all
reach past what the document made. Issue 340 settled that a document may ask for the point to
go as well, and no target can express the request today: `force` is not a param on any shared
type, and no plugin writes a removal of a mount point.

## The choice

- **`force` is a bool param on the shared `mount`**, read once in `meridian-sdk`
  (`MOUNT_PARAMS`, `SHARED_PARAMS`, `Mount::force`), so every target refuses the same documents
  and no plugin carries a copy of the table. It is accepted **only with `state: absent`**; on
  `mounted` or `unmounted` it is refused with `param-conflicts-with-state`, because a mount that
  is kept has a point to hold. `force: false` reads exactly as no `force`.
- **"Remove the mount point" means remove it when it is empty.** It happens after the unmount and
  the `/etc/fstab` edit; a non-empty point is left where it is and the resource fails, which is
  `rmdir` semantics, what Ansible's `os.rmdir`, Chef's `Dir.delete`, Salt's `file.rmdir` and
  Puppet's `rmdir` do. Recursive removal is refused: it would delete files the document never
  made, which every inverse in this repository already refuses to do (decision 0062).
- **Each target uses its own tool, and fills the gap where the tool has none.**

  | Target | What `absent` + `force` compiles to |
  |---|---|
  | ansible | one task, `ansible.posix.mount` with `state: absent`: the module unmounts, edits `/etc/fstab` and calls `os.rmdir` |
  | chef | the `mount` block (`[:umount, :disable]`), then a `directory` block with `[:delete]` and **no** `recursive`: the default is `false`, which is `Dir.delete` |
  | puppet, openvox | the `mount` declaration (`ensure => absent`), then an `exec` running `rmdir <path>` with `onlyif => test -d <path>` and a `path` search path, requiring the mount. The path is quoted as one `sh` word (`'\''` for a `'`), because Puppet runs a command holding shell metacharacters through `/bin/sh` as root. Puppet's `file` with `ensure => absent` cannot remove a directory at all without `force => true`, and then it is `FileUtils.rmtree` |
  | salt | `mount.unmounted` with `persist: true`, then `file.pruned` (`file.rmdir` with `recurse: false`) requiring it, under the derived ID `remove mount point <id>`, because one state file cannot hold two states under one ID |
  | cloud-init | refused for the state it would need: it mounts on a first boot and can neither unmount nor remove |

- **A stored teardown never carries `force`** (decision 0062). `force` is valid only with `absent`,
  so a document that carried it already removed the point when it was applied, and inverting a
  `mounted` mount can never pick it up, because that document was refused. A user who wants the
  point gone at destroy adds `force: true` to the stored teardown by hand, which 0062 allows.
- **Each plugin's inverse counts a removed mount point as nothing to invert**, so `destroy` does
  not report one as a resource it cannot remove: Ansible's `state: absent` task and Salt's
  `file.pruned` state invert to nothing, Chef's `directory` with `[:delete]` and Puppet's
  `exec` `rmdir` are skipped rather than listed as `kept`.

## Alternatives

- **A document- or run-level switch** (`meridian apply --force`, or a field on the document). Not
  taken: it makes every `absent` mount destructive without the document having said so, and a
  stored teardown cannot reproduce what the switch did, so the destroy and the apply disagree.
- **Recursive removal on every target.** Not taken: it deletes data the document did not make — a
  point that still holds the previous filesystem's files, or a path such as `/srv` — against the
  rule every inverse in `meridian-ir` and in the plugins already keeps.
- **Salt refuses `force`, or runs `cmd.run rmdir`.** Not taken: Salt has `file.pruned` since
  3006 (Meridian tests with 3008), which is `file.rmdir` with `recurse` false, and a built-in
  state beats an exec.
- **Puppet's `file` with `force => true`.** Not taken: it is `FileUtils.rmtree`, the recursive
  removal refused above.
