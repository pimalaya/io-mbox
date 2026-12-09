//! # Index sync
//!
//! I/O-free coroutine bringing an [`MboxIndex`] up to date with its file.
//!
//! ## Example
//!
//! ```rust,no_run
//! # #[cfg(all(feature = "client", feature = "std"))]
//! # {
//! use io_free::run::Run;
//! use io_mbox::{client::MboxSession, index::sync::*};
//!
//! io_free::app! {
//!     fs: io_mbox::lock::host;
//!     time: io_free_hosts::time::std;
//! }
//!
//! let mut app = App::new(&());
//! let session = MboxSession::new("/path/to/mail");
//! let path = session.mbox_resolve("archive").unwrap();
//! let opts = MboxIndexSyncOptions::default();
//! let output = app
//!     .run(|io| mbox_index_sync(io, &path, None, &opts))
//!     .unwrap();
//!
//! println!("{} messages", output.index.messages().count());
//! # }
//! ```

use core::{error::Error, fmt};

use alloc::vec::Vec;

use io_free::{fs::FsIo, io::Io};
use log::{debug, trace};

use crate::{
    coroutine::{MboxFileMeta, MboxFsError, MboxNoTick, MboxReadTick, file_meta, file_read_tick},
    index::{MboxIndex, tail_hash, tail_range},
    path::MboxFsPath,
    scan::{MboxScanner, MboxScannerOptions},
};

/// Default size of a read.
pub(crate) const CHUNK_SIZE: usize = 64 * 1024;

/// Scans a sync makes of a file at most: the first, and the whole scans
/// again of a file whose part already scanned changed during the one
/// before (replaced or rewritten, not only grown).
pub(crate) const SCAN_PASSES: u32 = 3;

/// Failure causes of [`mbox_index_sync`].
#[derive(Clone, Debug)]
pub enum MboxIndexSyncError {
    /// The file does not exist.
    NotFound(MboxFsPath),
    /// The part of the file already scanned kept changing during the scan
    /// (the file replaced or rewritten), each of the three passes a sync
    /// makes finding it changed once done: retry later.
    Changing(MboxFsPath),
    /// A filesystem request failed.
    Fs(MboxFsError),
}

impl MboxIndexSyncError {
    /// The mbox this sync found changing on every pass of its scan, if any.
    pub fn mbox_changing(&self) -> Option<&MboxFsPath> {
        match self {
            Self::Changing(path) => Some(path),
            Self::NotFound(_) | Self::Fs(_) => None,
        }
    }
}

impl fmt::Display for MboxIndexSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "Mbox index sync failed: {path} not found"),
            Self::Changing(path) => write!(
                f,
                "Mbox index sync failed: {path} kept changing during the scan, retry later"
            ),
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxIndexSyncError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotFound(_) | Self::Changing(_) => None,
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxFsError> for MboxIndexSyncError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// Options of [`mbox_index_sync`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxIndexSyncOptions {
    /// Scanner options. An index produced with other options is rebuilt.
    pub scanner: MboxScannerOptions,
    /// Size of a read, 64 KiB when unset.
    pub chunk_size: Option<usize>,
}

/// What [`mbox_index_sync`] did to the index it was given.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MboxIndexSyncOutcome {
    /// The file was unchanged, the index was reused as is.
    Reused,
    /// The file only grew, the new tail was scanned.
    Resumed,
    /// The whole file was scanned.
    Rebuilt,
}

/// Result of [`mbox_index_sync`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MboxIndexSyncOutput {
    /// The up-to-date index.
    pub index: MboxIndex,
    /// How it was obtained.
    pub outcome: MboxIndexSyncOutcome,
}

/// Brings `index`, if any, up to date with the file at `path`, scanning
/// as little as the file changes allow.
pub async fn mbox_index_sync<V: FsIo>(
    io: Io<V>,
    path: &MboxFsPath,
    index: Option<MboxIndex>,
    opts: &MboxIndexSyncOptions,
) -> Result<MboxIndexSyncOutput, MboxIndexSyncError> {
    index_sync(io, &mut MboxNoTick, path, index, opts).await
}

/// Syncs as [`mbox_index_sync`] does, ticking after each read.
pub(crate) async fn index_sync<V, T>(
    io: Io<V>,
    tick: &mut T,
    path: &MboxFsPath,
    index: Option<MboxIndex>,
    opts: &MboxIndexSyncOptions,
) -> Result<MboxIndexSyncOutput, MboxIndexSyncError>
where
    V: FsIo,
    T: MboxReadTick<V>,
{
    let Some(meta) = file_meta(io, path).await? else {
        return Err(MboxIndexSyncError::NotFound(path.clone()));
    };

    trace!("meta: {meta:?}");

    let Some(index) = index.filter(|index| index.opts == opts.scanner) else {
        return scan(io, tick, path, meta, None, opts).await;
    };

    if index.meta == meta {
        debug!("mbox unchanged, reuse index");
        let outcome = MboxIndexSyncOutcome::Reused;
        return Ok(MboxIndexSyncOutput { index, outcome });
    }

    if index.meta.size == 0 || meta.size <= index.meta.size || meta.inode != index.meta.inode {
        return scan(io, tick, path, meta, None, opts).await;
    }

    let (offset, len) = tail_range(index.meta.size);
    let bytes = file_read_tick(io, tick, path, offset, len).await?;

    if tail_hash(&bytes) == index.tail {
        scan(io, tick, path, meta, Some(index), opts).await
    } else {
        debug!("mbox tail changed, rebuild index");
        scan(io, tick, path, meta, None, opts).await
    }
}

/// Scans the file from the last entry of a still-valid index, or from its
/// start, then hashes its tail.
///
/// The scan reads the file up to the size `meta` gives, so a file another
/// program appends to meanwhile keeps every offset scanned valid, and the
/// next sync resumes from its tail. A file whose part already scanned may
/// have changed during the scan (replaced or rewritten: another inode
/// where the platform has inodes, a size below the end scanned, or the
/// last 4 KiB scanned no longer what the file holds there) may have
/// answered the reads from two contents, so it is scanned again whole,
/// [`SCAN_PASSES`] times at most. A file still changing so after the last
/// pass fails the sync ([`MboxIndexSyncError::Changing`]) rather than give
/// an index mixing two contents.
///
/// Where the platform has no inodes, a file replaced before the scan
/// reached its last 4 KiB by one holding the same bytes there is not
/// seen, as the resume of [`mbox_index_sync`] does not see it either.
async fn scan<V, T>(
    io: Io<V>,
    tick: &mut T,
    path: &MboxFsPath,
    mut meta: MboxFileMeta,
    mut resume: Option<MboxIndex>,
    opts: &MboxIndexSyncOptions,
) -> Result<MboxIndexSyncOutput, MboxIndexSyncError>
where
    V: FsIo,
    T: MboxReadTick<V>,
{
    for _ in 0..SCAN_PASSES {
        let (output, tail_kept) = scan_once(io, tick, path, meta, resume, opts).await?;

        let Some(after) = file_meta(io, path).await? else {
            return Err(MboxIndexSyncError::NotFound(path.clone()));
        };

        if tail_kept && after.inode == meta.inode && after.size >= meta.size {
            return Ok(output);
        }

        debug!("mbox scanned part changed during the scan, rebuild index");
        trace!("meta: {after:?}");
        meta = after;
        resume = None;
    }

    Err(MboxIndexSyncError::Changing(path.clone()))
}

/// Scans the file once, as [`scan`] does, against the stat `meta`; gives
/// the index, and whether the last 4 KiB scanned are what the file holds
/// there once the scan is done.
async fn scan_once<V, T>(
    io: Io<V>,
    tick: &mut T,
    path: &MboxFsPath,
    meta: MboxFileMeta,
    resume: Option<MboxIndex>,
    opts: &MboxIndexSyncOptions,
) -> Result<(MboxIndexSyncOutput, bool), MboxIndexSyncError>
where
    V: FsIo,
    T: MboxReadTick<V>,
{
    let chunk_size = opts.chunk_size.unwrap_or(CHUNK_SIZE).max(1) as u64;

    let (mut entries, mut scanner, outcome) = match resume {
        Some(mut index) if !index.entries.is_empty() => {
            let last = index.entries.pop().map(|entry| entry.offset).unwrap_or(0);
            let mut scanner = MboxScanner::new(last, opts.scanner.clone());
            scanner.seed(index.entries.iter().map(|entry| entry.id.as_str()));
            debug!("resume mbox scan");
            trace!("offset: {last}");
            (index.entries, scanner, MboxIndexSyncOutcome::Resumed)
        }
        _ => {
            debug!("scan whole mbox");
            let scanner = MboxScanner::new(0, opts.scanner.clone());
            (Vec::new(), scanner, MboxIndexSyncOutcome::Rebuilt)
        }
    };

    let window = tail_range(meta.size).0.max(scanner.offset());
    let mut scanned = Vec::new();

    loop {
        let offset = scanner.offset();

        if offset >= meta.size {
            break;
        }

        let len = (meta.size - offset).min(chunk_size) as usize;
        let bytes = file_read_tick(io, tick, path, offset, len).await?;

        if bytes.is_empty() {
            break;
        }

        let skip = window.saturating_sub(offset).min(bytes.len() as u64);
        scanned.extend_from_slice(&bytes[skip as usize..]);
        entries.extend(scanner.feed(&bytes));
    }

    entries.extend(scanner.finish());

    let (offset, len) = tail_range(meta.size);
    let bytes = file_read_tick(io, tick, path, offset, len).await?;
    let skip = (window - offset).min(bytes.len() as u64);
    let tail_kept = bytes[skip as usize..] == scanned[..];

    let index = MboxIndex {
        meta,
        tail: tail_hash(&bytes),
        opts: opts.scanner.clone(),
        entries,
    };

    debug!("mbox index synced");
    trace!("entries: {}", index.entries.len());
    Ok((MboxIndexSyncOutput { index, outcome }, tail_kept))
}
