//! # Entry get
//!
//! I/O-free coroutine reading one message of an mbox.
//!
//! The entry comes from an index that may be stale, so the bytes read
//! are scanned again and must yield the same content id. A mismatch means
//! another client rewrote the file since, and the caller should sync
//! the index and retry.
//!
//! ## Example
//!
//! ```rust,no_run
//! # #[cfg(all(feature = "client", feature = "std"))]
//! # {
//! use io_free::app;
//! use io_mbox::client::{MboxRun, MboxSession};
//!
//! app! {
//!     fs: io_mbox::lock::host;
//!     time: io_time_std;
//! }
//!
//! let mut app = App::new(&());
//! let session = MboxSession::new("/path/to/mail");
//! let index = app
//!     .mbox_index_sync_by_name(&session, "archive", None)
//!     .unwrap()
//!     .index;
//! let entry = index.messages().next().unwrap().clone();
//! let message = app
//!     .mbox_entry_get_by_name(&session, "archive", entry)
//!     .unwrap();
//!
//! println!("{} bytes", message.contents.len());
//! # }
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_fs::file::FsFileReadRange;
use log::{debug, trace};

use crate::{
    coroutine::{MboxFsError, file_read},
    entry::{MboxEntry, MboxFullEntry},
    format::MboxFormat,
    index::sync::CHUNK_SIZE,
    path::MboxFsPath,
    scan::{MboxScanner, MboxScannerOptions},
};

/// Failure causes of [`mbox_entry_get`].
#[derive(Clone, Debug)]
pub enum MboxEntryGetError {
    /// The file no longer holds the message where the entry says.
    Stale(String),
    /// A filesystem request failed.
    Fs(MboxFsError),
}

impl fmt::Display for MboxEntryGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale(id) => write!(
                f,
                "Mbox message get failed: message {id} moved, sync the index and retry"
            ),
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxEntryGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Stale(_) => None,
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxFsError> for MboxEntryGetError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// Options of [`mbox_entry_get`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxEntryGetOptions {
    /// Quoting to undo, mboxrd when unset.
    pub format: MboxFormat,
    /// Scanner options the entry was produced with.
    pub scanner: MboxScannerOptions,
    /// Size of a read, 64 KiB when unset.
    pub chunk_size: Option<usize>,
}

/// Reads the message of `entry` from the mbox at `path`, checks it still
/// is the same message, and unquotes it.
pub async fn mbox_entry_get<V: Yields<FsFileReadRange>>(
    io: Io<V>,
    path: &MboxFsPath,
    entry: &MboxEntry,
    opts: &MboxEntryGetOptions,
) -> Result<MboxFullEntry, MboxEntryGetError> {
    let stale = || MboxEntryGetError::Stale(entry.id.clone());
    let total = entry.end() - entry.offset;
    let chunk_size = opts.chunk_size.unwrap_or(CHUNK_SIZE).max(1) as u64;
    let mut bytes = Vec::with_capacity(total as usize);

    if total == 0 {
        return Err(stale());
    }

    while (bytes.len() as u64) < total {
        let offset = entry.offset + bytes.len() as u64;
        let len = chunk_size.min(entry.end() - offset) as usize;
        let chunk = file_read(io, path, offset, len).await?;

        if chunk.is_empty() {
            return Err(stale());
        }

        bytes.extend(chunk);
        bytes.truncate(total as usize);
    }

    let mut scanner = MboxScanner::new(entry.offset, opts.scanner.clone());
    let mut entries = scanner.feed(&bytes);

    if bytes.ends_with(b"\n") {
        entries.extend(scanner.feed(b"\n"));
    }

    entries.extend(scanner.finish());

    let hash = entry.id.split('-').next().unwrap_or_default();
    let fresh = match entries.as_slice() {
        [fresh] if fresh.id == hash && fresh.len == entry.len => fresh,
        _ => return Err(stale()),
    };

    let skip = (fresh.message_offset - fresh.offset) as usize;
    let contents = opts.format.unescape(&bytes[skip..]);

    let entry = MboxEntry {
        flags: fresh.flags.clone(),
        ..entry.clone()
    };

    debug!("got mbox message");
    trace!("id: {}", entry.id);
    Ok(MboxFullEntry { entry, contents })
}
