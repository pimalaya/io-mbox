---
cairn: tasks
change: pre-merge-review
---

- [x] Dotlock wait: a dotlock no stat finds counts as a busy attempt and waits. Tests seen failing on the code before: `lock::acquire::tests::a_dotlock_that_cannot_be_found_counts_as_an_attempt` (scripted host, "no step left for DotlockCreate"), and tests/integration.rs `a_dangling_dotlock_link_ends_at_the_timeout` (a real symbolic link to nothing, "the lock still spins: Timeout" after 5 s)
- [x] `lock::acquire::tests::waits_for_a_busy_dotlock_then_breaks_it_when_stale` gains the wait after its vanished dotlock, the behaviour changed on purpose
- [x] Replaced mbox: no `FsError` variant fits honestly without changing io-free; the std-only limit written into cairn/spec/write.md, `coroutine::replaced`, the `Replaced` variants and the src/entry/update.rs header
- [x] Errors by hand, thiserror dropped (Cargo.toml, fuzz/Cargo.lock); every `From` the derive generated kept, `?` and `MboxClient::run` needing them
- [x] `Interrupted` and `TempLeft` no longer print their cause. `client::tests::abort_removes_dotlocks_and_keeps_a_temp_file_being_copied_back` asserts the message does not repeat its source, seen failing with the old `{source}, temporary file kept at` message
- [x] `MboxClientError` mbox variants renamed `MboxCreate`, `MboxDelete`, `MboxList`, `MboxRename`
- [x] MSRV 1.92
- [x] fuzz/Cargo.toml: io-free git pin; fuzz/Cargo.lock re-locked (`cargo check --locked` passes)
- [x] cairn/spec/client.md: `mbox_resolve` and `mbox_list_readable`'s direct std reads
- [x] CHANGELOG folded: final-state entries, past-tense openings
- [x] Cargo.lock: io-free and pimalaya-stream on their pushed `coroutine-v2` heads, no path entry
- [ ] Ruling 13's scripted test host shape (`Step`, `Run`, `run`, as io-maildir and io-vdir have): not done here, tests only; the coroutine-v2 log records why the mbox script keeps its own shape
- [x] Fold, log, archive
