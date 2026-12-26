---
cairn: tasks
change: the-app-catalogue
---

# Tasks

- [x] Coroutines and tests on io-free master's paths by concern
- [x] src/lock.rs: `MboxLocksAbort`, the `MboxFs` vocabulary, the lock requests routed to `slot::Fs`
- [x] src/lock/host.rs: `MboxLockHost` owning io-free-hosts' `FsHostStd`, `Module`, `Serve<MboxFs, V>`, the `Module` and `Slot` aliases
- [x] src/client.rs: `MboxClientIo`, `MboxSession`, `MboxRun` and `MboxRunAsync` through `run_traits!`; src/client/std.rs deleted; `MboxClientError` without `Transport`, `RangeCopy`, `LockAcquire`, `LockRelease`
- [x] Cargo.toml: pimalaya-stream removed, `std` on io-free-hosts (`std`, `fs`) and libc and no longer implying `client`, io-free-hosts as a dev-dependency (`std`, `fs`, `time`) patched on its master branch; the example and tests/integration.rs need `parser`
- [x] Tests on catalogues (tests/on_disk/mod.rs), hooked pumps on the lock host, the std client's unit tests moved, the abort test
- [x] Example and doc examples on `app!`
- [x] Docs: src/lib.rs header, README, CHANGELOG, AGENTS.md, CONTRIBUTING.md
- [x] Spec folded (client, write, testing), log written
- [x] Gate: fmt, clippy on all targets with warnings denied (all features, none, `client`, `std`, `client,std`, default), tests (all, none, default), doc with warnings denied, layout guard, cairn/verify.sh
