//! I/O-free coroutine taking the dotlock and the fcntl lock of an mbox.

use core::{error::Error, fmt, time::Duration};

use io_free::{fs::FsError, io::Io, time::TimeInterrupted};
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
    use core::time::Duration;

    use alloc::{string::ToString, vec::Vec};

    use io_free::fs::{FsError, FsKind, FsMeta};

    use crate::{
        coroutine::script::{Ask, IO, Reply, script},
        lock::{MboxLockOptions, RETRY_MS, acquire::*},
        path::MboxFsPath,
    };

    const RETRY: Duration = Duration::from_millis(RETRY_MS);

    fn path() -> MboxFsPath {
        MboxFsPath::new("inbox")
    }

    /// Takes the locks of `opts` given the wall clock `now`, against
    /// `steps`, after the read of the monotonic clock at the start, at
    /// zero, when a dotlock is to be taken.
    fn lock(
        opts: MboxLockOptions,
        now: u64,
        steps: &[(Ask, Reply)],
    ) -> Result<MboxLock, MboxLockAcquireError> {
        let path = path();
        let coroutine = mbox_lock_acquire(IO, &path, &opts, Duration::from_secs(now));
        let start = (!opts.skip_dotlock).then(|| self::now(0));
        let steps: Vec<_> = start.into_iter().chain(steps.iter().cloned()).collect();
        script(coroutine, &steps)
    }

    fn dotlock_create(created: bool) -> (Ask, Reply) {
        (
            Ask::DotlockCreate("inbox.lock".into()),
            Reply::Bool(created),
        )
    }

    fn fcntl_lock(locked: bool) -> (Ask, Reply) {
        (Ask::FcntlLock("inbox".into()), Reply::Bool(locked))
    }

    fn dotlock_meta(mtime: u64) -> (Ask, Reply) {
        let meta = FsMeta {
            kind: FsKind::File,
            len: 0,
            modified: Some(Duration::from_secs(mtime)),
            inode: 0,
        };
        (Ask::meta("inbox.lock"), Reply::Meta(meta))
    }

    fn now(secs: u64) -> (Ask, Reply) {
        (Ask::Now, Reply::Now(Duration::from_secs(secs)))
    }

    #[test]
    fn takes_both_locks() {
        let steps = [dotlock_create(true), fcntl_lock(true)];
        let lock = lock(Default::default(), 0, &steps).unwrap();
        assert!(lock.dotlock && lock.fcntl);
    }

    #[test]
    fn skips_what_it_is_told() {
        let opts = MboxLockOptions {
            skip_dotlock: true,
            ..Default::default()
        };
        let lock = self::lock(opts, 0, &[fcntl_lock(true)]).unwrap();
        assert!(!lock.dotlock && lock.fcntl);

        let opts = MboxLockOptions {
            skip_dotlock: true,
            skip_fcntl: true,
            ..Default::default()
        };
        let lock = self::lock(opts, 0, &[]).unwrap();
        assert!(!lock.dotlock && !lock.fcntl);
    }

    #[test]
    fn waits_for_a_busy_dotlock_then_breaks_it_when_stale() {
        let steps = [
            dotlock_create(false),
            dotlock_meta(1000),
            now(0),
            (Ask::Sleep(RETRY), Reply::Done),
            dotlock_create(false),
            (Ask::meta("inbox.lock"), Reply::not_found()),
            (Ask::Sleep(RETRY), Reply::Done),
            dotlock_create(false),
            dotlock_meta(1000),
            now(990),
            (Ask::Remove("inbox.lock".into()), Reply::Done),
            dotlock_create(true),
            fcntl_lock(true),
        ];
        let lock = lock(Default::default(), 1010, &steps).unwrap();
        assert!(lock.dotlock && lock.fcntl);
    }

    #[test]
    fn gives_up_and_releases_the_dotlock() {
        let opts = MboxLockOptions {
            timeout_secs: Some(0),
            ..Default::default()
        };
        let steps = [
            dotlock_create(true),
            fcntl_lock(false),
            (Ask::DotlockRemove("inbox.lock".into()), Reply::Done),
        ];
        let err = lock(opts, 0, &steps).unwrap_err();
        assert!(matches!(err, MboxLockAcquireError::FcntlBusy(_)));

        let opts = MboxLockOptions {
            timeout_secs: Some(0),
            skip_dotlock: true,
            ..Default::default()
        };
        let err = lock(opts, 0, &[fcntl_lock(false)]).unwrap_err();
        assert!(matches!(err, MboxLockAcquireError::FcntlBusy(_)));
    }

    #[test]
    fn retries_a_busy_fcntl_lock() {
        let opts = MboxLockOptions {
            skip_dotlock: true,
            ..Default::default()
        };
        let steps = [
            fcntl_lock(false),
            (Ask::Sleep(RETRY), Reply::Done),
            fcntl_lock(true),
        ];
        assert!(lock(opts, 0, &steps).is_ok());
    }

    #[test]
    fn a_huge_timeout_waits_without_overflowing() {
        let opts = MboxLockOptions {
            timeout_secs: Some(u64::MAX),
            ..Default::default()
        };
        assert_eq!(max_attempts(&opts), u64::MAX / RETRY_MS);
    }

    #[test]
    fn busy_dotlock_times_out() {
        let opts = MboxLockOptions {
            timeout_secs: Some(0),
            ..Default::default()
        };
        let steps = [dotlock_create(false), dotlock_meta(0), now(0)];
        let err = lock(opts, 0, &steps).unwrap_err();
        assert!(matches!(err, MboxLockAcquireError::DotlockBusy(_)));
    }

    /// A dotlock the create refuses yet the stat cannot find (a symbolic
    /// link to nothing) counts as an attempt and waits, so the timeout
    /// ends it instead of a loop spinning for ever.
    #[test]
    fn a_dotlock_that_cannot_be_found_counts_as_an_attempt() {
        let opts = MboxLockOptions {
            timeout_secs: Some(0),
            ..Default::default()
        };
        let steps = [
            dotlock_create(false),
            (Ask::meta("inbox.lock"), Reply::not_found()),
        ];
        let err = lock(opts, 0, &steps).unwrap_err();
        assert!(matches!(err, MboxLockAcquireError::DotlockBusy(_)));

        let opts = MboxLockOptions {
            timeout_secs: Some(1),
            ..Default::default()
        };
        let mut steps = Vec::new();

        for _ in 0..max_attempts(&opts) - 1 {
            steps.push(dotlock_create(false));
            steps.push((Ask::meta("inbox.lock"), Reply::not_found()));
            steps.push((Ask::Sleep(RETRY), Reply::Done));
        }

        steps.push(dotlock_create(false));
        steps.push((Ask::meta("inbox.lock"), Reply::not_found()));
        let err = lock(opts, 0, &steps).unwrap_err();
        assert!(matches!(err, MboxLockAcquireError::DotlockBusy(_)));
    }

    #[test]
    fn a_denied_dotlock_names_the_option() {
        let steps = [(
            Ask::DotlockCreate("inbox.lock".into()),
            Reply::Fail(FsError::PermissionDenied),
        )];
        let err = lock(Default::default(), 0, &steps).unwrap_err();
        assert!(matches!(err, MboxLockAcquireError::DotlockDenied(_)));
        assert!(err.to_string().contains("skip dotlocking"));
    }

    #[test]
    fn a_failed_fcntl_lock_releases_the_dotlock_unless_interrupted() {
        let steps = [
            dotlock_create(true),
            (
                Ask::FcntlLock("inbox".into()),
                Reply::Fail(FsError::NotFound),
            ),
            (Ask::DotlockRemove("inbox.lock".into()), Reply::Done),
        ];
        let err = lock(Default::default(), 0, &steps).unwrap_err();
        assert!(matches!(err, MboxLockAcquireError::Fs(_)));

        let steps = [
            dotlock_create(true),
            fcntl_lock(false),
            (Ask::Sleep(RETRY), Reply::Interrupted),
        ];
        let err = lock(Default::default(), 0, &steps).unwrap_err();
        assert!(matches!(err, MboxLockAcquireError::Interrupted(_)));
    }
}
