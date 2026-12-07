//! # Entry move
//!
//! I/O-free coroutine moving messages from one mbox to another.
//!
//! A move is a [`mbox_entry_copy`](crate::entry::copy::mbox_entry_copy)
//! followed by a
//! [`mbox_entry_update`](crate::entry::update::mbox_entry_update) removing
//! the copied messages from the source. The two files are never locked
//! together: a crash between the steps leaves the messages in both files,
//! never in neither.

use core::{error::Error, fmt, time::Duration};

use alloc::{collections::BTreeMap, vec::Vec};

use io_free::io::Io;
use log::debug;

use crate::{
    coroutine::{MboxWallClock, MboxWriteIo},
    entry::{
        MboxEntry,
        copy::{MboxEntryCopyError, MboxEntryCopyOptions, entry_copy},
        update::{MboxEntryUpdateEdit, MboxEntryUpdateError, MboxEntryUpdateOptions, entry_update},
    },
    format::MboxFormat,
    index::MboxIndex,
    lock::{MboxLockOptions, acquire::MboxLockAcquireError},
    path::MboxFsPath,
    scan::MboxScannerOptions,
};

/// Failure causes of [`mbox_entry_move`].
#[derive(Clone, Debug)]
pub enum MboxEntryMoveError {
    /// The messages could not be copied.
    Copy(MboxEntryCopyError),
    /// The messages could not be removed from the source.
    Update(MboxEntryUpdateError),
}

impl MboxEntryMoveError {
    /// The lock error this move failed with, if any.
    pub fn lock(&self) -> Option<&MboxLockAcquireError> {
        match self {
            Self::Copy(err) => err.lock(),
            Self::Update(err) => err.lock(),
        }
    }

    /// The mbox this move found replaced behind its locks, if any.
    pub fn mbox_replaced(&self) -> Option<&MboxFsPath> {
        match self {
            Self::Copy(err) => err.mbox_replaced(),
            Self::Update(err) => err.mbox_replaced(),
        }
    }

    /// The mbox this move found changing on every pass of its sync, if any.
    pub fn mbox_changing(&self) -> Option<&MboxFsPath> {
        match self {
            Self::Update(err) => err.mbox_changing(),
            Self::Copy(_) => None,
        }
    }
}

impl fmt::Display for MboxEntryMoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Copy(err) => fmt::Display::fmt(err, f),
            Self::Update(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxEntryMoveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Copy(err) => err.source(),
            Self::Update(err) => err.source(),
        }
    }
}

impl From<MboxEntryCopyError> for MboxEntryMoveError {
    fn from(err: MboxEntryCopyError) -> Self {
        Self::Copy(err)
    }
}

impl From<MboxEntryUpdateError> for MboxEntryMoveError {
    fn from(err: MboxEntryUpdateError) -> Self {
        Self::Update(err)
    }
}

/// Options of [`mbox_entry_move`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxEntryMoveOptions {
    /// Format of both files, mboxrd when unset.
    pub format: MboxFormat,
    /// Locks to take on each file.
    pub lock: MboxLockOptions,
    /// Scanner options the entries are produced with.
    pub scanner: MboxScannerOptions,
    /// Size of a read, 64 KiB when unset.
    pub chunk_size: Option<usize>,
    /// Directory holding the temporary file of the source's rewrite, see
    /// [`MboxEntryUpdateOptions::temp_dir`].
    pub temp_dir: Option<MboxFsPath>,
    /// Directory holding it when the one of the source refuses it, see
    /// [`MboxEntryUpdateOptions::temp_fallback_dir`].
    pub temp_fallback_dir: Option<MboxFsPath>,
}

/// Result of [`mbox_entry_move`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxEntryMoveOutput {
    /// The moved messages, as appended to the target.
    pub entries: Vec<MboxEntry>,
    /// Index of the source once the messages are removed.
    pub index: MboxIndex,
}

/// Moves `entries` of the mbox at `src` to the end of the mbox at `dst`.
///
/// `index`, the index of the source, is synced under lock before the
/// removal. `now` is the wall clock, the time since the Unix epoch, which
/// a busy dotlock's age is judged against.
pub async fn mbox_entry_move<V: MboxWriteIo>(
    io: Io<V>,
    src: &MboxFsPath,
    dst: &MboxFsPath,
    entries: &[MboxEntry],
    index: Option<MboxIndex>,
    opts: &MboxEntryMoveOptions,
    now: Duration,
) -> Result<MboxEntryMoveOutput, MboxEntryMoveError> {
    let copy_opts = MboxEntryCopyOptions {
        format: opts.format,
        lock: opts.lock.clone(),
        scanner: opts.scanner.clone(),
        chunk_size: opts.chunk_size,
    };
    let mut clock = MboxWallClock::start(io, now, &opts.lock).await;
    let moved = entry_copy(io, src, dst, entries, &copy_opts, &mut clock).await?;

    let edits: BTreeMap<_, _> = entries
        .iter()
        .map(|entry| (entry.id.clone(), MboxEntryUpdateEdit::Remove))
        .collect();
    let update_opts = MboxEntryUpdateOptions {
        lock: opts.lock.clone(),
        scanner: opts.scanner.clone(),
        chunk_size: opts.chunk_size,
        temp_dir: opts.temp_dir.clone(),
        temp_fallback_dir: opts.temp_fallback_dir.clone(),
    };
    let output = entry_update(io, src, &edits, index, &update_opts, &mut clock).await?;

    debug!("moved mbox messages");
    Ok(MboxEntryMoveOutput {
        entries: moved,
        index: output.index,
    })
}
