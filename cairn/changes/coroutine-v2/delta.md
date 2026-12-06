---
cairn: delta
change: coroutine-v2
---

The requirements below fold into cairn/spec/client.md, but those of the new capability `coroutine`, which go to a new cairn/spec/coroutine.md, the write ones, which go to cairn/spec/write.md, and the index one, which goes to cairn/spec/index.md, as each heading says.

## ADDED Requirements

### Requirement: Coroutines are io-free futures over the filesystem group (coroutine)

Every coroutine SHALL be an `async fn` over io-free, bounded by the requests it asks, never by a concrete vocabulary. Files SHALL go through io-free's filesystem group, one path per request; the locks SHALL be this crate's own group, `MboxLocks`; a wait SHALL be io-free's `TimeSleep`. Every failure of a request SHALL reach the coroutine that asked, as a `Result` over `FsError`, and its error SHALL name the path and keep the host's error as its source.

### Requirement: The wall clock is a parameter (coroutine)

A coroutine needing the wall clock SHALL take it as a parameter, the time since the Unix epoch, and never ask it. When it is to take a dotlock, it SHALL read the host's monotonic clock (`TimeNow`) first thing, and the acquire SHALL count on from the wall clock given with what that clock counted since, so a dotlock's age is judged at each attempt and the time a coroutine spent before its acquire (a move's copy) counts.

#### Scenario: A dotlock going stale while waited on

- GIVEN a busy dotlock last modified at 1000 s, and an acquire given the wall clock 1010 s
- WHEN the host's monotonic clock has counted 990 s more at the next attempt
- THEN the dotlock is taken for stale and broken

#### Scenario: A move meeting a dotlock after a long copy

- GIVEN a move given the wall clock 1000 s, whose copy takes 400 s by the host's monotonic clock, and a dotlock on its source last modified at 900 s
- WHEN the removal from the source meets that dotlock
- THEN the dotlock, 500 s old past the 300 s stale age, is broken

### Requirement: An interrupted coroutine stops at once (coroutine)

A coroutine whose request the host interrupted (`FsError::Interrupted`, `TimeInterrupted`) SHALL ask nothing more, not even the release of its locks or the removal of its temporary file. A rewrite so stopped once its temporary file exists SHALL name it in its error (`MboxEntryUpdateError::TempLeft` before the copy back wrote, `Interrupted` after). `MboxLockHost::abort` SHALL clean up the locks only, never a temporary file: the host removes that file, or recovers the mbox from it. A coroutine failing otherwise SHALL release the locks it took and keep its own error over a failed release.

### Requirement: A client trait pair (client)

The `client` feature SHALL offer the `MboxClient` and `MboxClientAsync` traits, every coroutine a method over one `run` method, their error and the vocabulary token, without `std`. The `std` feature SHALL offer `MboxClientStd`, answering each run with a fresh `FsHost`, `MboxLockHost` and `TimeHost`. Its own methods SHALL only add what the trait methods lack (mailbox names resolved through its store, options from its configuration, the wall clock read for the run) and SHALL be named after the trait operation they run, Target_Verb, with `_by_name` (`entry_get_by_id` and `mbox_list_readable` where they do more), `exec` running a coroutine from `&self` as `run` does.

### Requirement: A write never reaches a file its locks do not cover (write)

A write SHALL stop at the first request the host refuses because the mbox's path no longer leads to the file it locked (pimalaya-stream's `FsHost` answers `FsError::Failed` of kind `io::ErrorKind::StaleNetworkFileHandle`, the request writing nothing), write nothing more, release its locks, and fail as the mbox replaced (`MboxEntryAppendError::Replaced`, `MboxEntryUpdateError::Replaced`). A rewrite SHALL keep and name its temporary file exactly when the copy back wrote to the mbox, a write refused so counting as no write.

#### Scenario: A compaction during a locked rewrite

- GIVEN a rewrite holding both locks, and another program, ignoring them, renaming a new file over the mbox after the rewrite created its temporary file
- WHEN the rewrite reads the mbox again
- THEN it fails as the mbox replaced, its temporary file removed, its locks released, and the new file stays whole

#### Scenario: A compaction half way through the copy back

- GIVEN a rewrite whose copy back wrote its first chunk, and another program renaming a new file over the mbox
- WHEN the copy back writes its next chunk
- THEN the write is refused, the rewrite fails with `Interrupted` naming its temporary file, its source the mbox replaced, and the new file stays whole

### Requirement: One writer per mbox per lock host (client)

`MboxLockHost` SHALL answer busy an fcntl lock of a file it locked already, by its path or, on Unix, by another path to the same file, leaving the first lock held, so two coroutines on one host never share a lock that the first unlock would drop. Its `abort` SHALL clean up every lock it holds, whichever coroutine took it.

### Requirement: A root that is a file fails to list (client)

A listing whose root reads as missing SHALL stat it, and SHALL fail (`MboxListError::NotDir`) when something other than a directory is there; a missing root SHALL list empty.

## MODIFIED Requirements

### Requirement: fcntl locks conflict with MTAs (client)

On Linux the fcntl lock SHALL be an open file description lock (`F_OFD_SETLK`), which conflicts with the classic POSIX locks MTAs take, and a classic `F_SETLK` on other Unix systems. On Windows it SHALL be a no-op. The lock host SHALL take it on the descriptor `FsHost::hold` gives, so every request on the locked mbox goes through that descriptor, a request whose path no longer leads to it refused rather than sent to another file, and SHALL release it by closing that descriptor.

### Requirement: A failed run cleans up but keeps recoverable data (client)

When a write fails, the coroutine SHALL release its locks, and SHALL remove the temporary file it created unless the copy back wrote to the mbox since: the file then holds the only intact copy of the mbox tail, and SHALL be kept and named in the error (`MboxEntryUpdateError::Interrupted`), with the mbox and the offset its first byte belongs at. When a run fails, the std client SHALL remove the dotlocks it created that are still its own and close the files it locked. An append whose write fails SHALL leave the file at its previous size, which the host restores.

### Requirement: The temporary file of a rewrite is private and beside the mbox (client)

The temporary file of a rewrite SHALL be created, new and readable and writable by its owner alone where the platform has such permissions, in the configured directory when there is one, else in the directory of the mbox, hidden, so it shares its filesystem, and else in the fallback directory when the directory of the mbox refuses it; the std client SHALL give the system temporary directory as the fallback. It SHALL be named after the wall clock the rewrite was given and a counter, the next name tried while one is taken.

### Requirement: A dotlock is only touched while it is this run's (client)

A dotlock SHALL hold the pid of the process. The lock host SHALL refresh, release or clean up a dotlock only while the file still is the one it created, by its inode and the pid it holds. A dotlock another writer replaced SHALL be left in place, and releasing a dotlock already gone SHALL succeed.

### Requirement: A denied dotlock names the option (client)

Failing to create a dotlock for lack of permission, as in a spool directory the user cannot write to, SHALL fail the acquire with an error telling to skip dotlocking (`MboxLockAcquireError::DotlockDenied`), which the client error SHALL give through `dotlock_denied`.

### Requirement: Appends pad and quote (write)

An append to a non-empty file that does not open on a `From_` line, leading blank lines aside, SHALL be refused before any write, so a text file or a binary is never appended to. An append SHALL store each message with LF line endings, converting CRLF ones, since a reader that meets a CRLF `From_` line takes it for body text. It SHALL pad the file so the previous message ends with a blank line, then write each message as a `From_` line (the given sender, else the `Return-Path` or `From` address, else `MAILER-DAEMON`, and the given date, else the wall clock the append was given), its header with the flag fields replaced (and `Content-Length` for the mboxcl variants), its quoted body ended by a newline, and a blank separator line, in one positioned write followed by a sync. Before the write, the batch SHALL be scanned back with the scanner options given, and the append SHALL fail, nothing written, unless each message reads back as exactly one entry opening on its own `From_` line.

### Requirement: Every write is locked (write)

Appending, rewriting and deleting SHALL first check the file exists, then take the dotlock (`<file>.lock`, created exclusively), then an exclusive fcntl lock on the file, retrying a busy lock every 100 ms up to a timeout (10 s by default, one too large to count in milliseconds waiting as long as one that can), and SHALL release both in reverse order whatever the outcome. A dotlock older than the stale age (300 s by default, one too large to count in signed seconds taken as the largest that can, never as a negative age) SHALL be broken. Each lock MAY be skipped by option. A lock that cannot be taken SHALL fail the write. A rewrite SHALL refresh its dotlock every 256 reads, 16 MiB at the default read size, so a rewrite longer than the stale age keeps it.

#### Scenario: A stale age meant as never

- GIVEN another writer's fresh dotlock, and a stale age of `u64::MAX` seconds
- WHEN an append waits for the dotlock up to a zero timeout
- THEN it fails as the dotlock busy, and the dotlock stays

### Requirement: Sync scans only what changed (index)

Syncing SHALL reuse an index whose stat matches the file and whose options match the requested ones. A file that only grew, on the same inode, with the old last 4 KiB unchanged SHALL be scanned from the last entry of the index onwards. Any other change SHALL trigger a full scan. A scan SHALL read the file up to the size stated before it, so growth during the scan leaves every offset scanned valid and SHALL keep the index, the next sync resuming from its tail. Once scanned, the file SHALL be stated again and the last 4 KiB scanned read again: a file whose part already scanned may have changed (another inode where the platform has inodes, a size below the end scanned, or those bytes no longer what the scan read) SHALL be scanned again whole, three passes at most in all, and a file still changing so after the last pass SHALL fail the sync (`MboxIndexSyncError::Changing`), for the caller to retry later, so an index never mixes two contents of the file. Where the platform has no inodes, a file replaced before the scan reached its last 4 KiB by one holding the same bytes there is not seen, as the resume does not see it. The result SHALL equal a full scan as long as nothing before the last entry of the index was rewritten in place. Such a rewrite followed by growth is not seen: the entries before keep the flags and field places the index held, which is why reads and rewrites check the entries they touch. Each read SHALL ask for the read size or for what is left of the file, whichever is smaller, whatever the file size and the word size of the target.

#### Scenario: A delivery during the scan

- GIVEN an MTA appending a message to the file during a scan
- WHEN the scan ends
- THEN the sync keeps its index after one pass, as a full scan of the file before the delivery, and the next sync resumes from its tail

#### Scenario: A file replaced during the scan

- GIVEN another program replacing the file after the third read of a scan, on a platform without inodes, or by a file on another inode holding the same bytes and more
- WHEN the sync ends
- THEN its index equals a full scan of the new file, and the outcome is `Rebuilt`

#### Scenario: A file rewritten on every pass

- GIVEN another program rewriting the file in place during each scan of a sync, its stat the same
- WHEN the third pass ends with the bytes scanned last no longer in the file
- THEN the sync fails as the file kept changing, after three scans, and gives no index

## REMOVED Requirements
