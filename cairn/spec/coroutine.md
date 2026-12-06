---
cairn: spec
capability: coroutine
status: current
---

# Coroutines

How a coroutine asks its host for files, locks and time, and what it does when a request fails.

### Requirement: Coroutines are io-free futures over the filesystem group

Every coroutine SHALL be an `async fn` over io-free, bounded by the requests it asks, never by a concrete vocabulary. Files SHALL go through io-free's filesystem group, one path per request; the locks SHALL be this crate's own group, `MboxLocks`; a wait SHALL be io-free's `TimeSleep`. Every failure of a request SHALL reach the coroutine that asked, as a `Result` over `FsError`, and its error SHALL name the path and keep the host's error as its source.

### Requirement: The wall clock is a parameter

A coroutine needing the wall clock SHALL take it as a parameter, the time since the Unix epoch, and never ask it. When it is to take a dotlock, it SHALL read the host's monotonic clock (`TimeNow`) first thing, and the acquire SHALL count on from the wall clock given with what that clock counted since, so a dotlock's age is judged at each attempt and the time a coroutine spent before its acquire (a move's copy) counts.

#### Scenario: A dotlock going stale while waited on

- GIVEN a busy dotlock last modified at 1000 s, and an acquire given the wall clock 1010 s
- WHEN the host's monotonic clock has counted 990 s more at the next attempt
- THEN the dotlock is taken for stale and broken

#### Scenario: A move meeting a dotlock after a long copy

- GIVEN a move given the wall clock 1000 s, whose copy takes 400 s by the host's monotonic clock, and a dotlock on its source last modified at 900 s
- WHEN the removal from the source meets that dotlock
- THEN the dotlock, 500 s old past the 300 s stale age, is broken

### Requirement: An interrupted coroutine stops at once

A coroutine whose request the host interrupted (`FsError::Interrupted`, `TimeInterrupted`) SHALL ask nothing more, not even the release of its locks or the removal of its temporary file. A rewrite so stopped once its temporary file exists SHALL name it in its error (`MboxEntryUpdateError::TempLeft` before the copy back wrote, `Interrupted` after). `MboxLockHost::abort` SHALL clean up the locks only, never a temporary file: the host removes that file, or recovers the mbox from it. A coroutine failing otherwise SHALL release the locks it took and keep its own error over a failed release.
