---
cairn: log
change: host-requests
landed: 2026-12-18
---

# Host requests

The owner's ruling of 2026-12-18 (io-free cairn/changes/family-migration/proposal.md, "P3 revised"): the wall clock and the host's identity are requests, asked where the value is used. No change folder: the ruling is recorded in io-free.

- Coroutine capability: "The wall clock is a parameter" is removed, and "The wall clock is asked where it is used" replaces it. The writes ask io-time's `TimeWall` at the moment they use it: an append under lock, once for the batch and only when an item gives no date; a rewrite when it creates its temporary file (one answer for every name it tries); an acquire at each attempt that finds the dotlock busy and stats it. `MboxWallClock` (the wall clock given, counted on with `TimeNow` read first thing) is gone, so no coroutine asks `TimeNow` any more; `TimeIo` stays in `MboxWriteIo` for the sleeps between two attempts, beside the new `Yields<TimeWall>`, and the `Mbox` vocabulary gained `Wall(TimeWall)`. The two dotlock scenarios are rewritten on `TimeWall` answers, and an undated append scenario is added.
- Removed from the public API: the `now: Duration` argument of `mbox_lock_acquire`, `mbox_delete`, `mbox_entry_append`, `mbox_entry_update`, `mbox_entry_copy` and `mbox_entry_move`, and of every write command of `MboxRun` and `MboxRunAsync` (by path and `_by_name`). The crate-private `lock_acquire`, `entry_append`, `entry_copy` and `entry_update` merged back into their public coroutines.
- Client capability: the temporary file is named after the wall clock asked when it is created; a write command takes no wall clock; new requirement "The pim binding needs no std".
- Write capability: an undated `From_` line takes the wall clock asked under lock.
- Pim binding: `pim` implies `client` and no longer `std`. `now()` over `SystemTime` is gone. `std::path` is replaced by text checks with a `cfg(windows)` branch: `is_absolute` (rooted on Unix; on Windows a drive and a root, or two leading separators for UNC, device and verbatim prefixes) and `has_parent` (a `..` level between `/` on Unix, between either separator after a leading drive on Windows), as `Path::is_absolute` and `Component::ParentDir` tell on each target.
- Cargo: io-time and io-time-std path-patched (`../io-time`, `../io-time-std`), the fuzz crate's io-time too (`../../io-time`). io-env is not a dependency: nothing here asks the host's identity, so io-env and io-env-std are not patched (an unused patch only warns).
- Tests: the hand driver answers `Ask::Wall` with `Reply::Now`, `MemFs` at zero. tests/lock.rs drops the start read of the monotonic clock and scripts `wall(..)` answers (1010 s then 2000 s for the stale dotlock). tests/entry.rs `the_wall_clock_counts_from_the_start_of_the_coroutine` is `the_wall_clock_is_asked_after_a_long_copy`, the wall answer moving 400 s on the copy's write. `the_temp_file_takes_a_free_name_beside_the_mbox_or_the_fallback` answers the wall 7 ns. New `an_undated_item_takes_the_wall_clock_asked_under_lock`. tests/client.rs's hooked pump serves `Wall` through io-time-std; the on-disk tests lost their `now()`.
- Downstream left: Himalaya's mbox backend and io-pim-account callers passing `now`.
