//! # Entry copy
//!
//! I/O-free coroutine copying messages from one mbox to another.
//!
//! Each message is read with [`mbox_entry_get`] then appended with
//! [`mbox_entry_append`](crate::entry::append::mbox_entry_append), one at
//! a time so memory holds a single message. The copy keeps the flags and
//! the `From_` line sender and date.

use core::{error::Error, fmt, time::Duration};

use alloc::vec::Vec;

use io_free::io::Io;
use log::debug;

use crate::{
    coroutine::{MboxWallClock, MboxWriteIo},
    entry::{
        MboxEntry,
        append::{MboxEntryAppendError, MboxEntryAppendItem, MboxEntryAppendOptions, entry_append},
        get::{MboxEntryGetError, MboxEntryGetOptions, mbox_entry_get},
    },
    format::MboxFormat,
    lock::{MboxLockOptions, acquire::MboxLockAcquireError},
    path::MboxFsPath,
    scan::MboxScannerOptions,
};

/// Failure causes of [`mbox_entry_copy`].
#[derive(Clone, Debug)]
pub enum MboxEntryCopyError {
    /// A message could not be read.
    Get(MboxEntryGetError),
    /// A message could not be appended.
    Append(MboxEntryAppendError),
}

impl MboxEntryCopyError {
    /// The lock error this copy failed with, if any.
    pub fn lock(&self) -> Option<&MboxLockAcquireError> {
        match self {
            Self::Append(err) => err.lock(),
            Self::Get(_) => None,
        }
    }

    /// The mbox this copy found replaced behind its locks, if any.
    pub fn mbox_replaced(&self) -> Option<&MboxFsPath> {
        match self {
            Self::Append(err) => err.mbox_replaced(),
            Self::Get(_) => None,
        }
    }
}

impl fmt::Display for MboxEntryCopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Get(err) => fmt::Display::fmt(err, f),
            Self::Append(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxEntryCopyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Get(err) => err.source(),
            Self::Append(err) => err.source(),
        }
    }
}

impl From<MboxEntryGetError> for MboxEntryCopyError {
    fn from(err: MboxEntryGetError) -> Self {
        Self::Get(err)
    }
}

impl From<MboxEntryAppendError> for MboxEntryCopyError {
    fn from(err: MboxEntryAppendError) -> Self {
        Self::Append(err)
    }
}

/// Options of [`mbox_entry_copy`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxEntryCopyOptions {
    /// Format of both files, mboxrd when unset.
    pub format: MboxFormat,
    /// Locks to take on the target.
    pub lock: MboxLockOptions,
    /// Scanner options the entries are produced with.
    pub scanner: MboxScannerOptions,
    /// Size of a read, 64 KiB when unset.
    pub chunk_size: Option<usize>,
}

/// Copies `entries` of the mbox at `src` to the end of the mbox at `dst`.
///
/// `now` is the wall clock, the time since the Unix epoch, which a busy
/// dotlock's age is judged against.
pub async fn mbox_entry_copy<V: MboxWriteIo>(
    io: Io<V>,
    src: &MboxFsPath,
    dst: &MboxFsPath,
    entries: &[MboxEntry],
    opts: &MboxEntryCopyOptions,
    now: Duration,
) -> Result<Vec<MboxEntry>, MboxEntryCopyError> {
    let mut clock = MboxWallClock::start(io, now, &opts.lock).await;

    entry_copy(io, src, dst, entries, opts, &mut clock).await
}

/// Copies as [`mbox_entry_copy`] does, the wall clock read from `clock`,
/// which the coroutine given it started.
pub(crate) async fn entry_copy<V: MboxWriteIo>(
    io: Io<V>,
    src: &MboxFsPath,
    dst: &MboxFsPath,
    entries: &[MboxEntry],
    opts: &MboxEntryCopyOptions,
    clock: &mut MboxWallClock,
) -> Result<Vec<MboxEntry>, MboxEntryCopyError> {
    let get_opts = MboxEntryGetOptions {
        format: opts.format,
        scanner: opts.scanner.clone(),
        chunk_size: opts.chunk_size,
    };
    let append_opts = MboxEntryAppendOptions {
        format: opts.format,
        lock: opts.lock.clone(),
        scanner: opts.scanner.clone(),
    };
    let mut copied = Vec::with_capacity(entries.len());

    for entry in entries {
        let message = mbox_entry_get(io, src, entry, &get_opts).await?;
        let item = MboxEntryAppendItem {
            contents: message.contents,
            flags: message.entry.flags,
            sender: Some(message.entry.sender),
            timestamp: Some(message.entry.timestamp),
        };
        let appended = entry_append(io, dst, &[item], &append_opts, clock).await?;
        copied.extend(appended);
    }

    debug!("copied mbox messages");
    Ok(copied)
}
