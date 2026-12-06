//! I/O-free coroutine bringing an [`MboxIndex`] up to date with its file.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_mbox::{
//!     client::{IO, MboxClient, MboxClientStd},
//!     index::sync::*,
//! };
//!
//! let mut client = MboxClientStd::new("/path/to/mail");
//! let path = client.store.resolve(&"archive".into()).unwrap();
//! let opts = MboxIndexSyncOptions::default();
//! let output = client.run(mbox_index_sync(IO, &path, None, &opts)).unwrap();
//!
//! println!("{} messages", output.index.messages().count());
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

impl MboxIndexSyncError {
    /// The mbox this sync found changing on every pass of its scan, if any.
    pub fn mbox_changing(&self) -> Option<&MboxFsPath> {
        match self {
            Self::Changing(path) => Some(path),
            Self::NotFound(_) | Self::Fs(_) => None,
        }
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

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use crate::{
        coroutine::{
            MboxFileMeta,
            script::{Ask, IO, Reply, host},
        },
        entry::MboxEntry,
        index::{MboxIndex, sync::*, tail_hash},
        path::MboxFsPath,
    };

    const ONE: &[u8] = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: one\n\nbody\n\n";
    const TWO: &[u8] = b"From c@d Mon Jan  1 00:00:00 2024\nSubject: two\n\nbody\n\n";

    fn meta(size: usize, inode: u64) -> MboxFileMeta {
        MboxFileMeta {
            size: size as u64,
            inode,
            ..Default::default()
        }
    }

    fn reply(meta: MboxFileMeta) -> Reply {
        Reply::Meta(io_free::fs::FsMeta {
            kind: io_free::fs::FsKind::File,
            len: meta.size,
            modified: None,
            inode: meta.inode,
        })
    }

    /// Runs a sync against `file`, answering every read from it.
    fn run(
        file: &[u8],
        meta: Option<MboxFileMeta>,
        index: Option<MboxIndex>,
        chunk: usize,
    ) -> Result<MboxIndexSyncOutput, MboxIndexSyncError> {
        let opts = MboxIndexSyncOptions {
            chunk_size: Some(chunk),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        host(mbox_index_sync(IO, &path, index, &opts), |ask| match ask {
            Ask::Meta(_) => meta.map(reply).unwrap_or_else(Reply::not_found),
            Ask::ReadRange { offset, len, .. } => {
                let start = (offset as usize).min(file.len());
                let end = (start + len).min(file.len());
                Reply::Bytes(file[start..end].to_vec())
            }
            ask => panic!("unexpected {ask:?}"),
        })
    }

    #[test]
    fn scans_then_reuses() {
        let out = run(ONE, Some(meta(ONE.len(), 1)), None, 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
        assert_eq!(out.index.entries.len(), 1);

        let again = run(ONE, Some(meta(ONE.len(), 1)), Some(out.index.clone()), 7).unwrap();
        assert_eq!(again.outcome, MboxIndexSyncOutcome::Reused);
        assert_eq!(again.index, out.index);
    }

    #[test]
    fn appended_file_resumes() {
        let first = run(ONE, Some(meta(ONE.len(), 1)), None, 7).unwrap().index;
        let mut grown: Vec<u8> = ONE.to_vec();
        grown.extend_from_slice(TWO);
        grown.extend_from_slice(ONE);

        let out = run(&grown, Some(meta(grown.len(), 1)), Some(first), 5).unwrap();
        let full = run(&grown, Some(meta(grown.len(), 1)), None, 5).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Resumed);
        assert_eq!(out.index, full.index);
        assert!(out.index.entries[2].id.ends_with("-2"));
    }

    #[test]
    fn rewritten_file_rebuilds() {
        let first = run(ONE, Some(meta(ONE.len(), 1)), None, 7).unwrap().index;

        let mut other: Vec<u8> = TWO.to_vec();
        other.extend_from_slice(TWO);
        let out = run(&other, Some(meta(other.len(), 1)), Some(first.clone()), 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);

        let out = run(&other, Some(meta(other.len(), 2)), Some(first.clone()), 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);

        let out = run(b"", Some(meta(0, 1)), Some(first.clone()), 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
        assert!(out.index.entries.is_empty());

        let mut first = first;
        first.opts.header = true;
        let out = run(ONE, Some(meta(ONE.len(), 1)), Some(first), 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
    }

    #[test]
    fn shrinking_reads_stop_at_eof() {
        let out = run(&ONE[..10], Some(meta(ONE.len(), 1)), None, 4).unwrap();
        assert!(out.index.entries.is_empty());
    }

    #[test]
    fn a_read_4_gib_before_the_end_is_a_whole_chunk() {
        const GIB: u64 = 1 << 30;

        let last = MboxEntry {
            offset: 2 * GIB,
            ..Default::default()
        };
        let index = MboxIndex {
            meta: MboxFileMeta {
                size: 3 * GIB,
                inode: 1,
                ..Default::default()
            },
            tail: tail_hash(b"tail"),
            entries: vec![last],
            ..Default::default()
        };
        let grown = MboxFileMeta {
            size: 6 * GIB,
            inode: 1,
            ..Default::default()
        };

        let path = MboxFsPath::new("mbox");
        let opts = MboxIndexSyncOptions::default();
        let mut reads = Vec::new();
        let result = host(
            mbox_index_sync(IO, &path, Some(index), &opts),
            |ask| match ask {
                Ask::Meta(_) => reply(grown),
                Ask::ReadRange { offset, len, .. } => {
                    reads.push((offset, len));
                    match reads.len() {
                        1 => Reply::Bytes(b"tail".to_vec()),
                        _ => Reply::Fail(io_free::fs::FsError::Interrupted),
                    }
                }
                ask => panic!("unexpected {ask:?}"),
            },
        );
        assert!(result.is_err());
        assert_eq!(reads[1], (2 * GIB, CHUNK_SIZE));
    }

    #[test]
    fn missing_file_and_bad_reply() {
        let err = run(ONE, None, None, 7).unwrap_err();
        assert!(matches!(err, MboxIndexSyncError::NotFound(_)));

        let path = MboxFsPath::new("x");
        let opts = MboxIndexSyncOptions::default();
        let sync = mbox_index_sync(IO, &path, None, &opts);
        let err = host(sync, |_| {
            Reply::Fail(io_free::fs::FsError::PermissionDenied)
        });
        assert!(matches!(err, Err(MboxIndexSyncError::Fs(err)) if err.path.as_str() == "x"));
    }

    /// A file replaced by another program during the scan, on a platform
    /// without inodes: the scan read the old file, then the new one, so the
    /// sync scans the new one again whole instead of keeping a mixed index.
    #[test]
    fn a_file_changed_during_the_scan_rebuilds() {
        let new: Vec<u8> = [TWO, ONE, TWO].concat();
        let mut file: Vec<u8> = [ONE, TWO].concat();
        let mut version = 1;
        let mut reads = 0;

        let path = MboxFsPath::new("mbox");
        let opts = MboxIndexSyncOptions {
            chunk_size: Some(16),
            ..Default::default()
        };
        let sync = mbox_index_sync(IO, &path, None, &opts);
        let out = host(sync, |ask| match ask {
            Ask::Meta(_) => Reply::Meta(io_free::fs::FsMeta {
                kind: io_free::fs::FsKind::File,
                len: file.len() as u64,
                modified: Some(core::time::Duration::from_secs(version)),
                inode: 0,
            }),
            Ask::ReadRange { offset, len, .. } => {
                let start = (offset as usize).min(file.len());
                let end = (start + len).min(file.len());
                let bytes = file[start..end].to_vec();
                reads += 1;

                if reads == 3 {
                    file = new.clone();
                    version = 2;
                }

                Reply::Bytes(bytes)
            }
            ask => panic!("unexpected {ask:?}"),
        })
        .unwrap();

        let fresh = run(&new, Some(meta(new.len(), 0)), None, 16).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
        assert_eq!(out.index.entries, fresh.index.entries);
        assert_eq!(out.index.tail, fresh.index.tail);
        assert_eq!(out.index.meta.size, new.len() as u64);
    }

    /// Runs a sync of `file`, stated with `inode`, reading 16 bytes at a
    /// time, `change` called after each read with the read count of the
    /// pass, the file and its inode; gives the result and the stats made.
    fn run_changing(
        mut file: Vec<u8>,
        mut inode: u64,
        index: Option<MboxIndex>,
        mut change: impl FnMut(usize, &mut Vec<u8>, &mut u64),
    ) -> (Result<MboxIndexSyncOutput, MboxIndexSyncError>, usize) {
        let mut stats = 0;
        let mut reads = 0;

        let path = MboxFsPath::new("mbox");
        let opts = MboxIndexSyncOptions {
            chunk_size: Some(16),
            ..Default::default()
        };
        let sync = mbox_index_sync(IO, &path, index, &opts);
        let result = host(sync, |ask| match ask {
            Ask::Meta(_) => {
                stats += 1;
                assert!(stats <= 20, "the sync never stopped scanning");
                reads = 0;
                reply(meta(file.len(), inode))
            }
            Ask::ReadRange { offset, len, .. } => {
                let start = (offset as usize).min(file.len());
                let end = (start + len).min(file.len());
                let bytes = file[start..end].to_vec();
                reads += 1;
                change(reads, &mut file, &mut inode);
                Reply::Bytes(bytes)
            }
            ask => panic!("unexpected {ask:?}"),
        });

        (result, stats)
    }

    /// A file an MTA appends to during the scan: every offset scanned
    /// stays valid, so the sync keeps its index after one pass, and the
    /// next sync resumes from its tail.
    #[test]
    fn growth_during_the_scan_keeps_the_index() {
        let file: Vec<u8> = [ONE, TWO].concat();
        let grown: Vec<u8> = [ONE, TWO, ONE].concat();

        for inode in [0, 1] {
            let (out, stats) = run_changing(file.clone(), inode, None, |reads, file, _| {
                if reads == 2 {
                    file.extend_from_slice(ONE);
                }
            });
            let out = out.unwrap();
            let fresh = run(&file, Some(meta(file.len(), inode)), None, 16).unwrap();
            assert_eq!(stats, 2, "one pass, inode {inode}");
            assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
            assert_eq!(out.index, fresh.index);

            let (next, _) = run_changing(grown.clone(), inode, Some(out.index), |_, _, _| {});
            let next = next.unwrap();
            let full = run(&grown, Some(meta(grown.len(), inode)), None, 16).unwrap();
            assert_eq!(next.outcome, MboxIndexSyncOutcome::Resumed);
            assert_eq!(next.index.entries, full.index.entries);
        }
    }

    /// A file replaced during the scan by one holding the same bytes and
    /// more, on another inode: the scan is done again whole.
    #[test]
    fn a_file_replaced_on_another_inode_during_the_scan_rebuilds() {
        let file: Vec<u8> = [ONE, TWO].concat();
        let new: Vec<u8> = [ONE, TWO, TWO].concat();
        let (out, stats) = run_changing(file, 1, None, |reads, file, inode| {
            if reads == 2 && *inode == 1 {
                *file = new.clone();
                *inode = 2;
            }
        });

        let out = out.unwrap();
        let fresh = run(&new, Some(meta(new.len(), 2)), None, 16).unwrap();
        assert_eq!(stats, 3, "two passes");
        assert_eq!(out.index, fresh.index);
    }

    /// A file rewritten in place on every pass of the scan (its stat the
    /// same, its bytes not): the sync gives up after its last pass and
    /// fails, asking for a retry, rather than scan for ever or keep a
    /// mixed index.
    #[test]
    fn a_file_changing_on_every_pass_fails_after_the_last() {
        let (result, stats) = run_changing([ONE, TWO].concat(), 0, None, |reads, file, _| {
            if reads == 1 {
                file.rotate_left(ONE.len());
            }
        });

        assert!(
            matches!(&result, Err(MboxIndexSyncError::Changing(path)) if path.as_str() == "mbox"),
            "{result:?}"
        );
        assert_eq!(stats as u32, 1 + SCAN_PASSES);
    }
}
