//! I/O-free coroutine rewriting the flags of messages and removing
//! messages from an mbox.
//!
//! mbox has no room for in-place edits: a longer `Status` field shifts
//! every byte after it. The rewrite follows mutt. Under lock, the index
//! is synced and the new layout of the file from the first edited
//! message onwards is written to a temporary file: unchanged ranges
//! copied, flag fields swapped, removed messages skipped. That tail is
//! then copied back over the original at the same offset, and the file
//! truncated and synced. The mbox keeps its inode, owner and mode, and
//! the directory holding it needs no write access (a spool usually
//! grants none).
//!
//! The temporary file is created beside the mbox, hidden and readable by
//! its owner alone, so it shares its filesystem and outlives a reboot, or
//! in the directory the options name. It is removed once copied back, and
//! when the rewrite fails before the copy back wrote to the mbox. Once
//! that copy wrote, the file holds the only intact copy of the tail: a
//! failure keeps it and names it in the error
//! ([`MboxEntryUpdateError::Interrupted`]). A rewrite the host interrupts
//! asks nothing more, not even the removal of its temporary file: the
//! error names it ([`MboxEntryUpdateError::TempLeft`] before the copy back
//! wrote), and the host removes it, which the lock host's abort does not.
//!
//! A host refusing a request because another program replaced the mbox
//! behind the locks (pimalaya-stream's `FsHost` does) stops the rewrite:
//! nothing more is written, the locks are released, and the rewrite fails
//! as [`MboxEntryUpdateError::Replaced`], the temporary file kept exactly
//! when the copy back wrote.
//!
//! A sync that resumes or reuses the index does not see a rewrite in
//! place. So unless the sync scanned the whole file, every message to
//! edit is scanned again, as a read does: its flags and the place of its
//! flag fields ([`crate::entry::MboxEntry::flag_spans`]) come from that
//! scan, and a message the file no longer holds there fails the update as
//! stale before anything is written. Content ids do not change.
//!
//! # Example
//!
//! ```rust,no_run
//! use std::collections::BTreeMap;
//!
//! use io_mbox::{client::MboxClientStd, entry::update::MboxEntryUpdateEdit};
//!
//! let client = MboxClientStd::new("/path/to/mail");
//! let index = client.index_sync_by_name("archive", None).unwrap().index;
//! let id = index.messages().next().unwrap().id.clone();
//! let edits = BTreeMap::from([(id, MboxEntryUpdateEdit::Remove)]);
//! let output = client.entry_update_by_name("archive", edits, Some(index)).unwrap();
//!
//! println!("{} removed", output.removed);
//! ```

use core::{error::Error, fmt, mem, time::Duration};

use alloc::{
    boxed::Box,
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec::Vec,
};

use io_free::{
    fs::{FsError, FsFileWriteMode, FsFileWriteParams, FsIo},
    io::Io,
};
use log::{debug, trace};

use crate::{
    coroutine::{
        MboxFsError, MboxReadTick, MboxWallClock, MboxWriteIo, file_meta, file_read_tick,
        file_remove, file_sync, file_truncate, file_write, interrupted, mbox_replaced,
    },
    entry::{MboxEntry, MboxMozillaStatus, MboxSpan},
    flag::MboxFlags,
    index::{
        MboxIndex,
        sync::{
            CHUNK_SIZE, MboxIndexSyncError, MboxIndexSyncOptions, MboxIndexSyncOutcome, index_sync,
        },
        tail_hash, tail_range,
    },
    lock::{
        MboxDotlockTick, MboxLockOptions,
        acquire::{MboxLockAcquireError, lock_acquire},
        mbox_lock_release_after,
        release::MboxLockReleaseError,
    },
    path::MboxFsPath,
    range::{MboxRange, MboxRangeCopyError, range_copy},
    scan::{MboxScanner, MboxScannerOptions},
};

/// Prefix of the name of a temporary file.
const TEMP_PREFIX: &str = ".io-mbox-";

/// Names a temporary file may take before its creation gives up, every
/// other one being taken.
const TEMP_ATTEMPTS: u32 = 64;

/// Failure causes of [`mbox_entry_update`].
#[derive(Clone, Debug)]
pub enum MboxEntryUpdateError {
    /// The mbox does not exist.
    NotFound(MboxFsPath),
    /// No message has this id.
    MessageNotFound(String),
    /// The file no longer holds the message where the index says.
    Stale(String),
    /// Another program renamed, removed or replaced the mbox while it was
    /// locked: the request that found it out wrote nothing, and the rewrite
    /// stopped there.
    Replaced(MboxFsPath),
    /// The locks could not be taken.
    Lock(MboxLockAcquireError),
    /// The locks could not be released.
    Unlock(MboxLockReleaseError),
    /// The index could not be synced.
    Sync(MboxIndexSyncError),
    /// A range could not be copied.
    Copy(MboxRangeCopyError),
    /// A filesystem request failed.
    Fs(MboxFsError),
    /// The rewrite failed while its temporary file was being copied back
    /// over the mbox: the file holds the only intact copy of the mbox from
    /// `offset` on, and is kept.
    Interrupted {
        /// Why the rewrite failed.
        source: Box<MboxEntryUpdateError>,
        /// The temporary file to recover from.
        temp: MboxFsPath,
        /// The mbox it was being copied back over.
        path: MboxFsPath,
        /// Where in the mbox its first byte belongs.
        offset: u64,
    },
    /// The host interrupted the rewrite before its copy back wrote to the
    /// mbox, which is intact: the rewrite asked nothing more, so its
    /// temporary file, a private copy of mail, is left for the host to
    /// remove.
    TempLeft {
        /// Why the rewrite stopped.
        source: Box<MboxEntryUpdateError>,
        /// The temporary file left behind.
        temp: MboxFsPath,
    },
}

impl fmt::Display for MboxEntryUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "Mbox message update failed: {path} not found"),
            Self::MessageNotFound(id) => {
                write!(f, "Mbox message update failed: message {id} not found")
            }
            Self::Stale(id) => write!(
                f,
                "Mbox message update failed: message {id} moved, rebuild the index and retry"
            ),
            Self::Replaced(path) => write!(
                f,
                "Mbox message update failed: {path} was replaced by another program while locked"
            ),
            Self::Lock(err) => fmt::Display::fmt(err, f),
            Self::Unlock(err) => fmt::Display::fmt(err, f),
            Self::Sync(err) => fmt::Display::fmt(err, f),
            Self::Copy(err) => fmt::Display::fmt(err, f),
            Self::Fs(err) => fmt::Display::fmt(err, f),
            Self::Interrupted {
                temp, path, offset, ..
            } => write!(
                f,
                "Mbox message update failed during its copy back, temporary file kept at {temp}: it holds {path} from offset {offset} on"
            ),
            Self::TempLeft { temp, .. } => write!(
                f,
                "Mbox message update stopped, temporary file {temp} left behind for the host to remove"
            ),
        }
    }
}

impl Error for MboxEntryUpdateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotFound(_) | Self::MessageNotFound(_) | Self::Stale(_) | Self::Replaced(_) => {
                None
            }
            Self::Lock(err) => err.source(),
            Self::Unlock(err) => err.source(),
            Self::Sync(err) => err.source(),
            Self::Copy(err) => err.source(),
            Self::Fs(err) => err.source(),
            Self::Interrupted { source, .. } | Self::TempLeft { source, .. } => Some(&**source),
        }
    }
}

impl From<MboxLockAcquireError> for MboxEntryUpdateError {
    fn from(err: MboxLockAcquireError) -> Self {
        Self::Lock(err)
    }
}

impl From<MboxLockReleaseError> for MboxEntryUpdateError {
    fn from(err: MboxLockReleaseError) -> Self {
        Self::Unlock(err)
    }
}

impl From<MboxIndexSyncError> for MboxEntryUpdateError {
    fn from(err: MboxIndexSyncError) -> Self {
        Self::Sync(err)
    }
}

impl From<MboxRangeCopyError> for MboxEntryUpdateError {
    fn from(err: MboxRangeCopyError) -> Self {
        Self::Copy(err)
    }
}

impl From<MboxFsError> for MboxEntryUpdateError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

impl MboxEntryUpdateError {
    /// The lock error this update failed with, if any.
    pub fn lock(&self) -> Option<&MboxLockAcquireError> {
        match self {
            Self::Lock(err) => Some(err),
            Self::Interrupted { source, .. } | Self::TempLeft { source, .. } => source.lock(),
            _ => None,
        }
    }

    /// The mbox this update found replaced behind its locks, if any.
    ///
    /// None once the rewrite kept or left its temporary file, whatever
    /// stopped it: that file is dealt with first, a retry is not enough.
    pub fn mbox_replaced(&self) -> Option<&MboxFsPath> {
        match self {
            Self::Replaced(path) => Some(path),
            Self::NotFound(_)
            | Self::MessageNotFound(_)
            | Self::Stale(_)
            | Self::Lock(_)
            | Self::Unlock(_)
            | Self::Sync(_)
            | Self::Copy(_)
            | Self::Fs(_)
            | Self::Interrupted { .. }
            | Self::TempLeft { .. } => None,
        }
    }

    /// The mbox this update found changing on every pass of its sync, if
    /// any.
    pub fn mbox_changing(&self) -> Option<&MboxFsPath> {
        match self {
            Self::Sync(err) => err.mbox_changing(),
            Self::NotFound(_)
            | Self::MessageNotFound(_)
            | Self::Stale(_)
            | Self::Replaced(_)
            | Self::Lock(_)
            | Self::Unlock(_)
            | Self::Copy(_)
            | Self::Fs(_)
            | Self::Interrupted { .. }
            | Self::TempLeft { .. } => None,
        }
    }
}

/// What to do to one message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MboxEntryUpdateEdit {
    /// Replace its flags.
    Flags(MboxFlags),
    /// Remove it from the file.
    Remove,
}

/// Options of [`mbox_entry_update`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxEntryUpdateOptions {
    /// Locks to take.
    pub lock: MboxLockOptions,
    /// Scanner options the index is produced with.
    pub scanner: MboxScannerOptions,
    /// Size of a read, 64 KiB when unset.
    pub chunk_size: Option<usize>,
    /// Directory holding the temporary file of the rewrite. Unset, the one
    /// of the mbox. A rewrite of a large mbox needs as much free room
    /// there as the rewritten tail.
    pub temp_dir: Option<MboxFsPath>,
    /// Directory holding the temporary file when [`Self::temp_dir`] is
    /// unset and the directory of the mbox refuses it (a spool directory
    /// the user cannot write to), such as the system's temporary
    /// directory.
    pub temp_fallback_dir: Option<MboxFsPath>,
}

/// Result of [`mbox_entry_update`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxEntryUpdateOutput {
    /// Index of the rewritten file.
    pub index: MboxIndex,
    /// How many messages got new flags.
    pub updated: usize,
    /// How many messages were removed.
    pub removed: usize,
}

/// The temporary file of a rewrite.
#[derive(Default)]
struct MboxTemp {
    /// Its path, once created.
    path: Option<MboxFsPath>,
    /// Where in the mbox its first byte belongs.
    offset: u64,
    /// Whether the copy back wrote to the mbox: the file is from then on
    /// the only intact copy of the tail.
    written: bool,
}

/// Applies `edits`, keyed by message id, to the mbox at `path`, under
/// lock.
///
/// `index` is synced under lock before use; unset, the whole file is
/// scanned. `now` is the wall clock, the time since the Unix epoch, which
/// a busy dotlock's age is judged against and the temporary file is named
/// after.
pub async fn mbox_entry_update<V: MboxWriteIo>(
    io: Io<V>,
    path: &MboxFsPath,
    edits: &BTreeMap<String, MboxEntryUpdateEdit>,
    index: Option<MboxIndex>,
    opts: &MboxEntryUpdateOptions,
    now: Duration,
) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
    let mut clock = MboxWallClock::start(io, now, &opts.lock).await;
    entry_update(io, path, edits, index, opts, &mut clock).await
}

/// Applies `edits` as [`mbox_entry_update`] does, the wall clock read from
/// `clock`, which the coroutine given it started.
pub(crate) async fn entry_update<V: MboxWriteIo>(
    io: Io<V>,
    path: &MboxFsPath,
    edits: &BTreeMap<String, MboxEntryUpdateEdit>,
    index: Option<MboxIndex>,
    opts: &MboxEntryUpdateOptions,
    clock: &mut MboxWallClock,
) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
    if file_meta(io, path).await?.is_none() {
        return Err(MboxEntryUpdateError::NotFound(path.clone()));
    }

    let lock = lock_acquire(io, path, &opts.lock, clock).await?;
    let mut tick = MboxDotlockTick::new(&lock);
    let mut temp = MboxTemp::default();
    let edits = edits.clone();
    let now = clock.given();
    let result = update(io, &mut tick, &mut temp, path, edits, index, opts, now).await;

    let result = match result {
        Ok(output) => Ok(output),
        Err(err) => {
            let err = replaced(err, path);
            Err(temp_cleanup(io, temp, path, err).await)
        }
    };

    mbox_lock_release_after(io, &lock, result).await
}

/// `err`, or [`MboxEntryUpdateError::Replaced`] when it is a request on
/// the mbox at `path` that found it replaced behind the locks.
fn replaced(err: MboxEntryUpdateError, path: &MboxFsPath) -> MboxEntryUpdateError {
    let fs = match &err {
        MboxEntryUpdateError::Fs(err)
        | MboxEntryUpdateError::Sync(MboxIndexSyncError::Fs(err))
        | MboxEntryUpdateError::Copy(MboxRangeCopyError::Fs(err)) => Some(err),
        _ => None,
    };

    match fs {
        Some(fs) if mbox_replaced(fs, path) => MboxEntryUpdateError::Replaced(path.clone()),
        _ => err,
    }
}

/// Removes the temporary file of a failed rewrite, unless the copy back
/// wrote to the mbox: the error then names it, as it does when the host
/// interrupted the rewrite, which asks nothing more.
async fn temp_cleanup<V: FsIo>(
    io: Io<V>,
    temp: MboxTemp,
    path: &MboxFsPath,
    err: MboxEntryUpdateError,
) -> MboxEntryUpdateError {
    let Some(temp_path) = temp.path else {
        return err;
    };

    if temp.written {
        return MboxEntryUpdateError::Interrupted {
            source: Box::new(err),
            temp: temp_path,
            path: path.clone(),
            offset: temp.offset,
        };
    }

    if interrupted(&err) {
        return MboxEntryUpdateError::TempLeft {
            source: Box::new(err),
            temp: temp_path,
        };
    }

    let _ = file_remove(io, &temp_path).await;
    err
}

/// Rewrites under lock.
#[allow(clippy::too_many_arguments)]
async fn update<V, T>(
    io: Io<V>,
    tick: &mut T,
    temp: &mut MboxTemp,
    path: &MboxFsPath,
    mut edits: BTreeMap<String, MboxEntryUpdateEdit>,
    index: Option<MboxIndex>,
    opts: &MboxEntryUpdateOptions,
    now: Duration,
) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError>
where
    V: MboxWriteIo,
    T: MboxReadTick<V>,
{
    let chunk_size = opts.chunk_size.unwrap_or(CHUNK_SIZE).max(1);
    let sync_opts = MboxIndexSyncOptions {
        scanner: opts.scanner.clone(),
        chunk_size: opts.chunk_size,
    };

    let output = index_sync(io, tick, path, index, &sync_opts).await?;
    let mut index = output.index;

    let ids = index.entries.iter().map(|entry| entry.id.as_str());
    let mut located = locate(ids, &mut edits);

    if let Some(id) = edits.into_keys().next() {
        return Err(MboxEntryUpdateError::MessageNotFound(id));
    }

    if output.outcome != MboxIndexSyncOutcome::Rebuilt {
        for &pos in located.keys() {
            rescan(io, tick, path, &mut index, pos, opts).await?;
        }
    }

    let size = index.meta.size;
    let ends_with_newline = match size {
        0 => true,
        _ => {
            let last = file_read_tick(io, tick, path, size - 1, 1).await?;
            last.last() == Some(&b'\n')
        }
    };

    located.retain(|pos, edit| match edit {
        MboxEntryUpdateEdit::Flags(flags) => *flags != index.entries[*pos].flags,
        MboxEntryUpdateEdit::Remove => true,
    });

    let Some(first) = located.keys().next().copied() else {
        debug!("mbox already up to date");
        let output = MboxEntryUpdateOutput {
            index,
            ..Default::default()
        };
        return Ok(output);
    };

    let mut plan = Plan::new(&index, first, &located, ends_with_newline);
    trace!("rewrite from: {}", plan.start);
    trace!("rewrite len: {}", plan.len);

    let temp_path = temp_create(io, path, opts, now).await?;
    trace!("temp: {temp_path}");
    temp.path = Some(temp_path.clone());
    temp.offset = plan.start;

    let mut written = 0;

    while let Some(piece) = plan.pieces.pop() {
        match piece {
            Piece::Bytes(bytes) => {
                let len = bytes.len() as u64;
                file_write(io, &temp_path, written, bytes).await?;
                written += len;
            }
            Piece::Copy { offset, len } => {
                let src = MboxRange {
                    path: path.clone(),
                    offset,
                };
                let dst = MboxRange {
                    path: temp_path.clone(),
                    offset: written,
                };
                let mut wrote = false;
                range_copy(io, tick, &src, &dst, len, chunk_size, &mut wrote).await?;
                written += len;
            }
        }
    }

    file_sync(io, &temp_path).await?;

    let src = MboxRange {
        path: temp_path.clone(),
        offset: 0,
    };
    let dst = MboxRange {
        path: path.clone(),
        offset: plan.start,
    };
    let copy = range_copy(
        io,
        tick,
        &src,
        &dst,
        plan.len,
        chunk_size,
        &mut temp.written,
    );
    copy.await?;

    file_truncate(io, path, plan.start + plan.len).await?;
    file_sync(io, path).await?;
    temp.written = false;

    file_remove(io, &temp_path).await?;
    temp.path = None;

    let Some(meta) = file_meta(io, path).await? else {
        return Err(MboxEntryUpdateError::NotFound(path.clone()));
    };

    index.meta = meta;
    let (offset, len) = tail_range(meta.size);
    let tail = file_read_tick(io, tick, path, offset, len).await?;
    index.tail = tail_hash(&tail);
    index.entries = mem::take(&mut plan.entries);

    debug!("mbox rewritten");
    trace!("updated: {}", plan.updated);
    trace!("removed: {}", plan.removed);

    Ok(MboxEntryUpdateOutput {
        index,
        updated: plan.updated,
        removed: plan.removed,
    })
}

/// Scans the entry at `pos` again, separator included, and swaps it for
/// what the file holds when it still is the same message.
async fn rescan<V, T>(
    io: Io<V>,
    tick: &mut T,
    path: &MboxFsPath,
    index: &mut MboxIndex,
    pos: usize,
    opts: &MboxEntryUpdateOptions,
) -> Result<(), MboxEntryUpdateError>
where
    V: FsIo,
    T: MboxReadTick<V>,
{
    let chunk_size = opts.chunk_size.unwrap_or(CHUNK_SIZE).max(1) as u64;
    let end = index.next_offset(pos);
    let mut scanner = MboxScanner::new(index.entries[pos].offset, opts.scanner.clone());
    let mut entries = Vec::new();

    loop {
        let offset = scanner.offset();

        if offset >= end {
            break;
        }

        let len = (end - offset).min(chunk_size) as usize;
        let mut bytes = file_read_tick(io, tick, path, offset, len).await?;

        if bytes.is_empty() {
            break;
        }

        let left = end.saturating_sub(scanner.offset());
        bytes.truncate(left.min(bytes.len() as u64) as usize);
        entries.extend(scanner.feed(&bytes));
    }

    let offset = scanner.offset();
    entries.extend(scanner.finish());

    let entry = &mut index.entries[pos];
    let hash = entry.id.split('-').next().unwrap_or_default();

    let fresh = match <[MboxEntry; 1]>::try_from(entries) {
        Ok([fresh])
            if offset == end
                && fresh.offset == entry.offset
                && fresh.id == hash
                && fresh.len == entry.len =>
        {
            fresh
        }
        _ => return Err(MboxEntryUpdateError::Stale(entry.id.clone())),
    };

    let id = mem::take(&mut entry.id);
    *entry = MboxEntry { id, ..fresh };
    Ok(())
}

/// Creates the private, empty temporary file of a rewrite of the mbox at
/// `path`: in the directory the options name, else beside the mbox, else
/// in the fallback directory when the one of the mbox refuses it.
///
/// The file is named after `now`, a counter telling apart two rewrites
/// starting at the same instant: the creation fails when the name is
/// taken, and the next name is tried.
async fn temp_create<V: FsIo>(
    io: Io<V>,
    path: &MboxFsPath,
    opts: &MboxEntryUpdateOptions,
    now: Duration,
) -> Result<MboxFsPath, MboxFsError> {
    let mut dir = opts.temp_dir.clone().or_else(|| path.parent());
    let mut fallback = match opts.temp_dir {
        Some(_) => None,
        None => opts.temp_fallback_dir.clone(),
    };
    let mut attempt = 0;

    loop {
        let name = format!("{TEMP_PREFIX}{}-{attempt}", now.as_nanos());
        let temp = match &dir {
            Some(dir) => dir.join(&name),
            None => MboxFsPath::new(name),
        };

        let params = FsFileWriteParams {
            path: temp.as_str().to_string(),
            bytes: Vec::new(),
            mode: FsFileWriteMode::CreateNew,
            private: true,
        };

        match io.file_write(params).await {
            Ok(()) => return Ok(temp),
            Err(FsError::AlreadyExists) if attempt + 1 < TEMP_ATTEMPTS => attempt += 1,
            Err(FsError::PermissionDenied) if fallback.is_some() => {
                dir = fallback.take();
                attempt = 0;
            }
            Err(err) => return Err(MboxFsError::new(&temp, err)),
        }
    }
}

/// The rewritten tail of the file.
#[derive(Debug, Default)]
struct Plan {
    /// Where the tail starts, the offset of the first edited message.
    start: u64,
    /// Length of the new tail.
    len: u64,
    /// What to write, in reverse order so the next one pops.
    pieces: Vec<Piece>,
    /// The entries of the file once rewritten.
    entries: Vec<MboxEntry>,
    updated: usize,
    removed: usize,
}

impl Plan {
    /// Plans the rewrite of `index` from the entry at `first`, applying
    /// `edits`.
    ///
    /// The digits of an `X-Mozilla-Status` field are swapped in place, same
    /// length, between the flag fields dropped.
    fn new(
        index: &MboxIndex,
        first: usize,
        edits: &BTreeMap<usize, MboxEntryUpdateEdit>,
        ends_with_newline: bool,
    ) -> Self {
        let start = index.entries[first].offset;
        let mut plan = Plan {
            start,
            entries: index.entries[..first].to_vec(),
            ..Default::default()
        };
        let mut pieces = Vec::new();
        let last = index.entries.len() - 1;

        for (i, entry) in index.entries.iter().enumerate().skip(first) {
            let next = index.next_offset(i);
            let offset = start + plan.len;

            match edits.get(&i) {
                Some(MboxEntryUpdateEdit::Remove) => {
                    plan.removed += 1;
                }
                Some(MboxEntryUpdateEdit::Flags(flags)) => {
                    plan.updated += 1;
                    let header_end = entry.message_offset + entry.header_len;

                    let mozilla = entry
                        .mozilla_status
                        .filter(|status| status.offset + 4 <= entry.header_len)
                        .map(|status| MboxMozillaStatus {
                            bits: flags.to_mozilla(status.bits),
                            ..status
                        });
                    let digits = mozilla.map(|status| format!("{:04x}", status.bits));
                    let mut cuts: Vec<(u64, u64, &[u8])> = entry
                        .flag_spans
                        .iter()
                        .map(|span| (span.offset, span.len, [].as_slice()))
                        .collect();
                    if let (Some(status), Some(digits)) = (&mozilla, &digits) {
                        cuts.push((status.offset, 4, digits.as_bytes()));
                        cuts.sort_by_key(|(offset, ..)| *offset);
                    }

                    let mut cursor = entry.offset;
                    let mut removed = 0;
                    for (offset, len, bytes) in &cuts {
                        let cut_start = entry.message_offset + offset;
                        push_copy(&mut pieces, cursor, cut_start - cursor);
                        if !bytes.is_empty() {
                            pieces.push(Piece::Bytes(bytes.to_vec()));
                        }
                        cursor = cut_start + len;
                        removed += len - bytes.len() as u64;
                    }
                    push_copy(&mut pieces, cursor, header_end - cursor);

                    let last_line_kept = entry
                        .flag_spans
                        .last()
                        .is_none_or(|span| span.offset + span.len < entry.header_len);
                    let unterminated = i == last
                        && entry.header_len == entry.len
                        && entry.header_len > 0
                        && !ends_with_newline
                        && last_line_kept;
                    let eol: &[u8] = if entry.crlf { b"\r\n" } else { b"\n" };

                    let mut lines = Vec::new();
                    if unterminated {
                        lines.extend_from_slice(eol);
                    }
                    let prefix = lines.len() as u64;
                    lines.extend(flags.to_header(entry.crlf));
                    if entry.mozilla_keys {
                        lines.extend(flags.to_mozilla_keys(entry.crlf));
                    }
                    let added = lines.len() as u64;
                    let flag_len = added - prefix;
                    if added > 0 {
                        pieces.push(Piece::Bytes(lines.clone()));
                    }
                    push_copy(&mut pieces, header_end, next - header_end);

                    let header_len = entry.header_len - removed + added;
                    let mut captured = entry.header.clone();
                    if let (Some(status), Some(digits)) = (&mozilla, &digits) {
                        let start = status.offset as usize;
                        if let Some(old) = captured.get_mut(start..start + 4) {
                            old.copy_from_slice(digits.as_bytes());
                        }
                    }
                    let mut header = strip_spans(&captured, &entry.flag_spans);
                    let mozilla_status = mozilla.map(|status| {
                        let before: u64 = entry
                            .flag_spans
                            .iter()
                            .filter(|span| span.offset < status.offset)
                            .map(|span| span.len)
                            .sum();
                        MboxMozillaStatus {
                            offset: status.offset - before,
                            ..status
                        }
                    });
                    if entry.header.len() as u64 == entry.header_len {
                        header.extend_from_slice(&lines);
                    }

                    plan.entries.push(MboxEntry {
                        offset,
                        message_offset: offset + (entry.message_offset - entry.offset),
                        len: entry.len - removed + added,
                        header_len,
                        flags: flags.clone(),
                        flag_spans: match flag_len {
                            0 => Vec::new(),
                            len => vec![MboxSpan {
                                offset: entry.header_len - removed + prefix,
                                len,
                            }],
                        },
                        header,
                        mozilla_status,
                        ..entry.clone()
                    });
                    plan.len += next - entry.offset - removed + added;
                }
                None => {
                    push_copy(&mut pieces, entry.offset, next - entry.offset);
                    plan.entries.push(MboxEntry {
                        offset,
                        message_offset: offset + (entry.message_offset - entry.offset),
                        ..entry.clone()
                    });
                    plan.len += next - entry.offset;
                }
            }
        }

        renumber(&mut plan.entries);
        pieces.reverse();
        plan.pieces = pieces;
        plan
    }
}

/// Moves out of `edits`, keyed by position, the ones whose id `ids` holds,
/// in one pass over `ids`. The edits left name no message.
fn locate<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    edits: &mut BTreeMap<String, MboxEntryUpdateEdit>,
) -> BTreeMap<usize, MboxEntryUpdateEdit> {
    let mut located = BTreeMap::new();
    let mut ids = ids.into_iter().enumerate();

    while !edits.is_empty()
        && let Some((pos, id)) = ids.next()
    {
        if let Some(edit) = edits.remove(id) {
            located.insert(pos, edit);
        }
    }

    located
}

/// A piece of the rewritten tail.
#[derive(Debug)]
enum Piece {
    /// Bytes copied from the original file.
    Copy { offset: u64, len: u64 },
    /// New bytes.
    Bytes(Vec<u8>),
}

/// Appends a copy piece, merged into the previous one when contiguous.
fn push_copy(pieces: &mut Vec<Piece>, offset: u64, len: u64) {
    if len == 0 {
        return;
    }
    if let Some(Piece::Copy {
        offset: prev,
        len: prev_len,
    }) = pieces.last_mut()
        && *prev + *prev_len == offset
    {
        *prev_len += len;
        return;
    }
    pieces.push(Piece::Copy { offset, len });
}

/// Removes the flag spans from a captured header.
fn strip_spans(header: &[u8], spans: &[MboxSpan]) -> Vec<u8> {
    let mut out = Vec::with_capacity(header.len());
    let mut cursor = 0;
    for span in spans {
        let start = (span.offset as usize).min(header.len());
        out.extend_from_slice(&header[cursor.min(start)..start]);
        cursor = ((span.offset + span.len) as usize).min(header.len());
    }
    out.extend_from_slice(&header[cursor.min(header.len())..]);
    out
}

/// Numbers duplicate ids again after a removal, as a fresh scan would.
fn renumber(entries: &mut [MboxEntry]) {
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    for entry in entries {
        let hash = entry.id.split('-').next().unwrap_or_default().to_string();
        let count = seen.entry(hash.clone()).or_default();
        *count += 1;
        entry.id = match *count {
            1 => hash,
            n => format!("{hash}-{n}"),
        };
    }
}

#[cfg(test)]
mod tests {
    use core::time::Duration;

    use alloc::{collections::BTreeMap, string::String, vec::Vec};

    use io_free::fs::{FsError, FsFileWriteMode};

    use crate::{
        coroutine::script::{Ask, IO, MemFs, Reply, host},
        entry::update::*,
        flag::{MboxFlag, MboxKeyword},
        lock::{MboxLockOptions, REFRESH_READS},
        path::MboxFsPath,
        range::MboxRangeCopyError,
        scan::MboxScanner,
    };

    /// In-memory files, answering every request of an update.
    type Fs = MemFs;

    fn unlocked() -> MboxLockOptions {
        MboxLockOptions {
            skip_dotlock: true,
            skip_fcntl: true,
            ..Default::default()
        }
    }

    trait Run {
        fn run(
            &mut self,
            edits: BTreeMap<String, MboxEntryUpdateEdit>,
            chunk: usize,
        ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError>;

        fn run_with(
            &mut self,
            edits: BTreeMap<String, MboxEntryUpdateEdit>,
            index: Option<MboxIndex>,
            chunk: usize,
        ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError>;

        fn mbox(&self) -> &[u8];
    }

    impl Run for MemFs {
        fn run(
            &mut self,
            edits: BTreeMap<String, MboxEntryUpdateEdit>,
            chunk: usize,
        ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
            self.run_with(edits, None, chunk)
        }

        fn run_with(
            &mut self,
            edits: BTreeMap<String, MboxEntryUpdateEdit>,
            index: Option<MboxIndex>,
            chunk: usize,
        ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
            let opts = MboxEntryUpdateOptions {
                lock: unlocked(),
                chunk_size: Some(chunk),
                ..Default::default()
            };
            let path = MboxFsPath::new("mbox");
            let update = mbox_entry_update(IO, &path, &edits, index, &opts, Duration::ZERO);
            host(update, |ask| self.answer(ask))
        }

        fn mbox(&self) -> &[u8] {
            self.bytes()
        }
    }

    /// The temporary file of an update given the wall clock zero, beside
    /// an mbox with no directory.
    const TEMP: &str = ".io-mbox-0-0";

    fn memfs(bytes: &[u8]) -> Fs {
        let mut fs = Fs::default();
        fs.files.insert("mbox".into(), bytes.to_vec());
        fs
    }

    fn scan(bytes: &[u8]) -> Vec<MboxEntry> {
        let mut scanner = MboxScanner::new(0, Default::default());
        let mut entries = scanner.feed(bytes);
        entries.extend(scanner.finish());
        entries
    }

    const MBOX: &[u8] = b"\
From a@b Mon Jan  1 00:00:00 2024
Subject: one
Status: O
X-Keywords: a
 b

body one

From c@d Mon Jan  1 00:00:00 2024
Subject: two

body two

From e@f Mon Jan  1 00:00:00 2024
Subject: three

body three
";

    fn flags(list: &[MboxFlag]) -> MboxEntryUpdateEdit {
        MboxEntryUpdateEdit::Flags(list.iter().cloned().collect())
    }

    fn keyword(keyword: &str) -> MboxFlag {
        MboxFlag::Keyword(MboxKeyword::new(keyword).unwrap())
    }

    #[test]
    fn rewrites_flags_in_place() {
        let entries = scan(MBOX);
        for chunk in [1, 3, 4096] {
            let mut fs = memfs(MBOX);
            let edits = BTreeMap::from([
                (
                    entries[0].id.clone(),
                    flags(&[MboxFlag::Seen, MboxFlag::Old]),
                ),
                (
                    entries[1].id.clone(),
                    flags(&[MboxFlag::Flagged, keyword("k")]),
                ),
            ]);
            let out = fs.run(edits, chunk).unwrap();
            assert_eq!(out.updated, 2);
            assert_eq!(out.removed, 0);

            let expected = String::from_utf8_lossy(MBOX)
                .replace("Status: O\nX-Keywords: a\n b\n", "Status: RO\n")
                .replace(
                    "Subject: two\n",
                    "Subject: two\nX-Status: F\nX-Keywords: k\n",
                );
            assert_eq!(String::from_utf8_lossy(fs.mbox()), expected);
            assert_eq!(fs.files.len(), 1, "temp file removed");

            let fresh = scan(fs.mbox());
            assert_eq!(out.index.entries, fresh);
            assert_eq!(fresh[0].id, entries[0].id);
            assert_eq!(fresh[1].id, entries[1].id);
        }
    }

    #[test]
    fn clearing_flags_restores_the_original_bytes() {
        let original = scan(MBOX);
        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([(original[1].id.clone(), flags(&[MboxFlag::Draft]))]);
        fs.run(edits, 7).unwrap();
        assert_ne!(fs.mbox(), MBOX);
        let edits = BTreeMap::from([(original[1].id.clone(), flags(&[]))]);
        let out = fs.run(edits, 7).unwrap();
        assert_eq!(fs.mbox(), MBOX);
        assert_eq!(out.index.entries, original);
    }

    #[test]
    fn removes_messages() {
        let entries = scan(MBOX);
        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([
            (entries[0].id.clone(), MboxEntryUpdateEdit::Remove),
            (entries[2].id.clone(), MboxEntryUpdateEdit::Remove),
        ]);
        let out = fs.run(edits, 5).unwrap();
        assert_eq!(out.removed, 2);
        assert_eq!(
            fs.mbox(),
            b"From c@d Mon Jan  1 00:00:00 2024\nSubject: two\n\nbody two\n\n".as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn removing_a_duplicate_renumbers() {
        let one = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody\n\n";
        let bytes = [one.as_slice(), one, one].concat();
        let entries = scan(&bytes);
        let mut fs = memfs(&bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!(out.index.entries, scan(fs.mbox()));
        assert_eq!(out.index.entries[1].id, entries[1].id);
    }

    #[test]
    fn unterminated_last_header() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x";
        let entries = scan(bytes);
        let mut fs = memfs(bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Seen]))]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\nStatus: R\n".as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));

        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\nStatus: R";
        let entries = scan(bytes);
        let mut fs = memfs(bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Flagged]))]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\nX-Status: F\n".as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn crlf_and_captured_headers() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\r\nSubject: x\r\nStatus: R\r\n\r\nbody\r\n";
        let entries = scan(bytes);
        let mut fs = memfs(bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Answered]))]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From a@b Mon Jan  1 00:00:00 2024\r\nSubject: x\r\nX-Status: A\r\n\r\nbody\r\n"
                .as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));

        let header = b"Subject: x\nStatus: R\nTo: y\n".to_vec();
        let spans = [MboxSpan {
            offset: 11,
            len: 10,
        }];
        assert_eq!(strip_spans(&header, &spans), b"Subject: x\nTo: y\n");
    }

    #[test]
    fn no_op_edits_and_unknown_ids() {
        let entries = scan(MBOX);
        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([(
            entries[0].id.clone(),
            MboxEntryUpdateEdit::Flags(entries[0].flags.clone()),
        )]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!((out.updated, out.removed), (0, 0));
        assert_eq!(fs.mbox(), MBOX);

        let edits = BTreeMap::from([("nope".into(), MboxEntryUpdateEdit::Remove)]);
        let err = fs.run(edits, 4096).unwrap_err();
        assert!(matches!(err, MboxEntryUpdateError::MessageNotFound(_)));

        let mut missing = Fs::default();
        let err = missing.run(BTreeMap::new(), 4096).unwrap_err();
        assert!(matches!(err, MboxEntryUpdateError::NotFound(_)));

        let mut empty = fs_empty();
        let out = empty.run(BTreeMap::new(), 4096).unwrap();
        assert!(out.index.entries.is_empty());
    }

    fn fs_empty() -> Fs {
        memfs(b"")
    }

    #[test]
    fn a_flag_write_keeps_the_mozilla_status_in_step() {
        let mbox = b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0011\nX-Mozilla-Status2: 00000000\nStatus: RO\nSubject: one\n\nbody\n";
        let entries = scan(mbox);
        assert_eq!(entries[0].mozilla_status.map(|s| s.bits), Some(0x0011));

        let mut fs = memfs(mbox);
        let edits = BTreeMap::from([(
            entries[0].id.clone(),
            flags(&[MboxFlag::Flagged, MboxFlag::Answered]),
        )]);
        let out = fs.run(edits, 5).unwrap();

        assert_eq!(
            fs.mbox(),
            b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0016\nX-Mozilla-Status2: 00000000\nSubject: one\nX-Status: AF\n\nbody\n"
                .as_slice()
        );
        let fresh = scan(fs.mbox());
        assert_eq!(out.index.entries, fresh);
        assert_eq!(fresh[0].id, entries[0].id);
        assert_eq!(fresh[0].mozilla_status.map(|s| s.bits), Some(0x0016));
    }

    #[test]
    fn a_flag_write_keeps_the_mozilla_keys_in_step() {
        let mbox = b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0001\nX-Mozilla-Keys: $label1 todo      \nSubject: one\nX-Keywords: $label1 todo\n\nbody\n";
        let entries = scan(mbox);
        assert!(entries[0].mozilla_keys);

        let mut fs = memfs(mbox);
        let keyword = keyword("todo");
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Seen, keyword]))]);
        let out = fs.run(edits, 5).unwrap();

        assert_eq!(
            fs.mbox(),
            b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0001\nSubject: one\nStatus: R\nX-Keywords: todo\nX-Mozilla-Keys: todo\n\nbody\n"
                .as_slice()
        );
        let fresh = scan(fs.mbox());
        assert_eq!(out.index.entries, fresh);
        assert_eq!(fresh[0].id, entries[0].id);

        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[]))]);
        fs.run(edits, 5).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0000\nSubject: one\nX-Mozilla-Keys:\n\nbody\n"
                .as_slice()
        );
    }

    #[test]
    fn a_flag_write_starts_from_the_flags_the_file_holds() {
        let one = "From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0000\nSubject: 1\n\nbody\n\n";
        let two = format!(
            "From - Mon Jan  1 00:00:00 2024\nSubject: 2\n\n{}\n\n",
            "x".repeat(5000)
        );
        let three = "From - Mon Jan  1 00:00:00 2024\nSubject: 3\n\nbody\n";

        let mut fs = memfs([one, two.as_str()].concat().as_bytes());
        let index = fs.run(BTreeMap::new(), 4096).unwrap().index;
        assert!(index.entries[0].flags.is_empty());

        let read = one.replace("0000", "0001");
        let grown = [read.as_str(), two.as_str(), three].concat();
        fs.files.insert("mbox".into(), grown.clone().into_bytes());

        let edits = BTreeMap::from([(index.entries[0].id.clone(), flags(&[]))]);
        let out = fs.run_with(edits, Some(index), 4096).unwrap();
        assert_eq!(out.updated, 1);
        assert_eq!(
            String::from_utf8_lossy(fs.mbox()),
            grown.replace("0001", "0000")
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn a_flag_write_cuts_the_fields_the_file_holds() {
        let before =
            b"From a@b Mon Jan  1 00:00:00 2024\nStatus: RO\nSubject: one\nX-Status: A\n\nbody\n";
        let after =
            b"From a@b Mon Jan  1 00:00:00 2024\nStatus: R\nSubject: one\nX-Status: AF\n\nbody\n";

        let mut fs = memfs(before);
        let index = fs.run(BTreeMap::new(), 4096).unwrap().index;
        fs.files.insert("mbox".into(), after.to_vec());

        let edits = BTreeMap::from([(index.entries[0].id.clone(), flags(&[MboxFlag::Seen]))]);
        let out = fs.run_with(edits, Some(index), 4096).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From a@b Mon Jan  1 00:00:00 2024\nSubject: one\nStatus: R\n\nbody\n".as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn an_entry_the_file_no_longer_holds_is_stale() {
        let mut fs = memfs(MBOX);
        let index = fs.run(BTreeMap::new(), 4096).unwrap().index;
        let rewritten = String::from_utf8_lossy(MBOX).replace("body one", "body eno");
        fs.files
            .insert("mbox".into(), rewritten.clone().into_bytes());

        for edit in [MboxEntryUpdateEdit::Remove, flags(&[MboxFlag::Seen])] {
            let edits = BTreeMap::from([(index.entries[0].id.clone(), edit)]);
            let result = fs.run_with(edits, Some(index.clone()), 3);
            assert!(matches!(result, Err(MboxEntryUpdateError::Stale(_))));
            assert_eq!(String::from_utf8_lossy(fs.mbox()), rewritten);
            assert_eq!(fs.files.len(), 1, "no temp file left");
        }
    }

    #[test]
    fn locating_edits_reads_the_index_once() {
        let ids: Vec<String> = (0..1000).map(|i| format!("id{i}")).collect();
        let remove = |id: &String| (id.clone(), MboxEntryUpdateEdit::Remove);
        let mut edits: BTreeMap<_, _> = ids.iter().map(remove).collect();
        edits.insert("missing".into(), MboxEntryUpdateEdit::Remove);

        let mut visits = 0;
        let seen = ids.iter().map(String::as_str).inspect(|_| visits += 1);
        let located = locate(seen, &mut edits);
        assert_eq!(visits, 1000);
        assert_eq!(located.len(), 1000);
        assert_eq!(edits.into_keys().collect::<Vec<_>>(), ["missing"]);

        let mut edits = BTreeMap::from([remove(&ids[3])]);
        let mut visits = 0;
        let seen = ids.iter().map(String::as_str).inspect(|_| visits += 1);
        let located = locate(seen, &mut edits);
        assert_eq!(visits, 4, "the pass stops once every edit is found");
        assert_eq!(located.into_keys().collect::<Vec<_>>(), [3]);
    }

    #[test]
    fn a_long_rewrite_refreshes_its_dotlock() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody\n\n".repeat(200);
        let entries = scan(&bytes);
        let mut fs = memfs(&bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: MboxLockOptions {
                skip_fcntl: true,
                ..Default::default()
            },
            chunk_size: Some(8),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts, Duration::ZERO);
        let (mut reads, mut refreshes) = (0, 0);
        let out = host(update, |ask| match ask {
            Ask::DotlockRefresh(path) => {
                assert_eq!(path.as_str(), "mbox.lock");
                assert_eq!(reads % REFRESH_READS, 0);
                refreshes += 1;
                Reply::Done
            }
            ask => {
                reads += matches!(ask, Ask::ReadRange { .. }) as u32;
                fs.answer(ask)
            }
        })
        .unwrap();

        assert!(reads > 10 * REFRESH_READS);
        assert_eq!(refreshes, reads / REFRESH_READS);
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn the_temp_file_is_asked_for_the_rewritten_tail() {
        let entries = scan(MBOX);
        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([(entries[1].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts, Duration::ZERO);
        let mut asked = Vec::new();
        host(update, |ask| {
            if matches!(&ask, Ask::FileWrite { .. })
                || matches!(&ask, Ask::WriteRange { path, .. } if path == "mbox")
            {
                asked.push(ask.clone());
            }
            fs.answer(ask)
        })
        .unwrap();

        let tail = MBOX[entries[2].offset as usize..].to_vec();
        let created = Ask::FileWrite {
            path: TEMP.into(),
            bytes: Vec::new(),
            mode: FsFileWriteMode::CreateNew,
            private: true,
        };
        let copied_back = Ask::WriteRange {
            path: "mbox".into(),
            offset: entries[1].offset,
            bytes: tail,
        };
        assert_eq!(asked, [created, copied_back]);
    }

    #[test]
    fn captured_headers_follow_rewrites() {
        let opts = MboxScannerOptions {
            header: true,
            ..Default::default()
        };
        let mut scanner = MboxScanner::new(0, opts.clone());
        let mut entries = scanner.feed(MBOX);
        entries.extend(scanner.finish());

        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Answered]))]);
        let run_opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            scanner: opts.clone(),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &run_opts, Duration::ZERO);
        let out = host(update, |ask| fs.answer(ask)).unwrap();

        let mut scanner = MboxScanner::new(0, opts);
        let mut fresh = scanner.feed(fs.mbox());
        fresh.extend(scanner.finish());
        assert_eq!(out.index.entries, fresh);
        assert_eq!(fresh[0].header, b"Subject: one\nX-Status: A\n");
    }

    /// Runs an update removing the first message of [`MBOX`], `fail`
    /// answering instead of the files the reads it picks.
    fn fail_reads(
        fs: &mut Fs,
        chunk: usize,
        mut fail: impl FnMut(&str, usize) -> bool,
    ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
        let entries = scan(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            chunk_size: Some(chunk),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts, Duration::ZERO);
        let mut reads = 0;
        host(update, |ask| {
            if let Ask::ReadRange { path, .. } = &ask {
                reads += 1;
                if fail(path, reads) {
                    return Reply::Bytes(Vec::new());
                }
            }
            fs.answer(ask)
        })
    }

    #[test]
    fn failed_copy_back_keeps_the_temp_file() {
        let mut fs = memfs(MBOX);
        let mut temp_reads = 0;
        let result = fail_reads(&mut fs, 8, |path, _| {
            temp_reads += (path == TEMP) as u32;
            temp_reads == 2
        });

        let Err(MboxEntryUpdateError::Interrupted {
            source,
            temp,
            path,
            offset,
        }) = result
        else {
            panic!("unexpected {result:?}");
        };
        assert!(matches!(*source, MboxEntryUpdateError::Copy(_)));
        assert_eq!((temp.as_str(), path.as_str(), offset), (TEMP, "mbox", 0));
        assert!(fs.files.contains_key(TEMP), "temp file kept for recovery");
        assert_ne!(fs.mbox(), MBOX, "the copy back wrote to the mbox");
    }

    #[test]
    fn a_copy_back_failing_before_its_first_write_removes_the_temp_file() {
        let mut fs = memfs(MBOX);
        let result = fail_reads(&mut fs, 8, |path, _| path == TEMP);
        assert!(matches!(
            result,
            Err(MboxEntryUpdateError::Copy(
                MboxRangeCopyError::ShortRead { .. }
            ))
        ));
        assert_eq!(fs.files.len(), 1, "temp file removed");
        assert_eq!(fs.mbox(), MBOX);
    }

    /// The host says the mbox was replaced behind the locks with io-free's
    /// own variant, no std error behind it: a write refused so wrote
    /// nothing, and the temporary file is not kept.
    #[test]
    fn a_copy_back_refused_as_replaced_reports_the_mbox_replaced() {
        let mut fs = memfs(MBOX);
        let entries = scan(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            chunk_size: Some(8),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts, Duration::ZERO);

        let result = host(update, |ask| match ask {
            Ask::WriteRange { path, .. } if path == "mbox" => Reply::Fail(FsError::Replaced),
            ask => fs.answer(ask),
        });

        assert!(
            matches!(&result, Err(MboxEntryUpdateError::Replaced(mbox)) if *mbox == path),
            "{result:?}"
        );
        assert_eq!(fs.files.len(), 1, "temp file removed");
        assert_eq!(fs.mbox(), MBOX);
    }

    #[test]
    fn short_reads_remove_the_temp_file() {
        let mut fs = memfs(MBOX);
        let result = fail_reads(&mut fs, CHUNK_SIZE, |_, reads| reads == 4);
        assert!(matches!(result, Err(MboxEntryUpdateError::Copy(_))));
        assert_eq!(fs.files.len(), 1, "temp file removed");
        assert_eq!(fs.mbox(), MBOX);
    }

    #[test]
    fn the_temp_file_takes_a_free_name_beside_the_mbox_or_the_fallback() {
        let entries = scan(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let path = MboxFsPath::new("spool/mbox");
        let now = Duration::from_nanos(7);
        let mut opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            temp_fallback_dir: Some(MboxFsPath::new("/tmp")),
            ..Default::default()
        };

        let mut fs = Fs::default();
        fs.files.insert("spool/mbox".into(), MBOX.to_vec());
        fs.files.insert("spool/.io-mbox-7-0".into(), Vec::new());
        let mut created = Vec::new();
        let update = mbox_entry_update(IO, &path, &edits, None, &opts, now);
        host(update, |ask| {
            if let Ask::FileWrite { path, .. } = &ask {
                created.push(path.clone());
            }
            fs.answer(ask)
        })
        .unwrap();
        assert_eq!(created, ["spool/.io-mbox-7-0", "spool/.io-mbox-7-1"]);
        assert!(!fs.files.contains_key("spool/.io-mbox-7-1"));

        let mut fs = Fs::default();
        fs.files.insert("spool/mbox".into(), MBOX.to_vec());
        let mut created = Vec::new();
        let update = mbox_entry_update(IO, &path, &edits, None, &opts, now);
        host(update, |ask| match ask {
            Ask::FileWrite { path, .. } if path.starts_with("spool/") => {
                created.push(path);
                Reply::Fail(FsError::PermissionDenied)
            }
            ask => {
                if let Ask::FileWrite { path, .. } = &ask {
                    created.push(path.clone());
                }
                fs.answer(ask)
            }
        })
        .unwrap();
        assert_eq!(created, ["spool/.io-mbox-7-0", "/tmp/.io-mbox-7-0"]);

        opts.temp_dir = Some(MboxFsPath::new("elsewhere"));
        let mut fs = Fs::default();
        fs.files.insert("spool/mbox".into(), MBOX.to_vec());
        let update = mbox_entry_update(IO, &path, &edits, None, &opts, now);
        let result = host(update, |ask| match ask {
            Ask::FileWrite { path, .. } => {
                assert_eq!(path, "elsewhere/.io-mbox-7-0");
                Reply::Fail(FsError::PermissionDenied)
            }
            ask => fs.answer(ask),
        });
        assert!(matches!(result, Err(MboxEntryUpdateError::Fs(_))));
    }
}
