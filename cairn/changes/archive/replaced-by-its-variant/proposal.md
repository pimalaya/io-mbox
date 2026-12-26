---
cairn: change
id: replaced-by-its-variant
status: landed
created: 2026-12-07
---

# A replaced mbox is told by io-free's variant

## Why

The audit of 2026-12-06 found `replaced` (src/coroutine.rs) telling "the mbox was replaced behind its locks" by downcasting `FsError::Failed` to a `std::io::Error` of kind `StaleNetworkFileHandle`, under `cfg(feature = "std")`: the one host building that error was pimalaya-stream's `FsHost`, and a build without `std` failed with the filesystem error itself, a rewrite refused at its first copy-back write keeping its temporary file as if that write had landed. io-free, pushed the same day at 840cad1, added `FsError::Replaced` for it, and pimalaya-stream's `FsHost` answers it from its change replaced-path-and-random-host.

## What

- Cargo.lock takes io-free at 840cad1.
- `replaced` matches `FsError::Replaced`: the downcast, its two `cfg(feature = "std")` blocks and the note saying only a std build tells it are gone. Nothing else of the write path moves: `mbox_replaced` still asks that the refused request named the mbox.
- The docs of `MboxEntryAppendError::Replaced`, `MboxEntryUpdateError::Replaced` and the src/entry/update.rs header no longer say "a `std` build".
- The four pumps of the crate run `Mbox`, a vocabulary with no read request (filesystem, locks, clock, sleeps), over a dummy `ReadBuffer`: `MboxClientStd`'s `pump` (src/client.rs), the two test pumps beside it and the scripted host (src/coroutine/script.rs). They take io-free's `ReadBufferNone`, which allocates nothing, and `PUMP_BUFFER_SIZE` goes.

## Order

This change needs pimalaya-stream's `FsHost` answering `FsError::Replaced`: against the stream Cargo.lock pins today (f204308), a replaced mbox reaches `replaced` as the old std error and is no longer told. Stream is pushed first, then pimalaya-stream is re-locked here. Until then the crate is built with `--config 'patch.crates-io.pimalaya-stream.path="<stream copy>"'`.
