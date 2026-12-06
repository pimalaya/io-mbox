//! I/O-free coroutine releasing the locks of an mbox.

use core::{error::Error, fmt};

use io_free::{io::Io, vocab::Yields};
use log::debug;

use crate::{
    coroutine::{MboxFsError, interrupted},
    lock::{MboxDotlockRemove, MboxFcntlUnlock, MboxLock},
};

/// Failure causes of [`mbox_lock_release`].
#[derive(Clone, Debug)]
pub enum MboxLockReleaseError {
    /// A lock request failed.
    Fs(MboxFsError),
}

impl fmt::Display for MboxLockReleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxLockReleaseError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxFsError> for MboxLockReleaseError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// Releases the locks [`super::acquire::mbox_lock_acquire`] took, in
/// reverse order: the fcntl lock, then the dotlock.
///
/// The dotlock is released even when the fcntl lock failed to, the first
/// failure being returned, unless the host interrupted the release.
pub async fn mbox_lock_release<V>(io: Io<V>, lock: &MboxLock) -> Result<(), MboxLockReleaseError>
where
    V: Yields<MboxFcntlUnlock> + Yields<MboxDotlockRemove>,
{
    let mut result = Ok(());

    if lock.fcntl {
        let ask = lock.path.as_str().into();
        let unlocked = io.r#yield::<MboxFcntlUnlock, _, _>(ask, |reply| reply);

        if let Err(err) = unlocked.await {
            let err = MboxFsError::new(&lock.path, err);

            if interrupted(&err) {
                return Err(err.into());
            }

            result = Err(err);
        }
    }

    if lock.dotlock {
        let dotlock = MboxLock::dotlock_path(&lock.path);
        let ask = dotlock.as_str().into();
        let removed = io.r#yield::<MboxDotlockRemove, _, _>(ask, |reply| reply);
        let removed = removed.await.map_err(|err| MboxFsError::new(&dotlock, err));
        result = result.and(removed);
    }

    result?;
    debug!("mbox unlocked");
    Ok(())
}

#[cfg(test)]
mod tests {
    use io_free::fs::FsError;

    use crate::{
        coroutine::script::{Ask, IO, Reply, script},
        lock::{MboxLock, release::*},
        path::MboxFsPath,
    };

    fn release(
        dotlock: bool,
        fcntl: bool,
        steps: &[(Ask, Reply)],
    ) -> Result<(), MboxLockReleaseError> {
        let lock = MboxLock {
            path: MboxFsPath::new("inbox"),
            dotlock,
            fcntl,
        };
        script(mbox_lock_release(IO, &lock), steps)
    }

    #[test]
    fn releases_in_reverse_order() {
        let steps = [
            (Ask::FcntlUnlock("inbox".into()), Reply::Done),
            (Ask::DotlockRemove("inbox.lock".into()), Reply::Done),
        ];
        release(true, true, &steps).unwrap();
    }

    #[test]
    fn skips_locks_not_held() {
        release(false, false, &[]).unwrap();
        let steps = [(Ask::DotlockRemove("inbox.lock".into()), Reply::Done)];
        release(true, false, &steps).unwrap();
        let steps = [(Ask::FcntlUnlock("inbox".into()), Reply::Done)];
        release(false, true, &steps).unwrap();
    }

    #[test]
    fn a_failed_unlock_still_removes_the_dotlock() {
        let steps = [
            (
                Ask::FcntlUnlock("inbox".into()),
                Reply::Fail(FsError::PermissionDenied),
            ),
            (Ask::DotlockRemove("inbox.lock".into()), Reply::Done),
        ];
        let err = release(true, true, &steps).unwrap_err();
        let MboxLockReleaseError::Fs(err) = err;
        assert_eq!(err.path.as_str(), "inbox");

        let steps = [(
            Ask::FcntlUnlock("inbox".into()),
            Reply::Fail(FsError::Interrupted),
        )];
        assert!(release(true, true, &steps).is_err());
    }
}
