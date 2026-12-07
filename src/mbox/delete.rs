//! # Mbox delete
//!
//! I/O-free coroutine deleting an mbox file, under lock so no delivery
//! lands in it while it goes. The Thunderbird summary beside it goes too.

use core::{error::Error, fmt, time::Duration};

use io_free::io::Io;
use log::debug;

use crate::{
    coroutine::{MboxFsError, MboxWallClock, MboxWriteIo, file_meta, file_remove},
    lock::{
        MboxLockOptions,
        acquire::{MboxLockAcquireError, lock_acquire},
        mbox_lock_release_after,
        release::MboxLockReleaseError,
    },
    path::MboxFsPath,
    store::MSF,
};

/// Failure causes of [`mbox_delete`].
#[derive(Clone, Debug)]
pub enum MboxDeleteError {
    /// The mbox does not exist.
    NotFound(MboxFsPath),
    /// The locks could not be taken.
    Lock(MboxLockAcquireError),
    /// The locks could not be released.
    Unlock(MboxLockReleaseError),
    /// A filesystem request failed.
    Fs(MboxFsError),
}

impl MboxDeleteError {
    /// The lock error this delete failed with, if any.
    pub fn lock(&self) -> Option<&MboxLockAcquireError> {
        match self {
            Self::Lock(err) => Some(err),
            _ => None,
        }
    }
}

impl fmt::Display for MboxDeleteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "Mbox delete failed: {path} not found"),
            Self::Lock(err) => fmt::Display::fmt(err, f),
            Self::Unlock(err) => fmt::Display::fmt(err, f),
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxDeleteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotFound(_) => None,
            Self::Lock(err) => err.source(),
            Self::Unlock(err) => err.source(),
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxLockAcquireError> for MboxDeleteError {
    fn from(err: MboxLockAcquireError) -> Self {
        Self::Lock(err)
    }
}

impl From<MboxLockReleaseError> for MboxDeleteError {
    fn from(err: MboxLockReleaseError) -> Self {
        Self::Unlock(err)
    }
}

impl From<MboxFsError> for MboxDeleteError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// Deletes the mbox file at `path`, under the locks of `opts`.
///
/// `now` is the wall clock, the time since the Unix epoch, which a busy
/// dotlock's age is judged against.
pub async fn mbox_delete<V: MboxWriteIo>(
    io: Io<V>,
    path: &MboxFsPath,
    opts: &MboxLockOptions,
    now: Duration,
) -> Result<(), MboxDeleteError> {
    let mut clock = MboxWallClock::start(io, now, opts).await;

    if file_meta(io, path).await?.is_none() {
        return Err(MboxDeleteError::NotFound(path.clone()));
    }

    let lock = lock_acquire(io, path, opts, &mut clock).await?;
    let result = delete(io, path).await;
    mbox_lock_release_after(io, &lock, result).await
}

/// Deletes under lock.
async fn delete<V: MboxWriteIo>(io: Io<V>, path: &MboxFsPath) -> Result<(), MboxDeleteError> {
    if file_meta(io, path).await?.is_none() {
        return Err(MboxDeleteError::NotFound(path.clone()));
    }

    file_remove(io, path).await?;
    debug!("mbox deleted");
    file_remove(io, &path.with_suffix(MSF)).await?;
    Ok(())
}
