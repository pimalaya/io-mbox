---
cairn: spec
capability: client
status: current
---

# Client

How the client traits, the std client and its lock host answer the coroutines.

### Requirement: fcntl locks conflict with MTAs

On Linux the fcntl lock SHALL be an open file description lock (`F_OFD_SETLK`), which conflicts with the classic POSIX locks MTAs take, and a classic `F_SETLK` on other Unix systems. On Windows it SHALL be a no-op. The lock host SHALL take it on the descriptor `FsHost::hold` gives, so every request on the locked mbox goes through that descriptor, a request whose path no longer leads to it refused rather than sent to another file, and SHALL release it by closing that descriptor.

### Requirement: A failed run cleans up but keeps recoverable data

When a write fails, the coroutine SHALL release its locks, and SHALL remove the temporary file it created unless the copy back wrote to the mbox since: the file then holds the only intact copy of the mbox tail, and SHALL be kept and named in the error (`MboxEntryUpdateError::Interrupted`), with the mbox and the offset its first byte belongs at. When a run fails, the std client SHALL remove the dotlocks it created that are still its own and close the files it locked. An append whose write fails SHALL leave the file at its previous size, which the host restores.

### Requirement: The temporary file of a rewrite is private and beside the mbox

The temporary file of a rewrite SHALL be created, new and readable and writable by its owner alone where the platform has such permissions, in the configured directory when there is one, else in the directory of the mbox, hidden, so it shares its filesystem, and else in the fallback directory when the directory of the mbox refuses it; the std client SHALL give the system temporary directory as the fallback. It SHALL be named after the wall clock the rewrite was given and a counter, the next name tried while one is taken.

### Requirement: A dotlock is only touched while it is this run's

A dotlock SHALL hold the pid of the process. The lock host SHALL refresh, release or clean up a dotlock only while the file still is the one it created, by its inode and the pid it holds. A dotlock another writer replaced SHALL be left in place, and releasing a dotlock already gone SHALL succeed.

### Requirement: A denied dotlock names the option

Failing to create a dotlock for lack of permission, as in a spool directory the user cannot write to, SHALL fail the acquire with an error telling to skip dotlocking (`MboxLockAcquireError::DotlockDenied`), which the client error SHALL give through `dotlock_denied`.

### Requirement: A busy lock is told apart

The client error SHALL tell a lock another process held past the timeout, whichever write wanted it, from any other failure, so a caller can offer a retry.

### Requirement: Listing leaves out files that are no mbox

The client's listing SHALL leave out a file below the root that does not open on a `From_` line, leading blank lines aside, as mutt refuses such a file. An empty file, a file it cannot read and the spool SHALL stay listed, but a spool that is a directory SHALL be left out.

### Requirement: A client trait pair

The `client` feature SHALL offer the `MboxClient` and `MboxClientAsync` traits, every coroutine a method over one `run` method, their error (`client::error::MboxClientError`) and the vocabulary token, without `std`. The `std` feature SHALL offer `client::std::MboxClientStd`, answering each run with a fresh `FsHost`, `MboxLockHost` and `TimeHost`. Its own methods SHALL only add what the trait methods lack (mailbox names resolved through its store, options from its configuration, the wall clock read for the run) and SHALL be named after the trait operation they run, Target_Verb, with `_by_name` (`entry_get_by_id` and `mbox_list_readable` where they do more), `mbox_resolve` giving the path a name resolves to and `exec` running a coroutine from `&self` as `run` does. `mbox_list_readable` SHALL read the first bytes of each listed file and the spool's metadata with std directly, outside the hosts, as a filter over the listing coroutine's result.

### Requirement: One writer per mbox per lock host

`MboxLockHost` SHALL answer busy an fcntl lock of a file it locked already, by its path or, on Unix, by another path to the same file, leaving the first lock held, so two coroutines on one host never share a lock that the first unlock would drop. Its `abort` SHALL clean up every lock it holds, whichever coroutine took it.

### Requirement: A root that is a file fails to list

A listing whose root reads as missing SHALL stat it, and SHALL fail (`MboxListError::NotDir`) when something other than a directory is there; a missing root SHALL list empty.

### Requirement: Each error says its own level

Every error SHALL be written by hand, its `Display` saying its own level only and the error it wraps returned by `source()` alone. An error forwarding a coroutine's (a client error variant, a `Lock`, `Unlock`, `Sync`, `Copy` or `Fs` variant) SHALL forward both its message and its source. The client error's variants SHALL be named after the coroutine they carry, Target_Verb without the crate prefix (`MboxCreate`, `EntryAppend`, `LockAcquire`).

#### Scenario: A rewrite failing during its copy back

- GIVEN a rewrite whose copy back over the mbox fails on a filesystem request
- WHEN its error is printed
- THEN the message names the temporary file kept and the mbox, and the filesystem failure is its source, not part of its message

### Requirement: A replaced or changing mbox is told apart

The error of every coroutine that can hold one SHALL give the mbox another program replaced behind the locks of a write through `mbox_replaced`, and the mbox an index sync gave up on as changing through `mbox_changing`, each error answering for itself and for the errors it wraps. The client error SHALL give both whichever coroutine failed, so a caller can offer a retry without naming a nesting. A rewrite that kept or left its temporary file (`MboxEntryUpdateError::Interrupted`, `TempLeft`) SHALL answer neither, whatever stopped it. Each answer SHALL be a match naming every variant, so an error gaining a variant, or the client error a coroutine, does not compile until it answers.

#### Scenario: A move whose source was replaced

- GIVEN a move whose copy is done, and another program replacing the source once the removal locked it
- WHEN the client error is asked `mbox_replaced`
- THEN it gives the path of the source

#### Scenario: A rewrite stopped half way through its copy back

- GIVEN a rewrite whose copy back wrote once before finding the mbox replaced
- WHEN its error, naming the temporary file kept, is asked `mbox_replaced`
- THEN it gives none

#### Scenario: A move whose source keeps changing

- GIVEN a move whose removal syncs a source another program rewrites in place on every pass
- WHEN the client error is asked `mbox_changing`
- THEN it gives the path of the source
