---
cairn: change
id: replaced-and-changing-told-apart
status: landed
created: 2026-12-06
---

# A replaced or changing mbox is told apart

## Why

An application asks two questions of a failed operation to offer a retry: was the mbox replaced behind the locks of a write (`MboxEntryAppendError::Replaced`, `MboxEntryUpdateError::Replaced`), and did an index sync give up on an mbox that kept changing (`MboxIndexSyncError::Changing`). Both sit at the bottom of whatever coroutine composed the write or the sync, so the audit of 2026-12-06 found Himalaya listing the nestings by hand, five for the first and three for the second (`EntryMove(Copy(Append(Replaced)))` and the like). A new composing coroutine here would compile there and silently lose the answer. The crate already owns such questions for the locks, `lock_busy` and `dotlock_denied`.

## What

- `mbox_replaced(&self) -> Option<&MboxFsPath>` on `MboxEntryAppendError`, `MboxEntryUpdateError`, `MboxEntryCopyError`, `MboxEntryMoveError` and `MboxClientError`: the mbox a write found replaced, whichever coroutine ran it. In a move it tells the source from the target.
- `mbox_changing(&self) -> Option<&MboxFsPath>` on `MboxIndexSyncError`, `MboxEntryUpdateError`, `MboxEntryMoveError` and `MboxClientError`: the mbox a sync gave up on as changing.
- Each error answers for itself and for the errors it wraps, in a match naming every variant, no wildcard arm: an error gaining a variant, or `MboxClientError` a coroutine, does not compile until it answers.
- Name and shape follow `dotlock_denied`: the thing and its state, giving the path, none otherwise.
- `MboxEntryUpdateError::Interrupted` and `TempLeft` answer none to both, whatever they wrap: their temporary file is to recover or remove first, a retry is not enough. Himalaya's lists do not look inside them either, so its answers do not move.

Additive only: no rename, no removal, no message changed. The methods of the coroutine errors need no feature, those of the client error come with `client`.

## Consumers

Himalaya can replace `is_replaced` and `is_changing` of its src/mbox/client.rs with `err.mbox_replaced().is_some()` and `err.mbox_changing().is_some()`. It is not part of this change.
