---
cairn: log
change: coroutine-v2
landed: 2026-12-06
---

# The coroutines onto io-free

Wave 3 of io-free's cairn/changes/family-migration, under the owner rulings of 2026-12-05 (a full port, files through io-free's filesystem group, the clock as a parameter, the trait pair with `run`, git pins on the `coroutine-v2` branches) and io-free's cairn/changes/family-alignment rulings 10, 11 and 13. Capabilities moved: coroutine (new), client, write, index.

## What landed

- Every coroutine is an `async fn` taking borrowed arguments: `mbox_index_sync`, `mbox_entry_get`, `mbox_entry_append`, `mbox_entry_update`, `mbox_entry_copy`, `mbox_entry_move`, `mbox_range_copy`, `mbox_lock_acquire`, `mbox_lock_release`, `mbox_create`, `mbox_delete`, `mbox_list`, `mbox_rename`. The `MboxCoroutine` trait, the `MboxYield`/`MboxReply` vocabulary, `MboxFileKind` and the `UnexpectedArg` errors are gone; each error gained an `Fs` variant, `MboxFsError`, naming the path.
- Files go through io-free's filesystem group, one path per request. The locks are a group of their own, `MboxLocks`, answered by `lock::host::MboxLockHost` (`std`), which takes the fcntl lock on the descriptor `FsHost::hold` gives and releases it by closing it; `MboxLockHost::abort` cleans up the locks of a failed run. A denied dotlock is `MboxLockAcquireError::DotlockDenied`, given by the client error through `dotlock_denied`.
- The wall clock is a parameter, `now`; between two lock attempts the acquire counts on with io-free's `TimeNow` and waits with `TimeSleep`. `WantsTime` and `WantsSleep` are gone.
- The temporary file of a rewrite is created by the coroutine itself, private, beside the mbox or in the configured or fallback directory, named `.io-mbox-<now in nanoseconds>-<n>`; the cleanup of the std driver moved into the coroutine.
- The `client` feature carries the `MboxClient`/`MboxClientAsync` pair, `MboxClientError` and `IO` without `std`; the `std` feature carries `MboxClientStd`, the std client renamed, its methods by mailbox name named after the trait operation they run (owner ruling of 2026-12-06: `mbox_list_readable`, `mbox_create_by_name`, `index_sync_by_name`, `entry_get_by_name`, `entry_get_by_id`, `entry_append_by_name`, `entry_update_by_name`, `entry_copy_by_name`, `entry_move_by_name`, `mbox_resolve` and the rest), `exec` running a coroutine from `&self`.
- Tests run on a scripted host, src/coroutine/script.rs (`script`, `host`, `MemFs`); every unit test of master is ported to it, and the integration, corpus and interop suites run on `MboxClientStd`, unchanged but for the client's name and `dotlock_denied`.

## Capabilities moved

- coroutine: new cairn/spec/coroutine.md, with "Coroutines are io-free futures over the filesystem group", "The wall clock is a parameter" and "An interrupted coroutine stops at once".
- client: "fcntl locks conflict with MTAs" (the descriptor `FsHost::hold` gives), "A failed run cleans up but keeps recoverable data" (the coroutine releases and removes, the host restores a failed append), "The temporary file of a rewrite is private and beside the mbox" (the fallback directory, the name), "A dotlock is only touched while it is this run's" (the lock host), "A denied dotlock names the option" replaced; "A client trait pair", "One writer per mbox per lock host" and "A root that is a file fails to list" added.
- write: "Appends pad and quote" (the wall clock given) and "Every write is locked" (a huge stale age saturates, with its scenario) replaced; "A write never reaches a file its locks do not cover" added.
- index: "Sync scans only what changed" replaced (growth keeps the index, a changed scanned part rescans, three passes at most, then `MboxIndexSyncError::Changing`), with three scenarios.

## Review findings fixed (fresh review, 2026-12-06)

Each fix has a regression test seen failing on the code before it, as tasks.md records.

- HIGH: a write never reaches a file its locks do not cover. pimalaya-stream's `FsHost` refuses a request on a held path that leads to another file; an append and an update meeting it stop, release their locks and fail with the new `Replaced` variants, keeping the temporary file exactly when the copy back wrote. Tests `a_replacement_during_a_locked_update_leaves_the_new_file_whole` and `a_replacement_during_a_locked_append_leaves_the_new_file_whole`.
- MEDIUM: `MboxLockHost::fcntl_lock` answers busy a second lock of a file it locked. Test `one_host_refuses_a_second_lock_of_a_file_it_locked`.
- MEDIUM, pre-existing: a stale age above `i64::MAX` saturates. Test `a_huge_stale_age_never_breaks_a_fresh_dotlock`, also failing on master's code.
- LOW-MEDIUM: a rewrite interrupted once its temporary file exists names it (`MboxEntryUpdateError::TempLeft`). Test `an_interrupted_rewrite_names_its_temp_file`.
- LOW: a sync checks the file again after its scan and rescans when the part already scanned may have changed. Tests `a_file_changed_during_the_scan_rebuilds`, `a_file_replaced_on_another_inode_during_the_scan_rebuilds`, `growth_during_the_scan_keeps_the_index`.
- LOW: the monotonic origin of the wall clock is read first thing in the coroutine, a move's copy counted. Test `the_wall_clock_counts_from_the_start_of_the_coroutine`.
- LOW: a store root that is a file fails to list (`MboxListError::NotDir`), as master did. Tests `a_root_that_is_a_file_fails`, `a_root_that_is_a_file_fails_to_list`.
- LOW, tests: `abort_removes_dotlocks_and_keeps_a_temp_file_being_copied_back` runs end to end through `MboxClientStd::exec` and the real `FsHost`.
- Coordinator, 2026-12-06: a sync scans three times at most (`SCAN_PASSES`), then fails with the new `MboxIndexSyncError::Changing` (test `a_file_changing_on_every_pass_fails_after_the_last`); growth alone keeps the index, after the first bound made `concurrent_delivery_is_never_lost` fail intermittently with `Changing` (seen on the 3rd of 15 runs at `--test-threads=10`).

## Verification

As tasks.md records: the master snapshot (142 tests, clippy clean), every unit test of master ported to the scripted host, the regression test of each review fix seen failing before it, and the trait pair building with `--no-default-features --features client`.

## Left open

- The ignored suites were not run: tests/corpus.rs (needs tests/corpus/fetch.sh, network) and tests/interop.rs (needs formail and GNU mail).
- The fuzz target fuzz/fuzz_targets/scan.rs was not built (scanner only, untouched; its own lockfile would need the io-free git pin).
- For the owner (INFO, not proven): a write that succeeded followed by a failed release returns `Unlock`, so a retry duplicates the append (same in master); after an `Interrupted` copy back the locks are released and the documented recovery could cut later deliveries (same in master); the temporary file is reopened by path on every request, so in a shared `temp_dir` without the sticky bit a peer could swap it; with classic POSIX locks another `FsHost` in the same process opening the mbox drops the lock, now on every read; the four doctests and `cargo build --all-targets --no-default-features --features std` fail without the `parser` feature (pre-existing).
- Himalaya src/mbox moves in its own wave-4 port; the archived change's tasks.md lists what it must change.
