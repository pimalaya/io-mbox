---
cairn: change
id: two-level-tests
status: active
created: 2026-12-14
---

# Two levels of tests

## Why

GUIDELINES tests-002 (ruled 2026-12-14) and the family rulings 1 to 9 (io-free cairn/changes/family-two-level-tests): unit tests live in src/, touch no network and drive a coroutine by hand; integration tests live in tests/ and run production code through the public interface against real implementations, the operating system included (a temporary directory, a real peer). A hand-written peer or a module standing in for a host is a fake. A test installing a process-global instrument stays in tests/, alone in its binary. No test code in production files; a host failure policy is a pure decision with a unit test.

io-mbox talks to no provider: its peer is the filesystem and the kernel's locks. Under ruling 2 a test on io-fs-std and io-mbox's lock host in a temporary directory, through the public API, is an integration test (the operating system is the real implementation). The question of the first inventory ("is a tempdir live?") is answered: yes.

This revision replaces the inventory written before rulings 2, 5, 6, 8 and 9 and the correction on hand drivers. Old C rows driven through tests/scripted are H (hand driver, see below); old L rows are I; tests going through the `hooked` pump or the `watched` module of tests/client.rs are F or retargeted. No code moves until the open questions are ruled.

## Helpers read

- tests/scripted/mod.rs `host` and `script` (lines 1-334, 334 lines with `Ask`, `Reply` and the per-vocabulary adapters `fs` and `locks`): a `Pump` over `Mbox` resumed by the test, each yield answered in process by a closure or checked against a step list. A hand driver.
- tests/scripted/mod.rs `MemFs` (lines 336-436, 101 lines): files held in a `BTreeMap`, its `answer` method used as the closure of `host`. It computes replies (reads, ranged writes, truncates, renames) instead of returning canned ones, but it is no host module, sits in no `app!` catalogue and in no host loop of its own: it answers the yields of a pump the test resumes. Read as a hand driver with a stateful answer table (question 1).
- tests/entry.rs `mod update` `Run` trait and `memfs` (lines 495-561, 63 lines): a wrapper calling `host` with `MemFs::answer`. Hand driver.
- tests/on_disk/mod.rs `OnDisk` (48 lines): an `app!` catalogue over io-mbox's real lock host (`MboxLockHost`, io-fs-std underneath) and io-time-std, on a temporary directory. Real implementations: integration.
- tests/client.rs `hooked` (lines 229-279, 51 lines): a host loop over the real `MboxLockHost` and `TimeHostStd`, calling a hook before and after each request; the hook either answers a ranged read `Interrupted` itself or makes another program's move on disk (rename over the mbox, a byte rewritten) between two requests. A host loop with a hand-written stand-in for one answer: a fake under the correction.
- tests/client.rs `watched` and `watching` (lines 843-909, 67 lines): a module wrapping `MboxLockHost` inside an `app!` catalogue, recording the temporary file a rewrite created and answering ranged writes `Interrupted` on demand. A fake host module.
- tests/client.rs `replaced_once_locked` (547-568, 22 lines), `changing_on_every_pass` (680-712, 33 lines), `update_replaced` and `Replace` (281-358, 78 lines), `temps`, `replace`, `mode`, `temp_of` (210-227 and 911-935, 43 lines): scenarios over `hooked` or `watching`.

## Counts

167 test functions by grep: 12 in src/ (pure, closing their files: src/header.rs 4, src/scan.rs 3, src/entry/update.rs 2, src/index.rs 1, src/lock/acquire.rs 1), 155 in 9 binaries of tests/ (3 of them `#[ignore]`). The log of 2026-12-13 counts 167 passed and 5 ignored with the defaults, doc tests included; the count per binary is recorded by a run before the work (tasks.md).

| Binary | Tests | U | H | F | P | I | D |
|---|---|---|---|---|---|---|---|
| tests/format.rs | 50 | 50 | | | | | |
| tests/entry.rs | 39 | 6 | 33 | | | | |
| tests/lock.rs | 16 | | 12 | | 2 | 2 | |
| tests/client.rs | 14 | 5 | | 3 | | 3 | 3 |
| tests/index.rs | 11 | 1 | 10 | | | | |
| tests/integration.rs | 11 | | | | | 8 | 3 |
| tests/mbox.rs | 10 | | 10 | | | | |
| tests/corpus.rs | 3 (2 ignored) | | | | | 3 | |
| tests/interop.rs | 1 (ignored) | | | | | 1 | |
| Total | 155 | 62 | 65 | 3 | 2 | 17 | 6 |

No C, O, G or K row: io-mbox is a library (no orchestration of its own beyond `abort_failed`, see F), installs no global instrument, and every test fits a category. 52 of the 62 U rows are already pure tests of public items, sitting in tests/: they move as they are.

## Test code

### In production files

No `#[cfg(test)]` item outside a test module: the five `#[cfg(test)]` of src/ (src/header.rs:90, src/scan.rs:726, src/index.rs:79, src/lock/acquire.rs:228, src/entry/update.rs:951) each open the `mod tests` closing the file. No scripted host, fake, fixture builder or test-only constant in src/.

One surface may be there for tests only (question 3):

| File | Lines | Item | Read by | Removing it needs |
|---|---|---|---|---|
| src/lock/host.rs | 67-68 (2) | `pub fs: FsHostStd` on `MboxLockHost` | tests/lock.rs and tests/client.rs (`host.fs.release(path)` to check a locked file was closed; `Serve` on `locks.fs` in `hooked`); no caller in src/ outside host.rs, none in examples/ | a private field; the "closed" checks become unit tests on the `locked` list (P `held`) or go with the F tests |
| src/lock/host.rs | 83-263 (181, shared with the module's own use) | `pub fn` `dotlock_create`, `dotlock_refresh`, `dotlock_remove`, `fcntl_lock`, `fcntl_unlock`, `answer` | `Serve::serve` of host.rs, and tests/lock.rs `mod host`, tests/client.rs `hooked` | `pub(crate)` or private once the I tests go through the catalogue (`app.run` asking the lock vocabulary) |

### Fakes in tests/

| File | Lines | Item | Fate |
|---|---|---|---|
| tests/client.rs | 229-279 (51) | `hooked`, `Hook`: host loop over the real host with a hand-written answer injected | deleted with the F tests it serves |
| tests/client.rs | 281-358, 547-568, 680-712 (133) | `Replace`, `update_replaced`, `replaced_once_locked`, `changing_on_every_pass` | deleted |
| tests/client.rs | 843-909 (67) | `watched` module and `watching` catalogue | deleted |
| tests/client.rs | 210-227, 911-935 (43) | `temps`, `replace`, `mode`, `temp_of` | deleted, unless an I test keeps `temps` |

### Hand drivers in tests/ (not fakes, place open under Q6)

| File | Lines | Item | Used by |
|---|---|---|---|
| tests/scripted/mod.rs | 1-334 (334) | `Ask`, `Reply`, `host`, `script`, `IO`, the `fs` and `locks` adapters | every H row |
| tests/scripted/mod.rs | 336-436 (101) | `MemFs` | 28 H rows of tests/entry.rs (append 4, get 4, move 1, update 19), and the 6 U rows of that file today |
| tests/entry.rs | 495-561 (63) | `Run`, `memfs`, `unlocked` of `mod update` | the update H rows |

## Pure tests of tests/, moved as they are (U)

| From | Tests | Target test module |
|---|---|---|
| tests/format.rs `mod flag` | 7 | src/flag.rs |
| tests/format.rs `mod format` | 5 | src/format.rs |
| tests/format.rs `mod from_line` | 7 | src/from_line.rs |
| tests/format.rs `mod path` | 6 | src/path.rs |
| tests/format.rs `mod store` | 7 | src/store.rs |
| tests/format.rs `mod scan` | 18 | src/scan.rs (beside its 3) |
| tests/index.rs `index::lookups` | 1 | src/index.rs (`MboxIndex::get`, `messages`, `next_offset`); its sync through `host` becomes an index built by value |
| tests/client.rs `a_busy_lock_is_found_under_any_write` | 1 | src/client/error.rs (`MboxClientError::lock_busy`, `dotlock_denied`) |

## Classification

Categories: D duplicate (delete), U unit (rewrite against a pure function), H hand driver in tests/ (place under Q6), F fake-module test (rewrite by hand, as integration, or delete), P policy (extract a pure decision), I integration (keep, real thing named).

### tests/entry.rs

Helper column: `script` (step list), `host` (closure), `MemFs` (host with `MemFs::answer`), `Run` (the update wrapper over `MemFs`).

| Test | Cat | Helper | Reason | Target |
|---|---|---|---|---|
| append::appends_to_an_empty_file | U | MemFs | The bytes written are the rendering of each item (sender from `From:`, `>From` quoting, `X-Status`, final blank line). | `render` (src/entry/append.rs:331); the entry offsets stay checked by an H row |
| append::pads_the_previous_message | H | MemFs | The pad depends on the tail the coroutine reads before writing. | `mbox_entry_append`: tail `x`, `x\n`, `x\n\n`, `x\r\n\r\n` |
| append::refuses_a_file_that_is_no_mbox | H | MemFs | The head read decides `NotMbox`, no write asked. | `mbox_entry_append` |
| append::a_sender_too_long_for_the_from_line_is_replaced | U | MemFs | Sender replacement is rendering. | `render` |
| append::a_message_that_does_not_read_back_as_one_is_refused | H | MemFs | `Unreadable(1)` decided before any write. | `mbox_entry_append`; plus a U on `unreadable` (src/entry/append.rs:315) |
| append::content_length_variants | U | MemFs | `Content-Length` per format is rendering. | `render` with `MboxCl2`, `MboxCl` |
| append::crlf_messages_are_stored_with_lf | U | MemFs | Line-ending conversion. | `render`, `to_lf` |
| append::missing_file_releases_the_locks | H | script | Failure path: the file vanishes after the lock, the unlock asked. | `mbox_entry_append` |
| append::unexpected_replies_release_the_locks | H | script | Failure path: a denied read releases, an interrupted one does not. | `mbox_entry_append` |
| append::a_write_refused_as_replaced_reports_the_mbox_replaced | H | MemFs | `FsError::Replaced` and the releases asked after. | `mbox_entry_append` |
| append::a_from_line_without_date_takes_the_wall_clock_given | U | MemFs | The `From_` date comes from `now`. | `render(item, format, 86_400)` |
| get::reads_and_unquotes | H | MemFs | Chunked reads (1, 5, 4096) and unquoting. | `mbox_entry_get` |
| get::trailing_blank_lines_are_content | H | MemFs | Where the read stops. | `mbox_entry_get` |
| get::flag_changes_are_not_staleness | H | MemFs | A rewritten flag field is no staleness. | `mbox_entry_get` |
| get::moved_messages_are_stale | H | MemFs | Bytes moved give `Stale`. | `mbox_entry_get` |
| get::empty_entries_and_bad_replies | H | host | No request for an empty entry, a not-found read named. | `mbox_entry_get` |
| move::the_wall_clock_counts_from_the_start_of_the_coroutine | H | MemFs | The monotonic clock ages the source dotlock past its stale age. | `mbox_entry_move` |
| update::rewrites_flags_in_place | H | Run | Whole rewrite at chunks 1 to 8; the bytes are a header rewrite. | `mbox_entry_update`; optional U split (question 2) |
| update::clearing_flags_restores_the_original_bytes | H | Run | Round trip of a header rewrite. | same |
| update::removes_messages | H | Run | Removal and copy back. | same |
| update::removing_a_duplicate_renumbers | U | Run | Duplicate ids renumbered after a removal. | `renumber` (src/entry/update.rs:938) |
| update::unterminated_last_header | H | Run | Header with no final newline. | `mbox_entry_update`; optional U split |
| update::crlf_and_captured_headers | H | Run | CRLF kept in the rewritten fields. | same |
| update::no_op_edits_and_unknown_ids | H | Run | No write for a no-op, `MessageNotFound`, `NotFound`, empty file. | same |
| update::a_flag_write_keeps_the_mozilla_status_in_step | H | Run | `X-Mozilla-Status` follows the flags. | same |
| update::a_flag_write_keeps_the_mozilla_keys_in_step | H | Run | `X-Mozilla-Keys` follows the keywords. | same |
| update::a_flag_write_starts_from_the_flags_the_file_holds | H | Run | An old index, flags read again from the file. | `mbox_entry_update` |
| update::a_flag_write_cuts_the_fields_the_file_holds | H | Run | Field spans taken from the file. | `mbox_entry_update` |
| update::an_entry_the_file_no_longer_holds_is_stale | H | Run | `Stale`, nothing written, no temp file. | `mbox_entry_update` |
| update::a_long_rewrite_refreshes_its_dotlock | H | MemFs | A dotlock refresh every 256 reads. | `mbox_entry_update` |
| update::the_temp_file_is_asked_for_the_rewritten_tail | H | MemFs | Temp file `CreateNew`, private, only the tail copied back. | `mbox_entry_update` |
| update::captured_headers_follow_rewrites | H | MemFs | The returned index holds the rewritten header. | `mbox_entry_update` |
| update::failed_copy_back_keeps_the_temp_file | H | MemFs | A short temp read half way gives `Interrupted` naming it. | `mbox_entry_update` |
| update::a_copy_back_failing_before_its_first_write_removes_the_temp_file | H | MemFs | Temp file removal asked. | `mbox_entry_update` |
| update::a_copy_back_refused_as_replaced_reports_the_mbox_replaced | H | MemFs | `Replaced`, temp file removed. | `mbox_entry_update` |
| update::short_reads_remove_the_temp_file | H | MemFs | Short read of the mbox. | `mbox_entry_update` |
| update::the_temp_file_takes_a_free_name_beside_the_mbox_or_the_fallback | H | MemFs | Next free name, fallback on `PermissionDenied`, a configured directory never falls back. | `temp_create` (src/entry/update.rs:668) |
| range::copies_in_chunks | H | host | Each write at the next offset. | `range_copy` (src/range.rs) |
| range::short_reads_and_bad_replies_fail | H | host | `ShortRead`, nothing asked for zero bytes, named not-found. | `range_copy` |

### tests/index.rs (`mod sync`)

All ten drive `mbox_index_sync` through `host`, the reads answered from a byte slice by a local `run` closure: H.

| Test | Cat | Target |
|---|---|---|
| scans_then_reuses | H | `index_sync` (src/index/sync.rs:145) |
| appended_file_resumes | H | `index_sync` |
| rewritten_file_rebuilds | H | `index_sync` |
| shrinking_reads_stop_at_eof | H | `index_sync` |
| a_read_4_gib_before_the_end_is_a_whole_chunk | H | `index_sync`, meta at 4 GiB |
| missing_file_and_bad_reply | H | `index_sync` |
| a_file_changed_during_the_scan_rebuilds | H | `scan` (src/index/sync.rs:204) |
| growth_during_the_scan_keeps_the_index | H | `scan` |
| a_file_replaced_on_another_inode_during_the_scan_rebuilds | H | `scan` |
| a_file_changing_on_every_pass_fails_after_the_last | H | `scan`; the 3-pass budget could become a P `fn rescan(pass: u32, before: &MboxFileMeta, after: &MboxFileMeta) -> bool` (question 5) |

### tests/mbox.rs

All ten H through `script` (one, `list::walks_each_directory_once_whatever_links_lead_to_it`, through `host`): `create::creates_parent_then_file`, `create::refuses_existing_files` (`mbox_create`), `delete::removes_under_lock`, `delete::missing_and_bad_replies_unlock` (`mbox_delete`), `list::walks_the_tree`, `list::walks_each_directory_once_whatever_links_lead_to_it`, `list::missing_inbox_and_bad_replies`, `list::a_root_that_is_a_file_fails` (`mbox_list`), `rename::renames_into_a_new_parent`, `rename::refuses_missing_sources_and_existing_targets` (`mbox_rename`).

### tests/lock.rs

| Test | Cat | Reason | Target |
|---|---|---|---|
| acquire::takes_both_locks | H | Request order, `script`. | `mbox_lock_acquire` |
| acquire::skips_what_it_is_told | H | Skipped locks ask nothing. | same |
| acquire::waits_for_a_busy_dotlock_then_breaks_it_when_stale | H | Retry, sleep, stale break. | `dotlock` |
| acquire::gives_up_and_releases_the_dotlock | H | `FcntlBusy` releases the dotlock. | `mbox_lock_acquire` |
| acquire::retries_a_busy_fcntl_lock | H | Retry then success. | `fcntl` |
| acquire::busy_dotlock_times_out | H | Timeout. | `dotlock` |
| acquire::a_dotlock_that_cannot_be_found_counts_as_an_attempt | H | A dangling link counts as an attempt. | `dotlock`; the count is `max_attempts`, already a unit test |
| acquire::a_denied_dotlock_names_the_option | H | `DotlockDenied` and its message. | `dotlock` |
| acquire::a_failed_fcntl_lock_releases_the_dotlock_unless_interrupted | H | No release on an interrupted sleep. | `mbox_lock_acquire` |
| release::releases_in_reverse_order | H | Request order. | `mbox_lock_release` |
| release::skips_locks_not_held | H | Nothing asked for locks not held. | same |
| release::a_failed_unlock_still_removes_the_dotlock | H | Failure path. | same |
| host::a_dotlock_replaced_by_another_writer_is_left_alone | P | Refresh and remove a dotlock only while it is the file the host created (inode and pid). | split `MboxDotlock::is_at` (src/lock/host.rs) into its reads and `fn owns(&self, inode: Option<u64>, content: Option<&str>) -> bool` with a unit test; a short I keeps the real `create_new` and pid write in a tempdir |
| host::abort_removes_the_dotlocks_and_closes_the_locked_files | I | Real files removed and descriptors closed (tempdir). | stays; the "closed" check depends on question 3 |
| host::an_unlock_closes_the_locked_file_and_survives_its_removal | I | Unlock after the file was removed through the catalogue (tempdir). | stays |
| host::one_host_refuses_a_second_lock_of_a_file_it_locked | P | A second lock of a file held, by path or by device and inode, is busy. | `fn held(locked: &[MboxLocked], path: &str, id: Option<(u64, u64)>) -> bool` (src/lock/host.rs:160-172) with a unit test; a short I keeps the OFD conflict between two hosts |

### tests/client.rs

| Test | Cat | Today | Reason | Target |
|---|---|---|---|---|
| abort_removes_dotlocks_and_keeps_a_temp_file_being_copied_back | U | `OnDisk`, a `poll_fn` making the temp file unreadable | Left once the abort and the kept temp file are covered elsewhere is the error's message (temp file and offset named, source not repeated). | `Display` of `MboxEntryUpdateError::Interrupted` (src/client/error.rs, src/entry/update.rs); abort D by tests/lock.rs `host::abort_removes_the_dotlocks_and_closes_the_locked_files`, temp kept D by tests/entry.rs `update::failed_copy_back_keeps_the_temp_file` |
| a_replacement_during_a_locked_update_leaves_the_new_file_whole | F | `hooked` | The rewrite's answer to `Replaced` before filling, before and after the first copy-back write. | by hand: `mbox_entry_update` answering `Replaced` at the three points, the temp file removed or kept; host half D by io-fs-std tests/fs.rs `a_held_path_replaced_behind_the_host_reaches_no_other_file` |
| a_replacement_during_a_locked_append_leaves_the_new_file_whole | D | `hooked` | Coroutine and host halves covered. | tests/entry.rs `append::a_write_refused_as_replaced_reports_the_mbox_replaced`, io-fs-std tests/fs.rs `a_held_path_replaced_behind_the_host_reaches_no_other_file` |
| an_interrupted_rewrite_names_its_temp_file | F | `hooked` (answers a read `Interrupted`) | Once the temp file is written, an interrupted read gives `TempLeft` naming it, nothing more asked. | by hand: `mbox_entry_update`, ranged read answering `Interrupted` after the temp write |
| a_huge_stale_age_never_breaks_a_fresh_dotlock | I | `OnDisk`, a real dotlock file | `stale_secs = u64::MAX` must not overflow into a break, checked on a real dotlock. | stays; optional U `fn stale(now_secs: u64, mtime_secs: i64, stale_secs: u64) -> bool` (question 5) |
| a_root_that_is_a_file_fails_to_list | D | `OnDisk` | Covered by the hand-driven list test, whose not-found reply is io-fs-std's mapping of `NotADirectory`. | tests/mbox.rs `list::a_root_that_is_a_file_fails` (question 6) |
| a_busy_lock_is_found_under_any_write | U | pure | Moved as it is. | src/client/error.rs |
| a_replaced_mbox_is_found_under_any_write | U | `hooked`, `replaced_once_locked` | Tests `mbox_replaced` across error nestings; disk and replacing program only build the errors. | `MboxClientError::mbox_replaced`, errors built by value |
| a_changing_mbox_is_found_under_any_sync | U | `hooked`, `changing_on_every_pass` | Same for `mbox_changing`. | `MboxClientError::mbox_changing`, errors built by value |
| a_listing_leaves_out_files_that_are_no_mbox | I | `OnDisk` | The listing filter on real files: a file not opening on a `From_` line left out, an empty or unreadable one kept. | stays; a unit test needs the filter out of `run_traits!` (question 4) |
| a_listing_leaves_out_a_spool_that_is_a_directory | I | `OnDisk` | Same filter, a real spool directory. | stays |
| a_temp_file_is_private_and_beside_its_mbox | D | `watching` | The coroutine asks a private file beside the mbox or in `temp_dir`; the mode is io-fs-std's. | tests/entry.rs `update::the_temp_file_is_asked_for_the_rewritten_tail`, `update::the_temp_file_takes_a_free_name_beside_the_mbox_or_the_fallback`, io-fs-std tests/fs.rs `a_private_file_is_its_owner_alone` |
| a_temp_file_falls_back_to_the_system_directory | U | `watching` | The fallback is covered by tests/entry.rs `update::the_temp_file_takes_a_free_name_beside_the_mbox_or_the_fallback`; left is the session passing its fallback only when no `temp_dir` is set. | `MboxSession::temp_dirs` (src/client.rs:142) |
| a_failed_write_command_drops_the_locks_it_left | F | `watching` (answers ranged writes `Interrupted`) | A failed write command asks `MboxLocksAbort`, a successful one does not. | by hand: `abort_failed` (src/client.rs:476, private async fn) in src/client.rs's test module, answering the abort yield; the host's abort D by tests/lock.rs `host::abort_removes_the_dotlocks_and_closes_the_locked_files` |

### tests/integration.rs, tests/corpus.rs, tests/interop.rs

All on `OnDisk` in a temporary directory, or on real tools: the real thing is the filesystem and the kernel locks.

| Test | Cat | Real thing | Note |
|---|---|---|---|
| integration::end_to_end | I | tempdir | Every command in sequence, a delivery behind the client's back. |
| integration::a_move_keeps_a_message_whose_sender_no_from_line_can_carry | I | tempdir | A 4070-byte sender moved through the commands; the rendering half is the U `render` test. |
| integration::a_name_leaving_the_root_is_refused | D | | tests/format.rs `store::a_name_leaving_the_root_does_not_resolve` (moved to src/store.rs) |
| integration::a_listing_walks_each_directory_once | I | tempdir, real symbolic links | Canonicalized by io-fs-std; the walk itself is H in tests/mbox.rs. |
| integration::a_mailbox_cannot_be_named_after_a_side_file | D | | tests/format.rs `store::a_name_of_a_side_file_does_not_resolve`, `store::outside_paths_have_no_name` |
| integration::a_rewrite_leaves_no_temp_file_beside_the_mbox | D | | tests/entry.rs `update::rewrites_flags_in_place` (temp file removed) |
| integration::busy_dotlock_blocks_writers | I | tempdir, an aged dotlock | |
| integration::a_dangling_dotlock_link_ends_at_the_timeout | I | tempdir, a dangling link | `create_new` refusing and the stat finding nothing are filesystem facts. |
| integration::busy_fcntl_lock_blocks_writers | I | kernel locks | OFD lock against a classic POSIX lock taken through libc by the test. |
| integration::unwritable_spool_directory_names_the_option | I | tempdir, mode 0555 | `EACCES` reaching `DotlockDenied`. |
| integration::concurrent_delivery_is_never_lost | I | kernel locks | A thread delivering under the real locks through libc. |
| corpus::fixtures | I | tempdir, 13 committed fixtures | Six invariants through the commands. |
| corpus::corpus (ignored) | I | downloaded public archives | Needs tests/corpus/fetch.sh (about 20 MB, SHA-256 pinned). |
| corpus::large_file_streams (ignored) | I | a 200 MB file | |
| interop::formail_and_mail_read_what_io_mbox_writes (ignored) | I | formail, GNU mailutils | |

## Integration gaps (ruling 8)

io-mbox has no account or container peer among the family's (Stalwart, Radicale, maddy, 3proxy speak no mbox). The gaps are against real local programs:

- A real delivery agent writing under the locks while io-mbox rewrites: today the foreign writer of `concurrent_delivery_is_never_lost` and `busy_fcntl_lock_blocks_writers` is a thread of the test calling libc. procmail (`formail -ds` or procmail's own lockfile), GNU mailutils `mail` appending to the spool, or `dotlockfile` (liblockfile) from nix would be the real peer.
- Programs writing what io-mbox reads: interop only checks formail and GNU mail reading io-mbox's output. The reverse (mutt or mailutils writing flags, `Status`/`X-Status`, then io-mbox syncing and updating) has only the committed fixtures.
- Dovecot's mbox driver (`X-IMAPbase`, `X-UID`, `Content-Length`, its dotlock and fcntl settings) in a local container: io-mbox writing while Dovecot serves the same file over IMAP, and the reverse. Needs a Dovecot container the family does not have yet.
- The three ignored tests are run by no CI job (.github/workflows/tests.yml); question 7.

## Questions for the owner

1. `MemFs` (tests/scripted/mod.rs:336-436) answers each yield of a hand-resumed pump from files held in memory, computing replies rather than replaying canned ones. It is no host module, no catalogue, no host loop of its own, so this revision reads it as part of a hand driver (H). Confirm, or rule it a fake: then 28 H rows of tests/entry.rs need rewriting as step lists, the update tests at chunk sizes 1 to 8 running to hundreds of steps (see question 2).
2. The rewrite's content assertions (flags written, Mozilla fields kept in step, CRLF kept, removals renumbered) could move onto pure functions extracted from `update` (src/entry/update.rs:458-599): `fn plan(index: &MboxIndex, edits: &BTreeMap<String, MboxEntryUpdateEdit>) -> Result<Vec<Piece>, MboxEntryUpdateError>` and `fn header_rewrite(header: &[u8], flags: &MboxFlags, spans: &[MboxSpan], crlf: bool) -> Vec<u8>`. Worth doing alongside the H tests, or only if `MemFs` is ruled a fake?
3. `MboxLockHost`'s `pub fs` field and its `pub` lock methods: public API, or surface for the tests? If for the tests, they go private (the I tests then reach the locks through `app.run`).
4. The listing filter of `mbox_list_readable` (src/client.rs:275-297) lives inside `run_traits!` and has only I tests. Extract it as a pure `fn listed(spool: bool, meta: Option<FsKind>, head: Option<&[u8]>) -> bool` with a unit test, or leave the I tests as its only cover?
5. Optional P extractions where the H or I test already covers the behaviour: `rescan` (the 3-pass budget of `scan`) and `stale` (the dotlock stale age, overflow-safe). Wanted, or are the H and I rows enough?
6. D rows whose cover is split between io-mbox's hand-driven test and io-fs-std's tests (the replaced descriptor, the private mode, `NotADirectory`): io-fs-std's test is read as enough cover for the host half, so `a_root_that_is_a_file_fails_to_list` and the two replacement and temp-file rows go. Ruling 8 values integration; keep any of them as I instead?
7. The ignored tests (`corpus`, `large_file_streams`, `interop`): wire them into CI (fetch.sh with its pinned hashes, formail and mailutils from nix), keep them manual, or drop them?
8. Q6 (family): the 65 H rows and their drivers (tests/scripted 436 lines, the update wrapper 63 lines) move to src/ (driver copied per test module, thirteen src files, or kept once per crate) or stay in tests/. Not decided here.
