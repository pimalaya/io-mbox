---
cairn: spec
capability: testing
status: current
---

# Testing

Where the tests live.

### Requirement: Public-API tests live in tests/

A test going through the public API SHALL live in tests/, the scripted host in tests/scripted/mod.rs; src/ SHALL hold only unit tests of private items. A test SHALL never widen the API.

#### Scenario: A coroutine test

- GIVEN a test driving a public coroutine on the scripted host
- WHEN it is written
- THEN it lives in a topical file of tests/, in a submodule named after the source file

### Requirement: Commands run on test catalogues

The commands SHALL be tested on `app!` catalogues over io-mbox's lock host and io-free-hosts' `time::std`, in temporary directories, never a real mailbox, through tests/on_disk/mod.rs (`OnDisk`, the catalogue and the `MboxSession` of the store, the system temporary directory as the fallback of rewrites); a test needing to watch or interrupt requests names a module of its own wrapping the lock host. A test hooking every request of a coroutine pumps it over the `Mbox` vocabulary, answered by the lock host and io-free-hosts' `TimeHostStd`. io-free-hosts SHALL be a dev-dependency with its `std`, `fs` and `time` features.
