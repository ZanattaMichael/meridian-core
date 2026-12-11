# cloud-init delivers a secret file over SSH and the user-data waits for it

| | |
|---|---|
| Area | Targets, Secrets |
| Status | **proposed**: made during the work, not yet accepted or changed by the owner |
| Made in | the pull request for issue 271, part 1 (cloud-init) |
| Where it shows | [cloud-init: Secrets](../targets/cloud-init.md#secrets), [A secret in a document](../reference/dsl/secrets.md#handing-a-secret-to-a-tool), [capability matrix](../reference/capability-matrix.md) |

## Context

cloud-init compiles user-data, which anything that can reach an instance's metadata
service can read, so a secret cannot go into it; and a machine that does not exist yet
has nowhere else to read one from. Issue 271 asks for the one channel that works:
deliver the value over the ssh connection that already waits for the boot, and make the
user-data wait for it.

## The choice

- `cloud-init` declares `secrets: true`. It takes a secret the only way a
  machine that does not exist yet can: Meridian writes it to the host after the
  first boot, and the compiled user-data waits for it. The value is never
  compiled into user-data, which anything that reaches the instance metadata
  service can read.
- **What a secret may be**: the whole `content` of a `file` resource. A secret
  anywhere else — a native module value, an `exec` command, a `file`'s `owner` —
  is refused with `secret-not-deliverable`, because cloud-init would compile the
  value into user-data.
- **What is compiled instead**: the `file` is not written by cloud-init. The
  first `runcmd` entry waits for the delivered files: `runcmd` runs in order
  inside cloud-init's last stage, which is the only place a wait written here
  can take effect, so
  `timeout 300 sh -c 'for f in "$@"; do until [ -s "$f" ]; do sleep 1; done;
  done' _ <path>...` blocks everything after it and fails the boot when a file
  never arrives. The rest of the document is unchanged.
- **Above the compile**: the artifact gains `meridian-secrets.json`, read by
  Meridian's own runner, not by cloud-init: one entry per delivered file, with
  its path, owner, group and mode, and the name of the secret whose value fills
  it. It never holds a value.
- **Delivery**: an apply writes each file over ssh (the connection `wait: ssh`
  already uses, decision 0028) before it waits for the boot. The value goes
  into a fresh file beside the target, which is `chmod`ed and `chown`ed and
  then renamed into place, so a waiter never sees a partial file and a symlink
  at the path is replaced rather than written through. The value is on ssh's
  standard input, written as a single-quoted word, so it is never on the
  command line or in the environment. A non-root ssh account is used through
  `sudo -n`, and one without sudo says so rather than failing on `chown`.
- **A plan writes nothing**: it names the delivery once, and names it again
  only when the manifest of delivered files — paths, owners, groups, modes —
  differs from the last apply's. It holds no value, so a plan cannot see a
  rotated value for a file already delivered; an apply reports every file it
  writes, so the apply is what tells an operator the new value arrived. A
  delivery that fails part-way, or whose shell is killed by `HUP`, `INT`,
  `PIPE` or `TERM`, removes its temporary file, and an empty
  value is refused rather than seeded into a wait that can never be satisfied.
  No secret reaches the plan, the logs, the state or the compiled files
  (decision 0044).
- **A missing channel is said, not swallowed**: a document with a secret and no
  resolved host is refused at compile time; an apply with no `wait: ssh` says
  plainly that the secret cannot be delivered, rather than seeding a boot that
  waits for a file that will never arrive.
- **A file any user can read is refused**: a secret's `mode` gets no `o` bit,
  whether the document states one or not (`0600` when it does not), because the
  issue asks for a root-only file.

### What was not decided here

- **DSC**, the other target with no secret channel: decided separately, as part
  2 of issue 271. The owner's direction is PowerShell SecretManagement as the
  channel.
- Whether the 300 s the compiled user-data waits becomes a plugin setting. It is
  a constant in the user-data, and Meridian's own wait for the boot allows a
  minute more before it fails the stage as timed out.

## Alternatives

- **Compile the value into user-data**, as cloud-init would a plain file. Rejected: any
  process that reaches the instance metadata service can read user-data, and a
  root-only file has no other source before the first boot.
