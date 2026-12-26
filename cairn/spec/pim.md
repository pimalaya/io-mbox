---
cairn: spec
capability: pim
status: current
---

# The pim binding

How the `pim` feature serves io-pim's contract: an mbox store as a backend, keeping no session.

### Requirement: The contract is implemented on the configuration

`MboxPimConfig`, holding the `MboxSession` of the store and whether a mailbox may be an absolute path (`absolute`), SHALL implement io-pim's `PimBackend` with `type Session = ()`, and every capability trait of io-pim on it, each method taking `&self`, an `Io<V>`, the `&mut ()` its caller lends and the capability's params struct (`PimEnvelopeListParams`, `PimMailboxCreateParams`, `PimMessageAddParams`, `PimFlagWriteParams`, and so on), and giving the capability's output struct (`PimEnvelopes`, `PimMailboxCreated`, `PimMessageAdded`, `PimFlagged`, and so on). The binding SHALL keep no state between calls, each call syncing the index of the file it reads. The capability traits implemented SHALL be io-pim's `Send` variants: every future the binding gives SHALL be `Send`. A capability an mbox store does not serve (submit, vacation) keeps the contract's default, answered `Unsupported`. A mailbox listing SHALL give no alias resolution (`aliases` empty), and a flag write each flag spelled as it was given (`PimFlagged::spellings`).

#### Scenario: A listing then a search

- GIVEN a configuration over a store holding an mbox `work`
- WHEN the caller lists the envelopes of `work`, then searches it
- THEN both read the file through the filesystem requests alone, the search evaluated in the coroutine with io-pimdir's `pim_search_hit` on each message and its flags

### Requirement: A session opens and closes nothing

`PimSessionOpen::session_open` SHALL ask nothing of the host and ignore any secret given, and `session_close` SHALL ask nothing. The binding SHALL ask the host no secret, and give no wall clock to the coroutines it runs: a write asks `TimeWall` of the catalogue where it uses it (see the coroutine capability).

#### Scenario: An open with a secret

- GIVEN a configuration and a secret
- WHEN a session opens, then closes
- THEN no request is asked

### Requirement: The pim binding needs no std

The `pim` feature SHALL imply `client` and not `std`, so it builds `no_std`. Its mailbox checks SHALL read a mailbox argument as text, with the meaning std's paths give it on the target: absolute when rooted (`/`) on Unix, and on Windows when it opens on a drive and a root (`C:\`, `C:/`) or on two separators (a UNC, device or verbatim prefix); `..` refused as a level between `/` separators on Unix, and on Windows between either separator, a leading drive (`C:`) set apart.

#### Scenario: A name climbing out of the store

- GIVEN a name `a/../b`
- WHEN the binding checks it
- THEN it is refused as not relative or holding `..`, on every target
