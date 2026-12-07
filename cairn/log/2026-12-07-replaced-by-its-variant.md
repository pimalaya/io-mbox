---
cairn: log
change: replaced-by-its-variant
landed: 2026-12-07
---

# A replaced mbox is told by io-free's variant

`replaced` (src/coroutine.rs) told an mbox replaced behind its locks by downcasting `FsError::Failed` to a `std::io::Error` of kind `StaleNetworkFileHandle`, under `cfg(feature = "std")`. It now matches io-free's `FsError::Replaced` (io-free 840cad1, 2026-12-06), which pimalaya-stream's `FsHost` answers from its change replaced-path-and-random-host. The downcast, its two cfg blocks and the note saying only a std build tells it are gone, and so is the difference between the two builds: without the `std` feature an append or a rewrite fails as `Replaced` too, and a rewrite refused at its first copy-back write removes its temporary file where it kept and named it. `mbox_replaced` still asks that the refused request named the mbox. The docs of both `Replaced` variants and the src/entry/update.rs header no longer say "a `std` build".

Two tests on the scripted host, which answers `FsError::Replaced` with no std error behind it: `entry::append::tests::a_write_refused_as_replaced_reports_the_mbox_replaced` and `entry::update::tests::a_copy_back_refused_as_replaced_reports_the_mbox_replaced`. Both were seen failing on a copy of the code before re-locked on io-free 840cad1, with and without the `std` feature: the append failed as `Fs`, the rewrite as `Interrupted` naming its temporary file. No other place built or expected the std error.

The four pumps of the crate run `Mbox`, which has no read request, and built a `ReadBuffer` of 16 bytes no byte ever reached: `MboxClientStd`'s `pump`, the two test pumps beside it and the scripted host. They take io-free's `ReadBufferNone`, one allocation less per run, and `PUMP_BUFFER_SIZE` is gone.

Cargo.lock moved by two source lines: io-free on 840cad1 and pimalaya-stream on 89f7870, whose `FsHost` answers the variant. The pimalaya-stream pinned before (f204308) still answered the std error, so three tests of src/client.rs failed against it (`a_replaced_mbox_is_found_under_any_write`, `a_replacement_during_a_locked_append_leaves_the_new_file_whole`, `a_replacement_during_a_locked_update_leaves_the_new_file_whole`); they pass on the re-locked stream.

Capabilities moved: write ("A write never reaches a file its locks do not cover", modified).
