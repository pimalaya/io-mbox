---
cairn: tasks
change: two-level-tests
---

# Tasks

- [ ] Owner rulings: family Q6 answered by io-free's ruling 10 (the 65 H rows stay in tests/ on the one hand driver, tests/scripted/mod.rs and the update `Run` wrapper; nothing moved). Open: question 1 (`MemFs` as hand driver, read as one, its 28 rows untouched), 2 (`plan` and `header_rewrite`), 3 (`MboxLockHost`'s `pub fs` and lock methods), 4 (the listing filter), 5 (`rescan`, `stale`), 6 (the three client.rs D rows split with io-fs-std), 7 (the ignored tests in CI).
- [x] delta.md: spec/testing.md "Public-API tests live in tests/" and "Commands run on test catalogues" MODIFIED, "Pure decisions of the lock host are unit tested" ADDED.
- [x] Record the test count per binary before the work (in the log entry).
- [x] Move the 52 pure U tests as they are: tests/format.rs into src/flag.rs (7), format.rs (5), from_line.rs (7), path.rs (6), store.rs (7), scan.rs (18, beside its 3, the duplicate `nested` helper dropped, `DEPTH_CAP` taken from the crate); `index::lookups` into src/index.rs; `a_busy_lock_is_found_under_any_write` into src/client/error.rs.
- [x] Write the 10 other U tests: `render` (5, in src/entry/append.rs, the entries checked by scanning the rendered bytes), `renumber` (`removing_a_duplicate_renumbers`), `mbox_replaced` and `mbox_changing` with errors built by value (src/client/error.rs), the `Interrupted` message (`an_interrupted_copy_back_names_its_temp_file_and_offset`, src/entry/update.rs, replacing `abort_removes_dotlocks_and_keeps_a_temp_file_being_copied_back`), `MboxSession::temp_dirs` (`a_temp_file_falls_back_to_the_system_directory`, src/client.rs); the tests they replace deleted.
- [x] P: `MboxDotlock::is_at` split into its reads and `owns`, `held` extracted from `MboxLockHost::fcntl_lock` (behaviour unchanged), each with a unit test in src/lock/host.rs; the two I tests of tests/lock.rs kept whole (they already are the real `create_new` and the OFD conflict).
- [x] F rewrites by hand: `a_replacement_during_a_locked_update_leaves_the_new_file_whole` and `an_interrupted_rewrite_names_its_temp_file` in tests/entry.rs `update` (`Replaced` answered at the fill, the copy back and half way; `Interrupted` after the temp write), `a_failed_write_command_drops_the_locks_it_left` on `abort_failed` in src/client.rs's test module; the three F tests deleted.
- [x] Delete the D rows not bound to a question: tests/integration.rs `a_name_leaving_the_root_is_refused`, `a_mailbox_cannot_be_named_after_a_side_file`, `a_rewrite_leaves_no_temp_file_beside_the_mbox`.
- [ ] D rows of tests/client.rs bound to question 6, left: `a_replacement_during_a_locked_append_leaves_the_new_file_whole` (on `hooked`), `a_root_that_is_a_file_fails_to_list`, `a_temp_file_is_private_and_beside_its_mbox` (on `watching`).
- [x] Delete the fakes of tests/client.rs no test needs any more: `Replace`, `update_replaced`, `replaced_once_locked`, `changing_on_every_pass`, `temps` (about 150 lines). `hooked`, `Hook`, `replace`, `watched`, `watching`, `mode`, `temp_of` stay for the question 6 rows.
- [x] H rows: stay in tests/ (ruling 10).
- [ ] Optional per rulings: listing filter (question 4), `rescan` and `stale` (question 5), `MboxLockHost`'s surface (question 3).
- [x] Integration gaps on real programs: tests/interop.rs `a_dotlock_taken_by_procmail_blocks_a_write` (procmail's `lockfile`) and `io_mbox_reads_what_mail_rewrites` (GNU mail deleting a message), ignored as the interop test is, run locally with procmail and mailutils from nix (3 passed).
- [ ] Integration gaps left: Dovecot's mbox driver (no container in the family), CI for the ignored tests (question 7).
- [x] Inline-qualified paths replaced by `use` (GUIDELINES crate-004): `io_free::app!` and `io_free::run_traits!` in src/client.rs, the doc examples, tests, the example and README.md; `serde::` derives, `std::path`, `mail_parser` in src/; `io_fs`, `core::time`, `std::os::unix::fs::symlink`, `std::sync::mpsc`, `std::thread`, `std::mem` and `io_free::pump::Answer` in tests/. Left: `libc::` FFI paths, the module paths inside `app!` and `vocab!`.
- [x] Record the test count per binary after the work (in the log entry).
- [x] Docs: CONTRIBUTING.md interop line, the headers of tests/scripted/mod.rs, tests/client.rs, tests/entry.rs, tests/lock.rs, tests/mbox.rs, tests/index.rs, tests/interop.rs.
- [x] Spec folded (testing), log written (cairn/log/2026-12-14-two-level-tests.md).
- [ ] Change archived once the owner rows are done.
- [x] Gate: fmt, clippy on all targets with warnings denied (all features, none, `client`, `std`, default), tests (all features, default, none), `cargo deny check`, cairn/verify.sh.

## D covers

None in another family repository: the three D rows whose cover is io-fs-std's tests are left for question 6.
