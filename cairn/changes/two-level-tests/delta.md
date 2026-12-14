---
cairn: delta
change: two-level-tests
---

# Delta

## ADDED Requirements

### Requirement: Pure decisions of the lock host are unit tested

Whether a dotlock file still is the one the host created (`MboxDotlock::owns`, its inode and what it holds) and whether a mbox is locked by the host already (`held`, by path or by device and inode) SHALL be pure functions of src/lock/host.rs with unit tests; the host's methods read the filesystem and call them.

## MODIFIED Requirements

### Requirement: Public-API tests live in tests/

A crate tests on two levels (GUIDELINES tests-002). A pure function SHALL be unit tested in the `#[cfg(test)] mod tests` closing its file in src/, touching no filesystem, a public item included (paths, names, flags, formats, the scanner, the index lookups, the rendering of an append, the error classifiers, `abort_failed` driven by hand). A test driving a public coroutine by hand SHALL live in tests/, in a topical binary, on the crate's one hand driver (tests/scripted/mod.rs, `MemFs` included). A test SHALL never widen the API.

#### Scenario: A coroutine test

- GIVEN a test driving a public coroutine by hand
- WHEN it is written
- THEN it lives in a topical file of tests/, in a submodule named after the source file

#### Scenario: A pure function test

- GIVEN a test of a function whose answer depends on its arguments alone
- WHEN it is written
- THEN it lives in the test module of the function's own file in src/

### Requirement: Commands run on test catalogues

The integration tests SHALL run the commands on `app!` catalogues over io-mbox's lock host and io-time-std's module, in temporary directories, never a real mailbox, through tests/on_disk/mod.rs (`OnDisk`, the catalogue and the `MboxSession` of the store, the system temporary directory as the fallback of rewrites), or against real programs (procmail's formail and lockfile, GNU mailutils), those tests ignored unless the programs are on the PATH. No module of the tests' own SHALL stand in for the host: tests/client.rs's `hooked` host loop and `watched` module are left only for two tests waiting on the owner (change two-level-tests, question 6). io-fs-std and io-time-std SHALL be dev-dependencies.

#### Scenario: A delivery agent's dotlock

- GIVEN a spool whose dotlock procmail's `lockfile` took
- WHEN io-mbox appends to it with no wait
- THEN the append fails busy and writes nothing, and succeeds once the dotlock is gone

#### Scenario: A file GNU mail rewrote

- GIVEN an mbox io-mbox wrote, from which GNU mail deleted a message
- WHEN io-mbox syncs, reads and flags the message left
- THEN it finds one message, and its flags are written beside the `X-IMAPbase` and `X-UID` fields mail added

## REMOVED Requirements
