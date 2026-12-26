---
cairn: log
change: search-evaluated-in-the-binding
landed: 2026-12-20
---

# The search evaluated in the coroutine

Driven by io-pim's change search-evaluated-in-the-binding (io-pim cairn/changes/search-evaluated-in-the-binding) and planned in io-pimdir's cairn/changes/the-store-on-io-free (night.md). No change folder here: the change is recorded in io-pim.

- 452c363: the envelope search evaluates `PimSearch::filter` in the coroutine with io-pimdir's `pim_search_hit` on `PimdirMail::read(raw, flags)`, the flags spelled by `pim_search_flags`; the `Yields<PimSearchMatch>` bound and the private `Keep` trait with `Every` and `Hits` are gone. The `pim` feature takes io-pimdir (feature `pim`, path patch), which pulls no SQLite. A day reads the span of its `PimSearchDay`, so a search keeps v3's days in the user's zone.

Gate: tests and clippy `--all-features`; Himalaya's local parity at 1450 of 1456, its mbox search cases unchanged.

Capabilities moved: pim ("The contract is implemented on the configuration": its scenario reads the search evaluated in the coroutine, no longer asking the host whether each message is a hit).
