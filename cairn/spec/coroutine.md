---
cairn: spec
capability: coroutine
status: current
---

# Coroutines

How a coroutine asks its host for files, locks and time, and what it does when a request fails.

### Requirement: Coroutines are io-free futures over the filesystem group

Every coroutine SHALL be an `async fn` over io-free, bounded by the requests it asks, never by a concrete vocabulary. Files SHALL go through io-fs's filesystem group, one path per request; the locks SHALL be this crate's own group, `MboxLocks`; a wait SHALL be io-time's `TimeSleep`. Every failure of a request SHALL reach the coroutine that asked, as a `Result` over `FsError`, and its error SHALL name the path and keep the host's error as its source.

### Requirement: The wall clock is asked where it is used

A coroutine needing the wall clock SHALL ask it of the host with io-time's `TimeWall`, the time since the Unix epoch, at the moment it uses it, never take it as a parameter nor count on from an earlier reading: an append SHALL ask it under lock, once for the batch and only when an item gives no date; a rewrite SHALL ask it when it creates its temporary file; an acquire SHALL ask it at each attempt that finds the dotlock busy and stats it, and judge the dotlock's age against that answer. So the time spent waiting, or before the acquire (a move's copy), counts. The writing bound (`MboxWriteIo`) SHALL hold `TimeWall` beside io-time's `TimeIo`.

#### Scenario: A dotlock going stale while waited on

- GIVEN a busy dotlock last modified at 1000 s, and the wall clock answered 1010 s at the first attempt
- WHEN the wall clock asked at a later attempt answers 2000 s
- THEN the dotlock is taken for stale and broken

#### Scenario: A move meeting a dotlock after a long copy

- GIVEN a move starting at the wall clock 1000 s, whose copy takes 400 s, and a dotlock on its source last modified at 900 s
- WHEN the removal from the source meets that dotlock and asks the wall clock, which answers 1400 s
- THEN the dotlock, 500 s old past the 300 s stale age, is broken

#### Scenario: An undated append

- GIVEN two items giving no date
- WHEN they are appended
- THEN the wall clock is asked once, after the locks are taken, and dates both `From_` lines; a batch whose items all give their date asks none

### Requirement: An interrupted coroutine stops at once

A coroutine whose request the host interrupted (`FsError::Interrupted`, `TimeInterrupted`) SHALL ask nothing more, not even the release of its locks or the removal of its temporary file. A rewrite so stopped once its temporary file exists SHALL name it in its error (`MboxEntryUpdateError::TempLeft` before the copy back wrote, `Interrupted` after). `MboxLockHost::abort` SHALL clean up the locks only, never a temporary file: the host removes that file, or recovers the mbox from it. A coroutine failing otherwise SHALL release the locks it took and keep its own error over a failed release.
