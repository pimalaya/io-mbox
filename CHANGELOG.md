# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- **BREAKING**: Ported the coroutines onto [io-free](https://github.com/pimalaya/io-free). Every coroutine is now an `async fn(io, ..)` asking requests of a vocabulary that a host answers, in place of `MboxCoroutine::resume` with the `MboxYield` and `MboxReply` enums: `MboxFooBar::new(..)` becomes `mbox_foo_bar(io, ..)` (`MboxIndexSync` is `mbox_index_sync`, `MboxEntryUpdate` is `mbox_entry_update`, `MboxCreate` is `mbox_create`, `MboxLockAcquire` is `mbox_lock_acquire`, and so on), taking borrowed paths, items, edits and options; errors, options and outputs keep their names. `MboxCoroutine`, `MboxCoroutineState`, `MboxReply`, `MboxFileKind` and `mbox_try!` are gone; `coroutine::MboxYield` is now the request sum of the `coroutine::Mbox` vocabulary, and `MboxWriteIo` the bound a host's own vocabulary meets for the writes.
- **BREAKING**: Moved the files onto io-fs's filesystem group, one path per request; the locks are this crate's own group, `lock::MboxLocks` (`MboxDotlockCreate`, `MboxDotlockRefresh`, `MboxDotlockRemove`, `MboxFcntlLock`, `MboxFcntlUnlock`, `MboxLocksAbort`), routed to the filesystem slot of a catalogue and answered with the files by one module, `lock::MboxFs`. A failed request reaches the coroutine: every error gains an `Fs` variant, `coroutine::MboxFsError`, naming the path, and the `UnexpectedArg` variants are gone.
- **BREAKING**: Made every write ask the wall clock of its host where it uses it, io-time's `TimeWall` (the time since the Unix epoch), held by `MboxWriteIo` and the `Mbox` vocabulary (`Wall`): an append asks it under lock, once for the batch and only when an item gives no date, to date that item's `From_` line; a rewrite asks it to name its temporary file; and an acquire asks it at each attempt that finds the dotlock busy, judging the dotlock's age against it, so the time a move spends copying, or a wait, counts. A catalogue's time module answers it (io-time-std's does). The waits are io-time's `TimeSleep`.
- **BREAKING**: Moved `index` out of `MboxEntryUpdateOptions` and `MboxEntryMoveOptions`, now an argument of `mbox_entry_update` and `mbox_entry_move`, and added `temp_dir` and `temp_fallback_dir` to them: the coroutine creates the private temporary file of a rewrite itself, beside the mbox unless `temp_dir` says otherwise, in `temp_fallback_dir` when the directory of the mbox refuses it, named after the wall clock and a counter. `WantsTempFile` is gone.
- **BREAKING**: Reshaped the client error. `MboxClientError::Interrupted` is now `MboxEntryUpdateError::Interrupted`: the rewrite itself removes its temporary file when it fails before the copy back wrote to the mbox, and keeps and names it once it wrote. `MboxClientError::DotlockDenied` is now `MboxLockAcquireError::DotlockDenied`, found with `MboxClientError::dotlock_denied`. `MboxClientError::Io` is gone. The mbox variants are named after their coroutine, Target_Verb: `Create`, `Delete`, `List` and `Rename` are `MboxCreate`, `MboxDelete`, `MboxList` and `MboxRename`.
- **BREAKING**: Split the client module by concern: `client::MboxClientError` is now `client::error::MboxClientError`.
- **BREAKING**: Stopped the `pim` feature pulling `std`: it implies `client` alone and builds `no_std`, reading a mailbox argument as text for its absolute and `..` checks with the meaning std's paths give it on the target (Windows drives, UNC and verbatim prefixes and both separators included), and asking the wall clock of the catalogue where it read the system's. A catalogue serving the mbox backend names a time module.
- **BREAKING**: Replaced `MboxClient` (the std client of 0.2.0) with the commands of `MboxRun` and `MboxRunAsync` run on the application's catalogue: the crate builds no host. The commands by path are named after their coroutine and take its arguments; the commands by mailbox name, lent a `client::MboxSession` (store, format, lock options, scanner, read size, temporary directories), resolve the names through its store and fill the options from it, each named after its coroutine with `_by_name`. `list_mboxes` is `mbox_list_readable` (it also leaves out files that are no mbox, reading their first bytes through the catalogue), `create_mbox` is `mbox_create_by_name`, `delete_mbox` is `mbox_delete_by_name`, `rename_mbox` is `mbox_rename_by_name`, `sync_index` is `mbox_index_sync_by_name`, `get` is `mbox_entry_get_by_name`, `get_by_id` is `mbox_entry_get_by_id`, `append` is `mbox_entry_append_by_name`, `update` is `mbox_entry_update_by_name`, `copy` is `mbox_entry_copy_by_name`, `r#move` is `mbox_entry_move_by_name`, and the port's `resolve` is `MboxSession::mbox_resolve`. The `std` feature no longer implies `client`.

  ```rust
  // before
  let client = MboxClient::new(root);
  client.append("archive", items)?;
  // after
  io_free::app! {
      fs: io_mbox::lock::host;
      time: io_time_std;
  }
  let mut app = App::new(&());
  let session = MboxSession::new(root);
  app.mbox_entry_append_by_name(&session, "archive", items)?;
  ```
- **BREAKING**: Made a write that fails release its locks itself, unless its host interrupted it: such a coroutine stops at once, and the command asks the host to clean up (`MboxLocksAbort`, answered by `MboxLockHost::abort`). A rewrite interrupted once its temporary file exists names it, in `MboxEntryUpdateError::TempLeft` before the copy back wrote; `abort` does not remove it, the host does.
- **BREAKING**: Made an append or a rewrite whose mbox another program renamed, removed or replaced behind the locks (a compaction ignoring them) stop at the request its host refuses with io-fs's `FsError::Replaced`, as io-fs-std's `FsHostStd` does, write nothing more, release its locks and fail with the new `MboxEntryAppendError::Replaced` or `MboxEntryUpdateError::Replaced`; a rewrite keeps and names its temporary file exactly when the copy back wrote. With per-request opens, such a rewrite would have read the new file at the old offsets, copied back into it and truncated it, unlocked.
- **BREAKING**: Made a store root that is a file fail to list, with the new `MboxListError::NotDir`, as 0.2.0's client failed, instead of listing empty.
- Made `MboxLockHost` answer busy a second fcntl lock of a file it locked already, by its path or another spelling, so two coroutines on one host never share a lock that the first unlock would drop; a host answers one writer per mbox at a time.
- **BREAKING**: Made an index sync read the file up to the size stated before its scan, then stat it again and read the last 4 KiB scanned again: growth alone (a delivery meanwhile) keeps the index, while a file whose scanned part may have changed (another inode, a smaller size, or those bytes no longer the same) is scanned again whole, three passes at most, so an index never mixes two contents, where the platform has inodes or not. A file still changing so after the last pass fails with the new `MboxIndexSyncError::Changing`, for the caller to retry later.
- **BREAKING**: Moved onto io-fs and io-time, io-free holding no request since its split of 2026-12-13: the coroutines ask io-fs's filesystem requests and io-time's clock and sleep, whose types come from `io_fs` and `io_time` instead of `io_free::fs` and `io_free::time` (`io_fs::FsError`, `io_fs::FsIo`, `io_fs::Fs`, `io_time::TimeIo`, `io_time::TimeInterrupted` in the public signatures and bounds), through the extension traits `io_fs::FsAsk` and `io_time::TimeAsk`. The lock requests implement `io_free::vocab::Fallible` with `FsError` as their error in place of `FsFallible`, so a host may now fail them with `answer.fail::<MboxFcntlLock>(err)`, and route to `io_fs::FsSlot` in place of `io_free::slot::Fs`, as does `lock::host::Slot`. The `Mbox` and `MboxFs` vocabularies embed `Fs(group io_fs::fs_group)`, and `mbox_locks_group!` embeds through the io-free its vocabulary hands it, no longer through a crate named `io_free`. `lock::host::MboxLockHost` holds io-fs-std's `FsHostStd` in place of io-free-hosts': the `std` feature pulls io-fs-std where it pulled io-free-hosts with its `fs` and `std` features, and a catalogue names io-time-std's module (`time: io_time_std;`) where it named io-free-hosts' (`time: io_free_hosts::time::std;`). The crate depends on io-fs and io-time beside io-free.
- Wrote every error by hand and dropped the thiserror dependency. Each message says its own level only, the error it wraps returned by `source()` alone: `MboxEntryUpdateError::Interrupted` and `TempLeft` no longer open on the message of the error they wrap, and open on `Mbox message update failed during its copy back` and `Mbox message update stopped` instead.
- Changed the `pim` envelope search to evaluate io-pim's filter in the coroutine with io-pimdir's `pim_search_hit` (io-pimdir joins the `pim` feature, with its `pim` feature and no SQLite): the catalogue no longer answers a search request (`PimSearchMatch`, gone from io-pim), and a day is read from its span in the user's zone (`PimSearchDay`).
- Raised the minimum Rust version to 1.92, the single MSRV of the Pimalaya family.
- Cut the capability notes to 50 characters, naming no application and no RFC.

### Added

- Added `client::MboxRun` and `client::MboxRunAsync`, io-free's runners extended with every mbox operation by `run_traits!`, for any catalogue answering the requests of the writes and `MboxLocksAbort` (`client::MboxClientIo`): by path `mbox_create`, `mbox_delete`, `mbox_list`, `mbox_rename`, `mbox_index_sync`, `mbox_entry_get`, `mbox_entry_append`, `mbox_entry_update`, `mbox_entry_copy`, `mbox_entry_move`, and their `_by_name` twins lent a `client::MboxSession`. A write command that fails asks the host to drop the locks its coroutine left (`lock::MboxLocksAbort`). The async twin returns `Send` futures.
- Added `lock::host::MboxLockHost` (`std` feature), the filesystem module of a catalogue (`fs: io_mbox::lock::host;`): io-fs-std's `FsHostStd` answering io-fs's filesystem group, beside the lock group: dotlocks known by pid and inode, the fcntl lock taken on the descriptor `FsHostStd::hold` gives, and `abort`, also answering `MboxLocksAbort`, after a failed run.
- Added `lock()` on the errors of the writes, the lock error a write failed with.
- Added `mbox_replaced()` on the errors of the writes and on `MboxClientError`, the mbox a write found replaced behind its locks, whichever coroutine ran it.
- Added `mbox_changing()` on `MboxIndexSyncError`, the errors of the update and the move, and `MboxClientError`, the mbox an index sync gave up on as changing.
- Added the `pim` feature, an mbox store as a backend of io-pim's contract: `pim::MboxPimConfig` (the `MboxSession` of the store and whether a mailbox may be an absolute path) implements io-pim's `PimBackend` with `type Session = ()`, `PimCapabilities` (the rows of what an mbox store serves, each with its level and note) and io-pim's `Send` capability traits, each taking the lent session and a params struct, and giving an output struct. `PimSessionOpen` opens and closes nothing and ignores any secret given; each call syncs the index of the file it reads.

### Removed

- **BREAKING**: Removed the `parser` feature with `MboxFullEntry::parsed`: give `MboxFullEntry::contents` to the parser of your choice, mail-parser included.

### Fixed

- Fixed a dotlock stale age above `i64::MAX` seconds (meant as "never") wrapping negative and breaking every busy dotlock at once: it saturates (also in 0.2.0).
- Fixed the dotlock wait spinning at full CPU, its timeout never reached, on a dotlock the exclusive create finds taken but no stat finds, such as a symbolic link to nothing: it now counts as a busy attempt and waits as one, so the timeout ends it (also in 0.2.0).

## [0.2.0] - 2026-11-13

### Added

- `MboxClientError::lock_busy`, telling a lock another process held past the timeout from any other failure.
- `MboxEntry::mozilla_status`, locating the `X-Mozilla-Status` digits of a message.
- `MboxEntry::mozilla_keys` and `MboxFlags::to_mozilla_keys`, so a flag write writes Thunderbird's `X-Mozilla-Keys` again from the keywords.
- `MboxKeyword`, a keyword checked to read back as written from `X-Keywords`.
- `MboxPath::names_mbox`, telling a name that stands for a file below a store root.
- `MboxYield::WantsDirCanonical`, `MboxReply::DirCanonical` and `MboxFileKind::DirLink`, which the listing walks links with.
- `MboxYield::WantsDotlockRefresh` and `MboxReply::DotlockRefresh`, which a long rewrite keeps its dotlock fresh with.

### Changed

- A flag write keeps the read, replied, marked and expunged bits of an existing `X-Mozilla-Status` in step, so Thunderbird agrees.
- An append refuses a non-empty file that does not open on a `From_` line (`MboxEntryAppendError::NotMbox`), and `MboxClient::list_mboxes` leaves such files out.
- Deleting or renaming an mbox removes its Thunderbird `.msf` summary.
- A flag write keeps an existing `X-Mozilla-Keys` in step with the keywords, where a set left the labels Thunderbird reads in place.
- `MboxClient::list_mboxes` leaves out a spool that is a directory.
- An append fails before the write when a message would not read back as one entry (`MboxEntryAppendError::Unreadable`).
- A flag write or a removal given an index scans each message to edit again, and fails before the write when the file no longer holds it (`MboxEntryUpdateError::Stale`).
- `MboxStore::resolve` returns `None` for a name that is empty, holds a NUL or a `.` or `..` segment, or has a segment ending in `.lock` or `.msf`, and the client fails with `MboxClientError::InvalidName`.
- `MboxYield::WantsTempFile` names the mbox and the offset, and the client creates the file beside the mbox, hidden and with mode 0600 on Unix, falling back to the system directory.
- `MboxClientError::Interrupted` names the mbox and the offset its temporary file belongs at, and a failed run removes a temporary file whose copy back had not started.
- `MboxFlag::Keyword` holds an `MboxKeyword`, so a keyword with a whitespace, a comma or a control character, or longer than 255 bytes, is refused.

### Fixed

- A `Content-Length` whose body range does not end on a message boundary is ignored, as mutt does, instead of merging the following messages into one.
- A huge lock timeout no longer overflows.
- A `Content-Length` declared inside four unchecked `Content-Length` ranges is ignored, so a line is scanned five times at most however deep a message nests them.
- A `Content-Length` too large for a file offset is ignored instead of overflowing.
- An index sync on a 32-bit target no longer stops early when a multiple of 4 GiB is left to scan.
- `MboxFromLine::format` no longer writes a line that does not read back: a sender too long for the line becomes `MAILER-DAEMON`, the year takes four digits and the date stays within the years 0000 to 9999.
- A flag write starts from the flags and flag fields the file holds, where a resumed or reused index could skip an edit or cut the wrong bytes.
- A listing walks each directory once, where a symbolic link back into the tree was followed again and again.
- A release leaves alone a dotlock another writer replaced, and no longer fails when the dotlock is gone.
- A flag write or a removal finds its messages in one pass over the index, where it searched the index once per edit.

## [0.1.0] - 2026-09-30

### Added

- Initial release: I/O-free mbox coroutines and a std-blocking client. Streaming scan of the four mbox variants with content ids, a resumable scan index, message read, append (stored with LF line endings), flag rewrite, removal, copy and move under dotlock and fcntl locks, and mailbox create, delete, list and rename ([himalaya#697]).

[himalaya#697]: https://github.com/pimalaya/himalaya/issues/697

[unreleased]: https://github.com/pimalaya/io-mbox/compare/v0.2.0..HEAD
[0.2.0]: https://github.com/pimalaya/io-mbox/compare/v0.1.0..v0.2.0
[0.1.0]: https://github.com/pimalaya/io-mbox/compare/root..v0.1.0
