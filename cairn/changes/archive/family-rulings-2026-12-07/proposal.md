---
cairn: change
id: family-rulings-2026-12-07
status: landed
created: 2026-12-07
---

# The family rulings of 2026-12-07

## Why

The owner ruled on io-smtp on 2026-12-07 and carried several rulings to the whole family (io-free cairn/changes/family-migration, section "Owner rulings, 2026-12-07 (io-smtp review)"), io-smtp being the reference. Three reach io-mbox: where the tests live, the split of a client.rs mixing concerns, and the layout guard. The options rename does not apply (io-mbox has no connect options), nor memchr (io-mbox already depends on it; src/scan.rs is the mbox scanner, not a byte search).

## What

- Ruling 1, tests. src/ keeps only unit tests of private items; the scripted host (src/coroutine/script.rs) moves to tests/scripted/mod.rs, and every test going through the public API moves to tests/, one submodule per source file, in six topical binaries: tests/client.rs, tests/entry.rs (append, get, move, update, range), tests/format.rs (flag, format, From_ line, path, store, scanner), tests/index.rs, tests/lock.rs and tests/mbox.rs. Kept in src/: the private header helpers (src/header.rs), the temporary file placement of `MboxClientStd`, which goes through its private `temp_dirs` (src/client/std.rs), `tail_hash` and `tail_range` (src/index.rs), `max_attempts` (src/lock/acquire.rs), `locate` and `strip_spans` (src/entry/update.rs), and the scanner's shadow scans and `base32` (src/scan.rs). No API widened: a moved test needing a private constant takes the spec's value (the 100 ms retry, the 256 reads between dotlock refreshes, the 64 KiB read size, the three scan passes, the 4 KiB line, the four nested ranges), and the index test needing a tail hash takes it from a sync of the four bytes it reads.
- Ruling 3, client.rs split (1741 lines, 838 without its tests; crate-007): client.rs keeps the traits, their macro and `IO`; client/error.rs holds `MboxClientError` and its questions (`lock_busy`, `dotlock_denied`, `mbox_replaced`, `mbox_changing`); client/std.rs (`std`) holds `MboxClientStd` and its pump. No client/connect.rs and no `connect` feature: a filesystem client opens no connection, so there is no runtime-free preparation to share with a future async client. No re-export. Breaking: `client::MboxClientError` is `client::error::MboxClientError`, `client::MboxClientStd` is `client::std::MboxClientStd`.
- Ruling 5, the guard: .github/scripts/check-rust-layout.sh exits 0 (42 hits before): a `//! # Title` header on every module, test and example, the `core` import of client.rs back in its block, `MboxFsError` and `MboxKeywordError` first in their files, each type followed by its inherent then its trait impls, consts first, pub before private.
