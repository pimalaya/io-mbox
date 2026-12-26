---
cairn: log
change: replaced-and-changing-told-apart
landed: 2026-12-06
---

# A replaced or changing mbox is told apart

The audit of 2026-12-06 found Himalaya listing by hand the nestings of two errors it answers with a retry: five for an mbox replaced behind the locks of a write, three for an mbox an index sync gave up on as changing. A new composing coroutine here would have compiled there and lost the answer.

The errors now answer themselves, as they do for the locks. `mbox_replaced` (append, update, copy, move and client errors) and `mbox_changing` (index sync, update, move and client errors) give the path of the mbox, none otherwise, each error answering for itself and for the errors it wraps in a match naming every variant, so a new variant or a new coroutine of the client error does not compile until it answers. `MboxEntryUpdateError::Interrupted` and `TempLeft` answer none to both: their temporary file comes first, and Himalaya's lists did not look inside them either. Nothing else moved: no rename, no removal, no message.

Two tests in src/client.rs run the real coroutines on `FsHost` and `MboxLockHost`, another program replacing the mbox once locked or rewriting it in place on every pass of the scan, and turn each error into the client error as `run` does: the eight nestings Himalaya lists answer with the right path (the source or the target of a move), a rewrite stopped half way through its copy back and a sync of a missing file answer none. Both were seen failing on the missing methods, then on two wrong arms tried on purpose (`Interrupted` looking inside its source, `Sync` answering none).

Himalaya's switch (`is_replaced` and `is_changing` of its src/mbox/client.rs) is left to its own change.

Capabilities moved: client (a replaced or changing mbox is told apart, added).
