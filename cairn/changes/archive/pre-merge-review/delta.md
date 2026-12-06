---
cairn: delta
change: pre-merge-review
---

The write requirements fold into cairn/spec/write.md, the client ones into cairn/spec/client.md.

## ADDED Requirements

### Requirement: Each error says its own level

Every error SHALL be written by hand, its `Display` saying its own level only and the error it wraps returned by `source()` alone. An error forwarding a coroutine's (a client error variant, a `Lock`, `Unlock`, `Sync`, `Copy` or `Fs` variant) SHALL forward both its message and its source. The client error's variants SHALL be named after the coroutine they carry, Target_Verb without the crate prefix (`MboxCreate`, `EntryAppend`, `LockAcquire`).

#### Scenario: A rewrite failing during its copy back

- GIVEN a rewrite whose copy back over the mbox fails on a filesystem request
- WHEN its error is printed
- THEN the message names the temporary file kept and the mbox, and the filesystem failure is its source, not part of its message

## MODIFIED Requirements

### Requirement: Every write is locked

Adds, after the stale age: "A dotlock the exclusive create finds taken but no stat finds (removed since, or a symbolic link to nothing) SHALL count as a busy attempt and wait as one, so the timeout ends the wait." And the scenario:

#### Scenario: A dotlock that is a link to nothing

- GIVEN `<file>.lock` a symbolic link to a missing file
- WHEN an append waits for the dotlock up to a zero timeout
- THEN it fails as the dotlock busy at the timeout, without spinning

### Requirement: A write never reaches a file its locks do not cover

Adds a paragraph: "Telling that refusal apart is std-only: io-free's `FsError` has no host-neutral variant for it, and the `io::Error` kind is readable only in a build with the `std` feature. A build without it (an io-free host on `client` alone) still stops at the refused request, writes nothing more and releases its locks, the host refusing the write being what keeps the file untouched, but fails with the filesystem error itself, and a rewrite whose copy back was refused at its first write keeps and names its temporary file as if that write had landed."

### Requirement: A client trait pair

The naming sentence ends: "`mbox_resolve` giving the path a name resolves to and `exec` running a coroutine from `&self` as `run` does. `mbox_list_readable` SHALL read the first bytes of each listed file and the spool's metadata with std directly, outside the hosts, as a filter over the listing coroutine's result."

## REMOVED Requirements
