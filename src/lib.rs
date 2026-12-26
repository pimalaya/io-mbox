#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]

//! # io-mbox
//!
//! I/O-free mbox coroutines on [io-free](io_free): every coroutine is an
//! `async fn` that asks its host for what it needs (read these bytes at
//! this offset, take this lock, sleep before retrying) instead of doing
//! it. The application owns the syscalls: its catalogue (`app!`) answers
//! each request, whatever the runtime. The `std` feature ships the
//! filesystem module answering the locks beside the files.
//!
//! ## The format
//!
//! An mbox is one file holding every message of a mailbox, each opened
//! by a `From_` line and followed by a blank line. It is a family of
//! de-facto formats rather than a standard: the four variants differ in
//! how a body line starting with `From ` is quoted, and flags live in
//! header fields. The crate reads all of them, writes mboxrd by default,
//! and follows the c-client conventions (UW-IMAP, Dovecot, mutt) for
//! flags, locking and rewrites, so the files it writes stay readable by
//! the tools that share them.
//!
//! ## Layout
//!
//! The pure parts come first. [`from_line`] parses and formats the
//! `From_` line, [`mod@format`] quotes and unquotes per variant, [`flag`]
//! reads and writes the flag fields, and [`scan`] holds
//! [`scan::MboxScanner`], the streaming parser turning chunks of a file
//! into [`entry::MboxEntry`]s with content ids. None of them does I/O or
//! is a coroutine.
//!
//! The coroutines build on them. [`index`] keeps the entries of a file
//! with the file state they describe, and [`index::sync`] brings them up
//! to date, scanning only what changed. [`entry`] reads messages
//! ([`entry::get`]), appends them ([`entry::append`]), rewrites flags and
//! removes messages in place ([`entry::update`]), and copies or moves
//! them between files ([`entry::copy`], [`entry::move`]). [`lock`] takes
//! and releases the dotlock and the fcntl lock around every write, and
//! [`range`] copies byte ranges chunk by chunk for the rewrites. [`mbox`]
//! creates, deletes, lists and renames whole mailboxes, and [`store`]
//! maps mailbox names to files.
//!
//! Shared across them, [`coroutine`] holds the [`coroutine::Mbox`]
//! vocabulary and the [`coroutine::MboxWriteIo`] capability, and [`path`]
//! the filesystem and logical path types.
//!
//! ## Requests
//!
//! Files go through io-fs's filesystem group ([`io_fs`]), one path
//! per request: ranged reads and writes, truncation, metadata, renames.
//! The locks are this crate's own group ([`lock::MboxLocks`]), and a
//! writer waits between two attempts at a busy lock with io-time's
//! [`TimeSleep`](io_time::TimeSleep). A writer asks io-time's
//! [`TimeWall`](io_time::TimeWall), the time since the Unix epoch, where
//! it uses it: to date a `From_` line, to name the temporary file of a
//! rewrite, and at each attempt at a busy dotlock to judge its age.
//!
//! ## Commands
//!
//! [`client::MboxRun`] and [`client::MboxRunAsync`] (`client` feature)
//! extend io-free's runners with every operation, by path or by mailbox
//! name through a [`client::MboxSession`], failing with
//! [`client::error::MboxClientError`]. The crate ships no client
//! building its own host: an application names
//! [`lock::host::MboxLockHost`] (`std` feature), io-fs-std's filesystem
//! module with the locks beside it, as its filesystem module, and a time
//! module such as io-time-std's.
//!
//! ## Memory
//!
//! Reads are chunked and the scanner keeps at most one line, one header
//! and the volatile fields of the message in progress, so scanning a file
//! of any size runs in bounded memory. Rewrites copy through a temporary
//! file rather than memory. Only a message being read or appended is held
//! whole.
//!
//! ## Naming
//!
//! Public items follow the Domain-Target-Verb scheme
//! ([`entry::get::mbox_entry_get`], [`index::sync::mbox_index_sync`]) with
//! Error, Options and Output companions.
//!
//! ## Features
//!
//! The coroutines are always present and need no feature. `client` adds
//! the commands, `std` the lock host over io-fs-std, `serde` derives
//! serde for the index and its entries, so a caller can persist them, and
//! `pim` binds io-pim's contract ([`pim::MboxPimConfig`]).

#[macro_use]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "client")]
#[cfg_attr(docsrs, doc(cfg(feature = "client")))]
pub mod client;
pub mod coroutine;
pub mod entry;
pub mod flag;
pub mod format;
pub mod from_line;
mod header;
pub mod index;
pub mod lock;
pub mod mbox;
pub mod path;
#[cfg(feature = "pim")]
#[cfg_attr(docsrs, doc(cfg(feature = "pim")))]
pub mod pim;
pub mod range;
pub mod scan;
pub mod store;
