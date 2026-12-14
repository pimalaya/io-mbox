---
cairn: log
change: two-level-tests
landed: 2026-12-14
---

# Two-level tests

io-mbox follows GUIDELINES tests-002 and io-free's family rulings of 2026-12-14 (change family-two-level-tests): pure functions unit tested in src/, the public coroutines driven by hand from tests/ on one driver (ruling 10), integration on io-fs-std, io-mbox's lock host and io-time-std in temporary directories, or on real programs. The change stays active: questions 1 to 7 of its proposal wait on the owner.

- Testing capability: "Public-API tests live in tests/" and "Commands run on test catalogues" rewritten for the two levels; "Pure decisions of the lock host are unit tested" added.
- Moved to src/ (52): tests/format.rs whole (src/flag.rs 7, format.rs 5, from_line.rs 7, path.rs 6, store.rs 7, scan.rs 18), tests/index.rs `lookups`, tests/client.rs `a_busy_lock_is_found_under_any_write` (src/client/error.rs).
- Rewritten as unit tests (10): five append tests on `render` (src/entry/append.rs), `removing_a_duplicate_renumbers` on `renumber`, `a_replaced_mbox_is_found_under_any_write` and `a_changing_mbox_is_found_under_any_sync` on errors built by value, `abort_removes_dotlocks_and_keeps_a_temp_file_being_copied_back` as `an_interrupted_copy_back_names_its_temp_file_and_offset` (the abort and the kept temp file covered by tests/lock.rs `host::abort_removes_the_dotlocks_and_closes_the_locked_files` and tests/entry.rs `update::failed_copy_back_keeps_the_temp_file`), `a_temp_file_falls_back_to_the_system_directory` on `MboxSession::temp_dirs`.
- Policies (2 new unit tests): `MboxDotlock::owns` split from `is_at`, `held` extracted from `fcntl_lock`, behaviour unchanged.
- Fake tests rewritten by hand (3): the update's answers to a replaced mbox and to an interruption after the temp write (tests/entry.rs `update`), `abort_failed` (src/client.rs); the fake scenarios `Replace`, `update_replaced`, `replaced_once_locked`, `changing_on_every_pass` and `temps` deleted (about 150 lines).
- Deleted, duplicates (3): tests/integration.rs `a_name_leaving_the_root_is_refused`, `a_mailbox_cannot_be_named_after_a_side_file` (src/store.rs tests), `a_rewrite_leaves_no_temp_file_beside_the_mbox` (tests/entry.rs `update::rewrites_flags_in_place`).
- Added, integration on real programs (2, ignored like the interop test, run locally green): `a_dotlock_taken_by_procmail_blocks_a_write`, `io_mbox_reads_what_mail_rewrites`.
- Inline-qualified paths replaced by `use` (GUIDELINES crate-004) across src/, tests/, the example and README.md. No behaviour change.
- Left for the owner: the three client.rs D rows split with io-fs-std and the `hooked` and `watched` fakes two of them run on (question 6), `MemFs` (question 1), the optional extractions (questions 2 to 5), CI for the ignored tests (question 7), a Dovecot container.

Counts per binary, all features (default features alike), passed plus ignored, before then after: src/ unit 11 then 76; client.rs 14 then 6; corpus.rs 1+2 then 1+2; entry.rs 39 then 35; format.rs 50 then gone; index.rs 11 then 10; integration.rs 11 then 8; interop.rs 0+1 then 0+3; lock.rs 16 then 16; mbox.rs 10 then 10; doc examples 4+2, unchanged. Total 166 then 167: 3 deleted (D), 4 added (2 policy units, 2 interop).
