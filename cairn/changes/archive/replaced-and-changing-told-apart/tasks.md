---
cairn: tasks
change: replaced-and-changing-told-apart
---

- [x] Tests first, on the real hosts, each error built by its coroutine and turned into the client error as `run` does: `client::tests::a_replaced_mbox_is_found_under_any_write` (append, copy, update, move by its copy, move by its removal; a rewrite stopped half way through its copy back answers none) and `client::tests::a_changing_mbox_is_found_under_any_sync` (sync, update, move; a sync of a missing file answers none). Seen failing on the missing methods, then on two wrong arms (`Interrupted` looking inside its source, `Sync` answering none)
- [x] `mbox_replaced` on the append, update, copy, move and client errors
- [x] `mbox_changing` on the index sync, update, move and client errors
- [x] fmt, clippy on all targets, the suite with all features, the no_std and `client` builds
- [x] Fold into cairn/spec/client.md, log, archive; CHANGELOG
- [ ] Himalaya: replace `is_replaced` and `is_changing` of src/mbox/client.rs (not part of this change)
