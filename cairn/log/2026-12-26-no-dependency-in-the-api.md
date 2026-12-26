---
cairn: log
change: no-dependency-in-the-api
landed: 2026-12-26
---

# No dependency in the API

The audit before the merge listed every type of another crate the public API names: each one makes a breaking release of that crate one of this one.

- The feature `parser` is gone with `MboxFullEntry::parsed`: it gave a type of mail-parser, which no application of the family reads any more. The tests keep mail-parser as the oracle.
- `serde` stays: an index is stored by the caller.

Capabilities touched: client.
