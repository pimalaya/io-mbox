---
cairn: log
change: pre-merge-review
landed: 2026-12-06
---

# Pre-merge review fixes

The coherence review of 2026-12-06 before the v1.0.0 merge. The dotlock wait no longer spins on a dotlock the exclusive create finds taken but no stat finds (a symbolic link to nothing, which `O_EXCL` refuses and the stat follows to nothing): it counts as a busy attempt and waits, so the timeout ends it; a dotlock removed by its owner between the two now costs one 100 ms wait. The same loop was in 0.2.0.

A replaced mbox stays std-only to tell apart: io-free's `FsError` has no variant meaning "this path no longer leads to the file you hold", `NotFound` would lie, and io-free is not changed for it. The spec now says what a build without `std` does: it still stops at the refused request and writes nothing more, but fails with the filesystem error, and a rewrite refused at its first copy-back write keeps its temporary file.

Errors are written by hand (crate-008), thiserror dropped; `MboxEntryUpdateError::Interrupted` and `TempLeft` no longer print their cause (crate-009). `MboxClientError`'s mbox variants are `MboxCreate`, `MboxDelete`, `MboxList` and `MboxRename`. MSRV 1.92, the family's one. The fuzz crate pins io-free, which it no longer resolved. The client spec names `mbox_resolve` and the direct std reads of `mbox_list_readable`.

Capabilities moved: write ("Every write is locked", "A write never reaches a file its locks do not cover"), client ("A client trait pair", "Each error says its own level" added).

Verified: `a_dotlock_that_cannot_be_found_counts_as_an_attempt` and `a_dangling_dotlock_link_ends_at_the_timeout` seen failing on the code before (the second still spinning after 5 s); the one-level assertion added to `abort_removes_dotlocks_and_keeps_a_temp_file_being_copied_back` seen failing with the old message. Left open: ruling 13's scripted host shape for tests, see the change's tasks.
