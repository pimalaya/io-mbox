//! I/O-free coroutine reading one message of an mbox.
//!
//! The entry comes from an index that may be stale, so the bytes read
//! are scanned again and must yield the same content id. A mismatch means
//! another client rewrote the file since, and the caller should sync
//! the index and retry.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_mbox::client::MboxClientStd;
//!
//! let client = MboxClientStd::new("/path/to/mail");
//! let index = client.index_sync_by_name("archive", None).unwrap().index;
//! let entry = index.messages().next().unwrap();
//! let message = client.entry_get_by_name("archive", entry.clone()).unwrap();
//!
//! println!("{} bytes", message.contents.len());
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec::Vec};

use io_free::{fs::FsFileReadRange, io::Io, vocab::Yields};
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

#[cfg(test)]
mod tests {
    use alloc::{string::String, vec::Vec};

    use crate::{
        coroutine::script::{IO, Reply, host},
        entry::get::*,
        flag::MboxFlag,
        path::MboxFsPath,
        scan::MboxScanner,
    };

    const MBOX: &[u8] = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: one\n\n>From here\n\nFrom c@d Mon Jan  1 00:00:00 2024\nSubject: two\nStatus: R\n\nbody\n";

    fn entries(bytes: &[u8]) -> Vec<MboxEntry> {
        let mut scanner = MboxScanner::new(0, Default::default());
        let mut entries = scanner.feed(bytes);
        entries.extend(scanner.finish());
        entries
    }

    fn run(
        file: &[u8],
        entry: MboxEntry,
        chunk: usize,
    ) -> Result<MboxFullEntry, MboxEntryGetError> {
        let opts = MboxEntryGetOptions {
            chunk_size: Some(chunk),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let mut memfs = crate::coroutine::script::MemFs::default();
        memfs.files.insert("mbox".into(), file.to_vec());
        host(mbox_entry_get(IO, &path, &entry, &opts), |ask| {
            memfs.answer(ask)
        })
    }

    #[test]
    fn reads_and_unquotes() {
        let entries = entries(MBOX);
        for chunk in [1, 5, 4096] {
            let one = run(MBOX, entries[0].clone(), chunk).unwrap();
            assert_eq!(one.contents, b"Subject: one\n\nFrom here\n");
            let two = run(MBOX, entries[1].clone(), chunk).unwrap();
            assert_eq!(two.contents, b"Subject: two\nStatus: R\n\nbody\n");
            assert!(two.entry.flags.contains(&MboxFlag::Seen));
        }
    }

    #[test]
    fn trailing_blank_lines_are_content() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody\n\n\nFrom c@d Mon Jan  1 00:00:00 2024\n\n";
        let entries = entries(bytes);
        let one = run(bytes, entries[0].clone(), 4096).unwrap();
        assert_eq!(one.contents, b"Subject: x\n\nbody\n\n");
    }

    #[test]
    fn flag_changes_are_not_staleness() {
        let entries = entries(MBOX);
        let rewritten = String::from_utf8_lossy(MBOX).replace("Status: R\n", "Status: O\n");
        let two = run(rewritten.as_bytes(), entries[1].clone(), 4096).unwrap();
        assert!(two.entry.flags.contains(&MboxFlag::Old));
        assert!(!two.entry.flags.contains(&MboxFlag::Seen));
    }

    #[test]
    fn moved_messages_are_stale() {
        let entries = entries(MBOX);
        let err = run(&MBOX[1..], entries[0].clone(), 4096).unwrap_err();
        assert!(matches!(err, MboxEntryGetError::Stale(_)));
        let err = run(&MBOX[..40], entries[1].clone(), 4096).unwrap_err();
        assert!(matches!(err, MboxEntryGetError::Stale(_)));
    }

    #[test]
    fn empty_entries_and_bad_replies() {
        let path = MboxFsPath::new("x");
        let entry = MboxEntry::default();
        let opts = MboxEntryGetOptions::default();
        let get = mbox_entry_get(IO, &path, &entry, &opts);
        let result = host(get, |ask| panic!("unexpected {ask:?}"));
        assert!(matches!(result, Err(MboxEntryGetError::Stale(_))));

        let entry = entries(MBOX).remove(0);
        let get = mbox_entry_get(IO, &path, &entry, &opts);
        let result = host(get, |_| Reply::not_found());
        assert!(matches!(result, Err(MboxEntryGetError::Fs(err)) if err.path.as_str() == "x"));
    }
}
