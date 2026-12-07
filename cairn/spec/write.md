---
cairn: spec
capability: write
status: current
---

# Write

How the crate changes an mbox file.

### Requirement: Every write is locked

Appending, rewriting and deleting SHALL first check the file exists, then take the dotlock (`<file>.lock`, created exclusively), then an exclusive fcntl lock on the file, retrying a busy lock every 100 ms up to a timeout (10 s by default, one too large to count in milliseconds waiting as long as one that can), and SHALL release both in reverse order whatever the outcome. A dotlock older than the stale age (300 s by default, one too large to count in signed seconds taken as the largest that can, never as a negative age) SHALL be broken. A dotlock the exclusive create finds taken but no stat finds (removed since, or a symbolic link to nothing) SHALL count as a busy attempt and wait as one, so the timeout ends the wait. Each lock MAY be skipped by option. A lock that cannot be taken SHALL fail the write. A rewrite SHALL refresh its dotlock every 256 reads, 16 MiB at the default read size, so a rewrite longer than the stale age keeps it.

#### Scenario: A stale age meant as never

- GIVEN another writer's fresh dotlock, and a stale age of `u64::MAX` seconds
- WHEN an append waits for the dotlock up to a zero timeout
- THEN it fails as the dotlock busy, and the dotlock stays

#### Scenario: A dotlock that is a link to nothing

- GIVEN `<file>.lock` a symbolic link to a missing file
- WHEN an append waits for the dotlock up to a zero timeout
- THEN it fails as the dotlock busy at the timeout, without spinning

### Requirement: Appends pad and quote

An append to a non-empty file that does not open on a `From_` line, leading blank lines aside, SHALL be refused before any write, so a text file or a binary is never appended to. An append SHALL store each message with LF line endings, converting CRLF ones, since a reader that meets a CRLF `From_` line takes it for body text. It SHALL pad the file so the previous message ends with a blank line, then write each message as a `From_` line (the given sender, else the `Return-Path` or `From` address, else `MAILER-DAEMON`, and the given date, else the wall clock the append was given), its header with the flag fields replaced (and `Content-Length` for the mboxcl variants), its quoted body ended by a newline, and a blank separator line, in one positioned write followed by a sync. Before the write, the batch SHALL be scanned back with the scanner options given, and the append SHALL fail, nothing written, unless each message reads back as exactly one entry opening on its own `From_` line.

### Requirement: Rewrites stay in place

Flag changes and removals SHALL be applied under lock, after a sync of the index, by writing the new layout of the file from the first edited message to a temporary file (unchanged ranges copied, flag fields swapped at the end of the header, the digits of an `X-Mozilla-Status` swapped in place, an `X-Mozilla-Keys` field moved among the flag fields and written from the keywords, removed messages skipped), then copying it back over the file at the same offset, truncating and syncing. The file SHALL keep its inode, owner and mode. An edit leaving a message's flags unchanged SHALL be skipped, and a rewrite with nothing to do SHALL NOT touch the file. The temporary file SHALL be removed once copied back, and SHALL be kept when the copy back fails. Unless the sync scanned the whole file, each message to edit SHALL be scanned again from the file, separator included. The flags an edit is compared with and the places of the flag fields SHALL come from that scan. When the file no longer holds the same message there (content id, length and offset), the rewrite SHALL fail as stale, nothing written, and a rewrite given no index SHALL go through. The entries to edit SHALL be found in one pass over the index, whatever the number of edits.

#### Scenario: Another client marks a message read in place

- GIVEN an index, a message whose `X-Mozilla-Status` digits another client then flipped in place, and mail delivered since
- WHEN the message is set back to unread with that index
- THEN the digits are written again from the flags asked for, the edit being compared with the flags the file holds

#### Scenario: Flags set then restored

- GIVEN a file whose messages carry flag fields in any position
- WHEN flags are changed then set back to their original value
- THEN every byte outside the flag fields is unchanged, and every id too

### Requirement: Copies and moves

A copy SHALL read each message and append it to the target with its flags, sender and date. A move SHALL copy, then remove the messages from the source, never holding both files locked, so an interruption leaves the messages in both files rather than in neither.

### Requirement: Mailbox lifecycle

Creating a mailbox SHALL create an empty file and its parent directories, and fail when a file exists. Renaming SHALL refuse a missing source or an existing target. Deleting SHALL remove the file under lock. Renaming and deleting SHALL remove the source's Thunderbird summary (`<file>.msf`), which Thunderbird rebuilds. Listing SHALL walk the root recursively, skip hidden files and `.lock`, `.msf` and `.lck` files, map Thunderbird `.sbd` directories to child names when the store says so, and list the spool as `INBOX` when it exists.

### Requirement: A name stays below the root

A mailbox name SHALL resolve to a path only when it has one segment at least, none of them `.` or `..`, and holds no NUL. Any other name SHALL be refused by every operation taking a name, before any filesystem request. `INBOX` SHALL still resolve to the spool wherever it lives. A name with a segment ending in `.lock` or `.msf` SHALL NOT resolve either: it names the dotlock or the summary of the mbox beside it, which a write to that mbox removes. The listing SHALL NOT walk a directory named so.

### Requirement: A listing walks each directory once

The host SHALL report a symbolic link to a directory as such in a directory read, a link to a file counting as a file, and SHALL give the canonical path of a directory when asked. The listing SHALL track the canonical path of every directory it reaches, read the directories below the root first, then follow a link to a directory only when it leads to one not reached yet. A directory is so listed under its own name rather than a link's, and a link back into the tree is not followed.

#### Scenario: A link back to the root

- GIVEN a root holding a mailbox and, in a subdirectory, a link to the root itself
- WHEN the mailboxes are listed
- THEN the mailbox is listed once, under its own name

### Requirement: A write never reaches a file its locks do not cover

A write SHALL stop at the first request the host refuses because the mbox's path no longer leads to the file it locked (the host answers `FsError::Replaced`, as pimalaya-stream's `FsHost` does, the request writing nothing), write nothing more, release its locks, and fail as the mbox replaced (`MboxEntryAppendError::Replaced`, `MboxEntryUpdateError::Replaced`). A rewrite SHALL keep and name its temporary file exactly when the copy back wrote to the mbox, a write refused so counting as no write.

The refusal SHALL be told apart by that variant alone, which carries no std error: a build without the `std` feature (an io-free host on `client` alone) fails as the mbox replaced as a build with it does, and a rewrite whose copy back was refused at its first write removes its temporary file.

#### Scenario: A compaction during a locked rewrite

- GIVEN a rewrite holding both locks, and another program, ignoring them, renaming a new file over the mbox after the rewrite created its temporary file
- WHEN the rewrite reads the mbox again
- THEN it fails as the mbox replaced, its temporary file removed, its locks released, and the new file stays whole

#### Scenario: A compaction half way through the copy back

- GIVEN a rewrite whose copy back wrote its first chunk, and another program renaming a new file over the mbox
- WHEN the copy back writes its next chunk
- THEN the write is refused, the rewrite fails with `Interrupted` naming its temporary file, its source the mbox replaced, and the new file stays whole

#### Scenario: A host without std refusing the copy back

- GIVEN a build without the `std` feature, and a host answering `FsError::Replaced` to the first write of a rewrite's copy back
- WHEN the rewrite runs
- THEN it fails as the mbox replaced, its temporary file removed, and the mbox untouched
