# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- **BREAKING**: Ported the coroutines onto [io-free](https://github.com/pimalaya/io-free). Every coroutine is now an `async fn(io, ..)` asking requests of a vocabulary that a host answers, in place of `MboxCoroutine::resume` with the `MboxYield` and `MboxReply` enums: `MboxFooBar::new(..)` becomes `mbox_foo_bar(io, ..)` (`MboxIndexSync` is `mbox_index_sync`, `MboxEntryUpdate` is `mbox_entry_update`, `MboxCreate` is `mbox_create`, `MboxLockAcquire` is `mbox_lock_acquire`, and so on), taking borrowed paths, items, edits and options; errors, options and outputs keep their names. `MboxCoroutine`, `MboxCoroutineState`, `MboxReply`, `MboxFileKind` and `mbox_try!` are gone; `coroutine::MboxYield` is now the request sum of the `coroutine::Mbox` vocabulary, and `MboxWriteIo` the bound a host's own vocabulary meets for the writes.
- **BREAKING**: Files go through io-free's filesystem group, one path per request, answered by pimalaya-stream's `FsHost`; the locks are this crate's own group, `lock::MboxLocks` (`MboxDotlockCreate`, `MboxDotlockRefresh`, `MboxDotlockRemove`, `MboxFcntlLock`, `MboxFcntlUnlock`), embedded as `Locks(group io_mbox::mbox_locks_group)`. A failed request reaches the coroutine: every error gains an `Fs` variant, `coroutine::MboxFsError`, naming the path, and the `UnexpectedArg` variants are gone.
- **BREAKING**: A write takes `now`, the wall clock as the time since the Unix epoch: `mbox_entry_append`, `mbox_entry_update`, `mbox_entry_copy`, `mbox_entry_move`, `mbox_delete` and `mbox_lock_acquire`. It dates a `From_` line an item gives no date and judges a busy dotlock's age, the host's monotonic clock, read first thing when a dotlock is to be taken, counting on from it, so the time a move spends copying counts. The waits are io-free's `TimeSleep`.
- **BREAKING**: `MboxEntryUpdateOptions` and `MboxEntryMoveOptions` lose `index`, now an argument of `mbox_entry_update` and `mbox_entry_move`, and gain `temp_dir` and `temp_fallback_dir`: the coroutine creates the private temporary file of a rewrite itself, beside the mbox unless `temp_dir` says otherwise, in `temp_fallback_dir` when the directory of the mbox refuses it, named after `now` and a counter. `WantsTempFile` is gone.
- **BREAKING**: `MboxClientError::Interrupted` is now `MboxEntryUpdateError::Interrupted`: the rewrite itself removes its temporary file when it fails before the copy back wrote to the mbox, and keeps and names it once it wrote. `MboxClientError::DotlockDenied` is now `MboxLockAcquireError::DotlockDenied`, found with `MboxClientError::dotlock_denied`. `MboxClientError::Io` is gone; `Transport`, `LockAcquire` and `LockRelease` are new.
- **BREAKING**: The std client is `client::MboxClientStd`, behind the new `std` feature (in the defaults): write `MboxClientStd::new(root)` for `MboxClient::new(root)`, `exec` for `run`. Each run answers with a fresh `FsHost`, `lock::host::MboxLockHost` and `TimeHost`, and a failed run removes the dotlocks it created and closes the files it locked. The `client` feature now holds the trait pair alone, without `std`.
- **BREAKING**: The std client keeps one set of names, the trait's Target_Verb ones: its own operations take mailbox names, resolved through its store, with options from its configuration and the wall clock read for them, which the trait methods (paths, options and `now` given) lack, so each is named after the trait operation with `_by_name`. `list_mboxes` is `mbox_list_readable` (it also leaves out files that are no mbox), `create_mbox` is `mbox_create_by_name`, `delete_mbox` is `mbox_delete_by_name`, `rename_mbox` is `mbox_rename_by_name`, `sync_index` is `index_sync_by_name`, `get` is `entry_get_by_name`, `get_by_id` is `entry_get_by_id`, `append` is `entry_append_by_name`, `update` is `entry_update_by_name`, `copy` is `entry_copy_by_name`, `r#move` is `entry_move_by_name`, and the port's `resolve` is `mbox_resolve`.
- **BREAKING**: A write that fails releases its locks itself, unless its host interrupted it: such a coroutine stops at once, and the host cleans up (`MboxLockHost::abort`). A rewrite interrupted once its temporary file exists names it, in `MboxEntryUpdateError::TempLeft` before the copy back wrote; `abort` does not remove it, the host does.
- **BREAKING**: An append or a rewrite whose mbox another program renamed, removed or replaced behind the locks (a compaction ignoring them) stops at the request `FsHost` refuses for it, writes nothing more, releases its locks and fails with the new `MboxEntryAppendError::Replaced` or `MboxEntryUpdateError::Replaced`; a rewrite keeps and names its temporary file exactly when the copy back wrote. With per-request opens, such a rewrite would have read the new file at the old offsets, copied back into it and truncated it, unlocked.
- **BREAKING**: A store root that is a file fails to list, with the new `MboxListError::NotDir`, as 0.2.0's client failed, instead of listing empty.
- `MboxLockHost` answers busy a second fcntl lock of a file it locked already, by its path or another spelling, so two coroutines on one host never share a lock that the first unlock would drop; a host answers one writer per mbox at a time.
- **BREAKING**: An index sync reads the file up to the size stated before its scan, then stats it again and reads the last 4 KiB scanned again: growth alone (a delivery meanwhile) keeps the index, while a file whose scanned part may have changed (another inode, a smaller size, or those bytes no longer the same) is scanned again whole, three passes at most, so an index never mixes two contents, where the platform has inodes or not. A file still changing so after the last pass fails with the new `MboxIndexSyncError::Changing`, for the caller to retry later.
- **BREAKING**: The minimum Rust version is 1.89, as pimalaya-stream's.

### Added

- `client::MboxClient` and `client::MboxClientAsync`, every coroutine as a method over one `run` an application implements on its own host (`mbox_create`, `mbox_delete`, `mbox_list`, `mbox_rename`, `index_sync`, `entry_get`, `entry_append`, `entry_update`, `entry_copy`, `entry_move`), and `client::IO`, the vocabulary token they run with.
- `lock::host::MboxLockHost` (`std` feature), answering the lock group for an application's own host: dotlocks known by pid and inode, the fcntl lock taken on the descriptor `FsHost::hold` gives, and `abort` after a failed run.
- `lock()` on the errors of the writes, the lock error a write failed with.

### Fixed

- A dotlock stale age above `i64::MAX` seconds (meant as "never") no longer wraps negative and breaks every busy dotlock at once: it saturates (also in 0.2.0).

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
