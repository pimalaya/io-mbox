//! The mbox side of the coroutine core: the vocabulary the mbox
//! coroutines run over, the capabilities they ask of any other, and the
//! filesystem failure they report.
//!
//! The core itself (requests, vocabularies, driver, pump, layers) lives in
//! [io-free](io_free). Every coroutine of this crate is an `async fn`
//! bounded by [`FsIo`], io-free's filesystem group, or by [`MboxWriteIo`]
//! when it writes: the filesystem, the host's clock and sleeps, and the
//! locks of [`crate::lock`]. It so runs over any vocabulary holding the
//! requests it asks: [`Mbox`] for a host answering mbox only, or an
//! application's own vocabulary declared with [`vocab!`](io_free::vocab!),
//! embedding the filesystem group and [`crate::mbox_locks_group`] beside
//! the time requests.
//!
//! A file is named by its path in every request, one path per request,
//! and the host opens what it needs. An mbox is one big file, so it is
//! read and written in ranges ([`FsFileReadRange`], [`FsFileWriteRange`])
//! rather than whole.
//!
//! The wall clock is never asked: a coroutine needing it (a write, to
//! date a `From_` line and judge a dotlock stale) takes it as a parameter,
//! the time since the Unix epoch, and counts on from it with the host's
//! monotonic clock ([`TimeNow`]).

#[cfg(test)]
pub(crate) mod script;

use core::{error::Error, fmt, future::Future, time::Duration};

use alloc::vec::Vec;

use io_free::{
    fs::{
        FsError, FsFileReadRange, FsFileRemove, FsFileSync, FsFileTruncate, FsFileWriteRange, FsIo,
        FsMeta, FsPathMeta,
    },
    io::Io,
    time::{TimeInterrupted, TimeIo, TimeNow, TimeSleep},
    vocab,
    vocab::Yields,
};

use crate::{
    lock::{
        MboxDotlockCreate, MboxDotlockRefresh, MboxDotlockRemove, MboxFcntlLock, MboxFcntlUnlock,
        MboxLockOptions,
    },
    path::MboxFsPath,
};

/// What every writing coroutine asks: the filesystem, the host's clock and
/// sleeps between two attempts at a busy lock, and the locks.
pub trait MboxWriteIo:
    FsIo
    + TimeIo
    + Yields<MboxDotlockCreate>
    + Yields<MboxDotlockRefresh>
    + Yields<MboxDotlockRemove>
    + Yields<MboxFcntlLock>
    + Yields<MboxFcntlUnlock>
{
}

impl<V> MboxWriteIo for V where
    V: FsIo
        + TimeIo
        + Yields<MboxDotlockCreate>
        + Yields<MboxDotlockRefresh>
        + Yields<MboxDotlockRemove>
        + Yields<MboxFcntlLock>
        + Yields<MboxFcntlUnlock>
{
}

vocab! {
    Mbox, MboxYield, MboxOutput {
        Fs(group io_free::fs_group),
        Locks(group crate::mbox_locks_group),
        Now(TimeNow),
        Sleep(TimeSleep),
    }
}

/// A filesystem request failed on a path.
#[derive(Clone, Debug)]
pub struct MboxFsError {
    /// The path the request named.
    pub path: MboxFsPath,
    /// What the host answered.
    pub source: FsError,
}

impl fmt::Display for MboxFsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Mbox filesystem request on {} failed", self.path)
    }
}

impl Error for MboxFsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

impl MboxFsError {
    /// Wraps the failure `source` of a request on `path`.
    pub fn new(path: &MboxFsPath, source: FsError) -> Self {
        Self {
            path: path.clone(),
            source,
        }
    }
}

/// What a stat tells about an mbox file.
///
/// Stored in [`crate::index::MboxIndex`] to tell an unchanged file from a
/// rewritten one.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MboxFileMeta {
    /// Size in bytes.
    pub size: u64,
    /// Modification time, whole seconds since the Unix epoch.
    pub mtime_secs: i64,
    /// Modification time, sub-second remainder in nanoseconds.
    pub mtime_nanos: u32,
    /// Inode number, 0 where the platform has none.
    pub inode: u64,
}

impl From<FsMeta> for MboxFileMeta {
    /// A modification time the platform does not give, or before the
    /// epoch, is the epoch itself.
    fn from(meta: FsMeta) -> Self {
        let modified = meta.modified.unwrap_or_default();

        Self {
            size: meta.len,
            mtime_secs: i64::try_from(modified.as_secs()).unwrap_or(i64::MAX),
            mtime_nanos: modified.subsec_nanos(),
            inode: meta.inode,
        }
    }
}

/// Whether `err`, or an error in its source chain, is an interruption by
/// the host: a filesystem request or a sleep it stopped.
///
/// A coroutine interrupted stops at once, asking nothing more, not even
/// the release of its locks: the host interrupting it cleans up after it.
pub(crate) fn interrupted(err: &(dyn Error + 'static)) -> bool {
    let mut source = Some(err);

    while let Some(err) = source {
        if matches!(err.downcast_ref(), Some(FsError::Interrupted))
            || err.downcast_ref::<TimeInterrupted>().is_some()
        {
            return true;
        }

        source = err.source();
    }

    false
}

/// Whether the host refused a request on a locked mbox because its path no
/// longer leads to the file it holds locked: another program renamed,
/// removed or replaced the mbox behind the locks.
///
/// pimalaya-stream's `FsHost` answers so a request on the path a file was
/// held at, as [`FsError::Failed`] with an `io::Error` of kind
/// `StaleNetworkFileHandle` (`ESTALE`), the request writing nothing.
/// io-free's `FsError` has no host-neutral variant for it, so only a build
/// with the `std` feature tells it: without, the write still stops there,
/// failing with the filesystem error itself.
pub(crate) fn replaced(err: &FsError) -> bool {
    #[cfg(feature = "std")]
    if let FsError::Failed(err) = err {
        let err: &(dyn Error + 'static) = &**err;
        let kind = err.downcast_ref::<std::io::Error>().map(|err| err.kind());
        return kind == Some(std::io::ErrorKind::StaleNetworkFileHandle);
    }

    #[cfg(not(feature = "std"))]
    let _ = err;

    false
}

/// Whether `err` is a request on the mbox at `path` that found it replaced
/// behind its locks, as [`replaced`] tells.
pub(crate) fn mbox_replaced(err: &MboxFsError, path: &MboxFsPath) -> bool {
    err.path == *path && replaced(&err.source)
}

/// Reads the metadata of the file at `path`, `None` when it is missing.
pub(crate) async fn file_meta<V: Yields<FsPathMeta>>(
    io: Io<V>,
    path: &MboxFsPath,
) -> Result<Option<MboxFileMeta>, MboxFsError> {
    match io.path_meta(path.as_str()).await {
        Ok(meta) => Ok(Some(meta.into())),
        Err(FsError::NotFound) => Ok(None),
        Err(err) => Err(MboxFsError::new(path, err)),
    }
}

/// Reads at most `len` bytes of the file at `path` from `offset`.
pub(crate) async fn file_read<V: Yields<FsFileReadRange>>(
    io: Io<V>,
    path: &MboxFsPath,
    offset: u64,
    len: usize,
) -> Result<Vec<u8>, MboxFsError> {
    let reply = io.file_read_range(path.as_str(), offset, len).await;
    reply.map_err(|err| MboxFsError::new(path, err))
}

/// Writes `bytes` into the file at `path` from `offset`.
pub(crate) async fn file_write<V: Yields<FsFileWriteRange>>(
    io: Io<V>,
    path: &MboxFsPath,
    offset: u64,
    bytes: Vec<u8>,
) -> Result<(), MboxFsError> {
    let reply = io.file_write_range(path.as_str(), offset, bytes).await;
    reply.map_err(|err| MboxFsError::new(path, err))
}

/// Cuts the file at `path` to `len` bytes.
pub(crate) async fn file_truncate<V: Yields<FsFileTruncate>>(
    io: Io<V>,
    path: &MboxFsPath,
    len: u64,
) -> Result<(), MboxFsError> {
    let reply = io.file_truncate(path.as_str(), len).await;
    reply.map_err(|err| MboxFsError::new(path, err))
}

/// Flushes the file at `path` to stable storage.
pub(crate) async fn file_sync<V: Yields<FsFileSync>>(
    io: Io<V>,
    path: &MboxFsPath,
) -> Result<(), MboxFsError> {
    let reply = io.file_sync(path.as_str()).await;
    reply.map_err(|err| MboxFsError::new(path, err))
}

/// Removes the file at `path`, a missing one counting as removed.
pub(crate) async fn file_remove<V: Yields<FsFileRemove>>(
    io: Io<V>,
    path: &MboxFsPath,
) -> Result<(), MboxFsError> {
    match io.file_remove(path.as_str()).await {
        Ok(()) | Err(FsError::NotFound) => Ok(()),
        Err(err) => Err(MboxFsError::new(path, err)),
    }
}

/// Something done after each read of a long run, such as the refresh of
/// a dotlock a rewrite holds.
pub(crate) trait MboxReadTick<V> {
    /// Called once each read is answered.
    fn tick(&mut self, io: Io<V>) -> impl Future<Output = Result<(), MboxFsError>>;
}

/// Nothing done after a read.
pub(crate) struct MboxNoTick;

impl<V> MboxReadTick<V> for MboxNoTick {
    async fn tick(&mut self, _io: Io<V>) -> Result<(), MboxFsError> {
        Ok(())
    }
}

/// Reads at most `len` bytes of the file at `path` from `offset`, then
/// ticks.
pub(crate) async fn file_read_tick<V, T>(
    io: Io<V>,
    tick: &mut T,
    path: &MboxFsPath,
    offset: u64,
    len: usize,
) -> Result<Vec<u8>, MboxFsError>
where
    V: Yields<FsFileReadRange>,
    T: MboxReadTick<V>,
{
    let bytes = file_read(io, path, offset, len).await?;
    tick.tick(io).await?;
    Ok(bytes)
}

/// The wall clock of a writing coroutine: the time it was given, counted
/// on with the host's monotonic clock from the start of the coroutine.
pub(crate) struct MboxWallClock {
    /// The wall clock given, as the time since the Unix epoch.
    now: Duration,
    /// The host's monotonic clock when the coroutine started, none when
    /// the coroutine judges no dotlock and so never reads the clock.
    origin: Option<Duration>,
}

impl MboxWallClock {
    /// A clock starting at `now`, the time since the Unix epoch, the host's
    /// monotonic clock read at once when the locks of `opts` take a
    /// dotlock, whose age the clock judges.
    ///
    /// The coroutine given `now` starts it first thing, so the time spent
    /// before its acquire (a move's copy) counts.
    pub(crate) async fn start<V: Yields<TimeNow>>(
        io: Io<V>,
        now: Duration,
        opts: &MboxLockOptions,
    ) -> Self {
        let origin = match opts.skip_dotlock {
            true => None,
            false => Some(io.now().await),
        };

        Self { now, origin }
    }

    /// The wall clock given at the start.
    pub(crate) fn given(&self) -> Duration {
        self.now
    }

    /// The time since the Unix epoch: the time given, plus what the host's
    /// monotonic clock counted since the start.
    pub(crate) async fn now<V: Yields<TimeNow>>(&mut self, io: Io<V>) -> Duration {
        let monotonic = io.now().await;
        let origin = *self.origin.get_or_insert(monotonic);
        let elapsed = monotonic.saturating_sub(origin);
        self.now.saturating_add(elapsed)
    }
}
