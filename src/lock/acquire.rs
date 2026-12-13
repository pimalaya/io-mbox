//! # Lock acquire
//!
//! I/O-free coroutine taking the dotlock and the fcntl lock of an mbox.

use core::{error::Error, fmt, time::Duration};

use io_free::io::Io;
use io_fs::FsError;
use io_time::{TimeAsk, TimeInterrupted};
use log::{debug, trace};

use crate::{
    coroutine::{MboxFsError, MboxWallClock, MboxWriteIo, file_meta, file_remove, interrupted},
    lock::{
        MboxDotlockCreate, MboxDotlockRemove, MboxFcntlLock, MboxLock, MboxLockOptions, RETRY_MS,
        STALE_SECS, TIMEOUT_SECS,
    },
    path::MboxFsPath,
};

/// Failure causes of [`mbox_lock_acquire`].
#[derive(Clone, Debug)]
pub enum MboxLockAcquireError {
    /// Another process kept the dotlock past the timeout.
    DotlockBusy(MboxFsPath),
    /// Another process kept the fcntl lock past the timeout.
    FcntlBusy(MboxFsPath),
    /// The dotlock could not be created for lack of permission, as in a
    /// spool directory the user cannot write to.
    DotlockDenied(MboxFsPath),
    /// The host interrupted the wait between two attempts.
    Interrupted(TimeInterrupted),
    /// A filesystem or lock request failed.
    Fs(MboxFsError),
}

impl fmt::Display for MboxLockAcquireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DotlockBusy(path) => {
                write!(f, "Mbox lock failed: {path} is held by another process")
            }
            Self::FcntlBusy(path) => {
                write!(f, "Mbox lock failed: {path} is locked by another process")
            }
            Self::DotlockDenied(path) => write!(
                f,
                "Cannot create dotlock {path}: permission denied, skip dotlocking to rely on fcntl locks alone"
            ),
            Self::Interrupted(_) => {
                f.write_str("Mbox lock failed: the wait for a busy lock was interrupted")
            }
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxLockAcquireError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::DotlockBusy(_) | Self::FcntlBusy(_) | Self::DotlockDenied(_) => None,
            Self::Interrupted(err) => Some(err),
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxFsError> for MboxLockAcquireError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// How many attempts a busy lock gets within the timeout of `opts`, one at
/// least, however large the timeout.
pub(crate) fn max_attempts(opts: &MboxLockOptions) -> u64 {
    let timeout = opts.timeout_secs.unwrap_or(TIMEOUT_SECS);
    (timeout.saturating_mul(1000) / RETRY_MS).max(1)
}

/// Takes the locks of the mbox at `path`, retrying every 100 ms while
/// another process holds them, up to the timeout of `opts`.
///
/// `now` is the wall clock, the time since the Unix epoch, which a busy
/// dotlock's age is judged against; the host's monotonic clock, read first
/// thing when a dotlock is to be taken, counts on from it. A dotlock older
/// than the stale age of `opts` is broken. A fcntl lock still busy at the
/// timeout releases the dotlock taken before failing.
pub async fn mbox_lock_acquire<V: MboxWriteIo>(
    io: Io<V>,
    path: &MboxFsPath,
    opts: &MboxLockOptions,
    now: Duration,
) -> Result<MboxLock, MboxLockAcquireError> {
    let mut clock = MboxWallClock::start(io, now, opts).await;
    lock_acquire(io, path, opts, &mut clock).await
}

/// Takes the locks as [`mbox_lock_acquire`] does, a busy dotlock's age
/// judged against `clock`, which the coroutine given the wall clock
/// started.
pub(crate) async fn lock_acquire<V: MboxWriteIo>(
    io: Io<V>,
    path: &MboxFsPath,
    opts: &MboxLockOptions,
    clock: &mut MboxWallClock,
) -> Result<MboxLock, MboxLockAcquireError> {
    let mut lock = MboxLock {
        path: path.clone(),
        dotlock: false,
        fcntl: false,
    };

    if !opts.skip_dotlock {
        dotlock(io, &mut lock, opts, clock).await?;
    }

    if !opts.skip_fcntl
        && let Err(err) = fcntl(io, &mut lock, opts).await
    {
        if lock.dotlock && !interrupted(&err) {
            let dotlock = MboxLock::dotlock_path(path);
            let ask = dotlock.as_str().into();
            let _ = io
                .r#yield::<MboxDotlockRemove, _, _>(ask, |reply| reply)
                .await;
        }

        return Err(err);
    }

    debug!("mbox locked");
    trace!("lock: {lock:?}");
    Ok(lock)
}

/// Takes the dotlock of `lock`, breaking a stale one.
///
/// A dotlock the create finds taken yet no stat finds (gone since, or a
/// symbolic link to nothing) counts as a busy attempt, so the timeout
/// still ends the wait.
async fn dotlock<V: MboxWriteIo>(
    io: Io<V>,
    lock: &mut MboxLock,
    opts: &MboxLockOptions,
    clock: &mut MboxWallClock,
) -> Result<(), MboxLockAcquireError> {
    let dotlock = MboxLock::dotlock_path(&lock.path);
    let stale = opts.stale_secs.unwrap_or(STALE_SECS);
    let stale = i64::try_from(stale).unwrap_or(i64::MAX);
    let max = max_attempts(opts);
    let mut attempts = 0;

    loop {
        let ask = dotlock.as_str().into();
        let created = io.r#yield::<MboxDotlockCreate, _, _>(ask, |reply| reply);

        match created.await {
            Ok(true) => {
                lock.dotlock = true;
                return Ok(());
            }
            Ok(false) => {}
            Err(FsError::PermissionDenied) => {
                return Err(MboxLockAcquireError::DotlockDenied(dotlock));
            }
            Err(err) => return Err(MboxFsError::new(&dotlock, err).into()),
        }

        if let Some(meta) = file_meta(io, &dotlock).await? {
            let now = clock.now(io).await.as_secs() as i64;

            if now - meta.mtime_secs > stale {
                debug!("break stale dotlock");
                trace!("path: {dotlock}");
                file_remove(io, &dotlock).await?;
                continue;
            }
        }

        attempts += 1;

        if attempts >= max {
            return Err(MboxLockAcquireError::DotlockBusy(dotlock));
        }

        retry(io).await?;
    }
}

/// Takes the fcntl lock of `lock`.
async fn fcntl<V: MboxWriteIo>(
    io: Io<V>,
    lock: &mut MboxLock,
    opts: &MboxLockOptions,
) -> Result<(), MboxLockAcquireError> {
    let max = max_attempts(opts);
    let mut attempts = 0;

    loop {
        let ask = lock.path.as_str().into();
        let locked = io.r#yield::<MboxFcntlLock, _, _>(ask, |reply| reply);
        let locked = locked
            .await
            .map_err(|err| MboxFsError::new(&lock.path, err))?;

        if locked {
            lock.fcntl = true;
            return Ok(());
        }

        attempts += 1;

        if attempts >= max {
            return Err(MboxLockAcquireError::FcntlBusy(lock.path.clone()));
        }

        retry(io).await?;
    }
}

/// Waits before the next attempt at a busy lock.
async fn retry<V: MboxWriteIo>(io: Io<V>) -> Result<(), MboxLockAcquireError> {
    let wait = io.sleep(Duration::from_millis(RETRY_MS)).await;
    wait.map_err(MboxLockAcquireError::Interrupted)
}

#[cfg(test)]
mod tests {
    use crate::lock::{MboxLockOptions, RETRY_MS, acquire::max_attempts};

    #[test]
    fn a_huge_timeout_waits_without_overflowing() {
        let opts = MboxLockOptions {
            timeout_secs: Some(u64::MAX),
            ..Default::default()
        };
        assert_eq!(max_attempts(&opts), u64::MAX / RETRY_MS);
    }
}
