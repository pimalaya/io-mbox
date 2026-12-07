---
cairn: tasks
change: replaced-by-its-variant
---

- [x] Cargo.lock: io-free on 840cad1, its source line alone
- [x] Tests first, a scripted host answering `FsError::Replaced` with no std error behind it: `entry::append::tests::a_write_refused_as_replaced_reports_the_mbox_replaced` (the append fails as `Replaced`, the file untouched, the fcntl lock and the dotlock released) and `entry::update::tests::a_copy_back_refused_as_replaced_reports_the_mbox_replaced` (the rewrite fails as `Replaced`, its temporary file removed, the mbox untouched). Both seen failing on a copy of the code before, re-locked on io-free 840cad1, without the `std` feature (`--no-default-features --features client`) and with the defaults: the append failed as `Fs(MboxFsError { path: "mbox", source: Replaced })`, the rewrite as `Interrupted { source: Copy(Fs(..)), temp: ".io-mbox-0-0", .. }`
- [x] `replaced` matches `FsError::Replaced`; the downcast, its `cfg(feature = "std")` blocks and the std-only note removed
- [x] Docs: `MboxEntryAppendError::Replaced`, `MboxEntryUpdateError::Replaced`, the src/entry/update.rs header
- [x] No other place built or expected the std error: the scripted host never did, and the tests of src/client.rs run the real `FsHost`
- [x] `ReadBufferNone` at the four pumps over `Mbox`, a vocabulary with no read request: `pump` in src/client.rs (`PUMP_BUFFER_SIZE` removed), `temp_of` and `hooked` in its tests, `host` in src/coroutine/script.rs
- [x] CHANGELOG, cairn/spec/write.md
- [x] Gate, built against the stream copy carrying replaced-path-and-random-host through a `--config` path override: fmt, clippy on all targets with warnings denied (all features, and `client` alone), the suite with all features, the lib tests under `client` alone, the no_std and `client` builds
- [x] Cargo.lock: pimalaya-stream on 89f7870, which carries replaced-path-and-random-host. Against the stream pinned before (f204308) three tests of src/client.rs failed, as they must (`a_replaced_mbox_is_found_under_any_write`, `a_replacement_during_a_locked_append_leaves_the_new_file_whole`, `a_replacement_during_a_locked_update_leaves_the_new_file_whole`): that `FsHost` still answered the std error
- [x] Fold, log
