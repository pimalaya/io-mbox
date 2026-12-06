---
cairn: change
id: pre-merge-review
status: landed
created: 2026-12-06
---

# Pre-merge review fixes

## Why

The coherence review of 2026-12-06, run before `coroutine-v2` is squash-merged and released as v1.0.0, found four things in this crate: the dotlock wait spinning at full CPU on a dotlock no stat finds (a symbolic link to nothing), never reaching its timeout; the rule "a write never reaches a file its locks do not cover" telling the refusal apart only under `std`, which the spec did not say; errors still derived with thiserror, two of them printing the error they wrap (crate-008 and crate-009); and the client error's mbox variants (`Create`, `Delete`, `List`, `Rename`) naming no target. The owner ruled the same day that the family has one MSRV, 1.92.

## What

- src/lock/acquire.rs: a dotlock the exclusive create finds taken but no stat finds counts as a busy attempt and waits, so the timeout ends the wait.
- No host-neutral signal for a replaced mbox: io-free's `FsError` holds `NotFound`, `AlreadyExists`, `PermissionDenied`, `Interrupted` and `Failed`, and none says "this path no longer leads to the file you hold" honestly (`NotFound` would read as a missing mbox, and the file may still be there under that path, replaced). io-free stays as it is, and the spec and docs state the std-only limit.
- Every error written by hand, thiserror dropped; `MboxEntryUpdateError::Interrupted` and `TempLeft` say their own level, their cause returned by `source()` alone.
- `MboxClientError::{Create, Delete, List, Rename}` renamed `MboxCreate`, `MboxDelete`, `MboxList`, `MboxRename` (Target_Verb, the target being the mbox).
- `rust-version = "1.92"`.
- fuzz/Cargo.toml pins io-free on its git branch, without which the fuzz crate no longer resolved.
- cairn/spec/client.md: the naming sentence names `mbox_resolve` and says `mbox_list_readable` reads with std directly, outside the hosts.

Consumers: Himalaya matches `MboxClientError::Create` in src/mbox/backend.rs and follows the rename.
