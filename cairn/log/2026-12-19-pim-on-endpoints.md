---
cairn: log
change: pim-on-endpoints
landed: 2026-12-19
---

# The pim binding on io-pim's endpoints

Driven by io-pim's change endpoints-by-delegation (io-pim cairn/changes/endpoints-by-delegation), which took over the binding shape of the-account-layer (io-pim cairn/changes/the-account-layer): the capability traits implemented on the binding's configuration, the session lent by the caller, params structs in and output structs out, a secret given in clear instead of asked of the host. No change folder here: the change is recorded in io-pim.

- 24f5e4d: `MboxPimBackend` is `MboxPimConfig`, implementing io-pim's `PimBackend` with `type Session = ()`, each capability taking `&self` and the lent `&mut ()`. `PimSessionOpen` opens and closes nothing, the secret ignored (secrecy joined the `pim` feature for its `SecretString`). io-pim became a path patch.
- 4b146bc, e8ae1d3, 87bceab: the mailbox, message, flag, search and vacation capabilities take their params structs and give their outputs (`PimMailboxCreated`, `PimMailboxRenamed`, `PimMailboxDeleted`, `PimMessageAdded`, `PimFlagged` with the flags' spellings, and so on); the listing gives no aliases.
- 4163d36: the wall clock asked where it is used, logged in cairn/log/2026-12-18-host-requests.md; the binding passes no `now`, and `pim` builds `no_std`.
- ae63edc: io-pim's capability traits now require `Send` futures; the envelope filter, an async closure whose future could not be named `Send`, is a private trait `Keep` with `Every` and `Hits`. No behaviour changed.
- e779c2e: pimalaya-config, io-notify and io-env patched in Cargo.toml for io-pim's secret source; no code change.

Capabilities moved: pim is new, with "The contract is implemented on the configuration" and "A session opens and closes nothing"; "The pim binding needs no std" moved there from client, unchanged. No earlier requirement of the binding existed to remove.
