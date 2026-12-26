---
cairn: delta
change: the-app-catalogue
---

The full text of each requirement is in the folded spec; this delta names what moved.

## ADDED Requirements

In client:

- "Commands extend the runners": `MboxRun` and `MboxRunAsync` from `run_traits!`, bound by `MboxClientIo`, the commands by path and by name (`MboxSession`), `now` given to every write, `mbox_list_readable` reading through the catalogue; no client building its own host.
- "The lock host is a filesystem module": the lock requests route to `slot::Fs`; `MboxLockHost` serves `MboxFs` through its `FsHostStd`, exported as `lock::host::{Module, Slot}`.

In testing:

- "Commands run on test catalogues": tests/on_disk/mod.rs, modules wrapping the lock host, hooked pumps over `Mbox`.

## MODIFIED Requirements

In client:

- "fcntl locks conflict with MTAs": the descriptor comes from `FsHostStd::hold`.
- "A failed run cleans up but keeps recoverable data": a failed write command asks `MboxLocksAbort`.
- "The temporary file of a rewrite is private and beside the mbox": the fallback comes from the session.
- "Listing leaves out files that are no mbox": the listing command.
- "One writer per mbox per lock host": `abort` also answers `MboxLocksAbort`.
- "Each error says its own level": `IndexSync` among the example variants, `LockAcquire` gone.

In write:

- "A write never reaches a file its locks do not cover": io-free-hosts' `FsHostStd` answers `FsError::Replaced`.

## REMOVED Requirements

In client:

- "A client trait pair": `MboxClient`, `MboxClientAsync` and `MboxClientStd` are gone.
