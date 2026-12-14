//! # mbox client error
//!
//! [`MboxClientError`], the error of every command, and the
//! questions a caller asks of it: a busy lock, a denied dotlock, an mbox
//! replaced or changing.

use core::{error::Error, fmt};

use alloc::string::String;

use crate::{
    entry::{
        append::MboxEntryAppendError, copy::MboxEntryCopyError, get::MboxEntryGetError,
        r#move::MboxEntryMoveError, update::MboxEntryUpdateError,
    },
    index::sync::MboxIndexSyncError,
    lock::acquire::MboxLockAcquireError,
    mbox::{
        create::MboxCreateError, delete::MboxDeleteError, list::MboxListError,
        rename::MboxRenameError,
    },
    path::MboxFsPath,
};

/// Failure causes returned by the [`MboxRun`] and [`MboxRunAsync`] commands.
///
/// [`MboxRun`]: crate::client::MboxRun
/// [`MboxRunAsync`]: crate::client::MboxRunAsync
#[derive(Debug)]
pub enum MboxClientError {
    /// The index sync coroutine failed.
    IndexSync(MboxIndexSyncError),
    /// The entry get coroutine failed.
    EntryGet(MboxEntryGetError),
    /// The entry append coroutine failed.
    EntryAppend(MboxEntryAppendError),
    /// The entry update coroutine failed.
    EntryUpdate(MboxEntryUpdateError),
    /// The entry copy coroutine failed.
    EntryCopy(MboxEntryCopyError),
    /// The entry move coroutine failed.
    EntryMove(MboxEntryMoveError),
    /// The mbox create coroutine failed.
    MboxCreate(MboxCreateError),
    /// The mbox delete coroutine failed.
    MboxDelete(MboxDeleteError),
    /// The mbox list coroutine failed.
    MboxList(MboxListError),
    /// The mbox rename coroutine failed.
    MboxRename(MboxRenameError),
    /// The name stands for no mbox below the root: it is empty, holds a
    /// NUL or a `.` or `..` segment, or names a dotlock or a summary.
    InvalidName(String),
    /// No message has this id.
    MessageNotFound(String),
}

impl MboxClientError {
    /// The coroutine error this one forwards, if any.
    fn inner(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::IndexSync(err) => Some(err),
            Self::EntryGet(err) => Some(err),
            Self::EntryAppend(err) => Some(err),
            Self::EntryUpdate(err) => Some(err),
            Self::EntryCopy(err) => Some(err),
            Self::EntryMove(err) => Some(err),
            Self::MboxCreate(err) => Some(err),
            Self::MboxDelete(err) => Some(err),
            Self::MboxList(err) => Some(err),
            Self::MboxRename(err) => Some(err),
            Self::InvalidName(_) | Self::MessageNotFound(_) => None,
        }
    }

    /// The lock error a write failed with, whichever write it was.
    fn lock(&self) -> Option<&MboxLockAcquireError> {
        match self {
            Self::EntryAppend(err) => err.lock(),
            Self::EntryUpdate(err) => err.lock(),
            Self::EntryCopy(err) => err.lock(),
            Self::EntryMove(err) => err.lock(),
            Self::MboxDelete(err) => err.lock(),
            _ => None,
        }
    }

    /// The lock another process held past the timeout, whichever write
    /// wanted it, so a caller can tell a busy mbox, worth a retry, from
    /// any other failure.
    pub fn lock_busy(&self) -> Option<&MboxLockAcquireError> {
        let lock = self.lock()?;

        match lock {
            MboxLockAcquireError::DotlockBusy(_) | MboxLockAcquireError::FcntlBusy(_) => Some(lock),
            _ => None,
        }
    }

    /// The dotlock a write could not create for lack of permission, as in
    /// a spool directory the user cannot write to, so a caller can tell to
    /// skip dotlocking.
    pub fn dotlock_denied(&self) -> Option<&MboxFsPath> {
        match self.lock()? {
            MboxLockAcquireError::DotlockDenied(path) => Some(path),
            _ => None,
        }
    }

    /// The mbox another program replaced behind the locks of a write,
    /// whichever write it was, so a caller can tell a write to retry.
    pub fn mbox_replaced(&self) -> Option<&MboxFsPath> {
        match self {
            Self::EntryAppend(err) => err.mbox_replaced(),
            Self::EntryUpdate(err) => err.mbox_replaced(),
            Self::EntryCopy(err) => err.mbox_replaced(),
            Self::EntryMove(err) => err.mbox_replaced(),
            Self::IndexSync(_)
            | Self::EntryGet(_)
            | Self::MboxCreate(_)
            | Self::MboxDelete(_)
            | Self::MboxList(_)
            | Self::MboxRename(_)
            | Self::InvalidName(_)
            | Self::MessageNotFound(_) => None,
        }
    }

    /// The mbox another program kept changing under an index sync,
    /// whichever coroutine synced it, so a caller can tell to retry later.
    pub fn mbox_changing(&self) -> Option<&MboxFsPath> {
        match self {
            Self::IndexSync(err) => err.mbox_changing(),
            Self::EntryUpdate(err) => err.mbox_changing(),
            Self::EntryMove(err) => err.mbox_changing(),
            Self::EntryGet(_)
            | Self::EntryAppend(_)
            | Self::EntryCopy(_)
            | Self::MboxCreate(_)
            | Self::MboxDelete(_)
            | Self::MboxList(_)
            | Self::MboxRename(_)
            | Self::InvalidName(_)
            | Self::MessageNotFound(_) => None,
        }
    }
}

impl fmt::Display for MboxClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(
                f,
                "Mbox name {name:?} is invalid: empty, holding a NUL or a `.` or `..` segment, or named like a `.lock` or `.msf` side file"
            ),
            Self::MessageNotFound(id) => write!(f, "Mbox message {id} not found"),
            _ => match self.inner() {
                Some(err) => fmt::Display::fmt(err, f),
                None => Ok(()),
            },
        }
    }
}

impl Error for MboxClientError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.inner().and_then(Error::source)
    }
}

impl From<MboxIndexSyncError> for MboxClientError {
    fn from(err: MboxIndexSyncError) -> Self {
        Self::IndexSync(err)
    }
}

impl From<MboxEntryGetError> for MboxClientError {
    fn from(err: MboxEntryGetError) -> Self {
        Self::EntryGet(err)
    }
}

impl From<MboxEntryAppendError> for MboxClientError {
    fn from(err: MboxEntryAppendError) -> Self {
        Self::EntryAppend(err)
    }
}

impl From<MboxEntryUpdateError> for MboxClientError {
    fn from(err: MboxEntryUpdateError) -> Self {
        Self::EntryUpdate(err)
    }
}

impl From<MboxEntryCopyError> for MboxClientError {
    fn from(err: MboxEntryCopyError) -> Self {
        Self::EntryCopy(err)
    }
}

impl From<MboxEntryMoveError> for MboxClientError {
    fn from(err: MboxEntryMoveError) -> Self {
        Self::EntryMove(err)
    }
}

impl From<MboxCreateError> for MboxClientError {
    fn from(err: MboxCreateError) -> Self {
        Self::MboxCreate(err)
    }
}

impl From<MboxDeleteError> for MboxClientError {
    fn from(err: MboxDeleteError) -> Self {
        Self::MboxDelete(err)
    }
}

impl From<MboxListError> for MboxClientError {
    fn from(err: MboxListError) -> Self {
        Self::MboxList(err)
    }
}

impl From<MboxRenameError> for MboxClientError {
    fn from(err: MboxRenameError) -> Self {
        Self::MboxRename(err)
    }
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use crate::{
        client::error::MboxClientError,
        entry::{
            append::MboxEntryAppendError, copy::MboxEntryCopyError, r#move::MboxEntryMoveError,
            update::MboxEntryUpdateError,
        },
        index::sync::MboxIndexSyncError,
        lock::acquire::MboxLockAcquireError,
        mbox::delete::MboxDeleteError,
        path::MboxFsPath,
    };

    #[test]
    fn a_busy_lock_is_found_under_any_write() {
        let busy = MboxLockAcquireError::FcntlBusy(MboxFsPath::new("a"));
        let append = MboxEntryAppendError::Lock(busy.clone());
        let update = MboxEntryUpdateError::Interrupted {
            source: Box::new(MboxEntryUpdateError::Lock(busy.clone())),
            temp: MboxFsPath::new("t"),
            path: MboxFsPath::new("a"),
            offset: 0,
        };
        let errs = [
            MboxClientError::EntryAppend(append.clone()),
            MboxClientError::EntryMove(MboxEntryMoveError::Copy(MboxEntryCopyError::Append(
                append,
            ))),
            MboxClientError::EntryMove(MboxEntryMoveError::Update(update)),
            MboxClientError::MboxDelete(MboxDeleteError::Lock(busy)),
        ];
        for err in errs {
            assert!(err.lock_busy().is_some(), "{err}");
            assert!(err.dotlock_denied().is_none(), "{err}");
        }

        let denied = MboxLockAcquireError::DotlockDenied(MboxFsPath::new("a.lock"));
        let err = MboxClientError::EntryAppend(MboxEntryAppendError::Lock(denied));
        assert!(err.lock_busy().is_none());
        assert_eq!(err.dotlock_denied().map(MboxFsPath::as_str), Some("a.lock"));
        assert!(
            MboxClientError::MessageNotFound("x".into())
                .lock_busy()
                .is_none()
        );
    }

    /// Every write that found its mbox replaced names it through
    /// `mbox_replaced`, whichever coroutine ran it; a rewrite stopped
    /// during its copy back does not, its temporary file being to recover
    /// first.
    #[test]
    fn a_replaced_mbox_is_found_under_any_write() {
        let src = MboxFsPath::new("src");
        let dst = MboxFsPath::new("dst");
        let appended = || MboxEntryAppendError::Replaced(dst.clone());
        let updated = || MboxEntryUpdateError::Replaced(src.clone());

        let errs = [
            (MboxClientError::EntryAppend(appended()), &dst),
            (
                MboxClientError::EntryCopy(MboxEntryCopyError::Append(appended())),
                &dst,
            ),
            (MboxClientError::EntryUpdate(updated()), &src),
            (
                MboxClientError::EntryMove(MboxEntryMoveError::Copy(MboxEntryCopyError::Append(
                    appended(),
                ))),
                &dst,
            ),
            (
                MboxClientError::EntryMove(MboxEntryMoveError::Update(updated())),
                &src,
            ),
        ];
        for (err, path) in errs {
            assert_eq!(err.mbox_replaced(), Some(path), "{err}");
            assert!(err.mbox_changing().is_none(), "{err}");
        }

        let update = MboxEntryUpdateError::Interrupted {
            source: Box::new(updated()),
            temp: MboxFsPath::new("t"),
            path: src.clone(),
            offset: 0,
        };
        let MboxEntryUpdateError::Interrupted { source, .. } = &update else {
            unreachable!();
        };
        assert!(source.mbox_replaced().is_some());
        assert!(
            MboxClientError::EntryUpdate(update)
                .mbox_replaced()
                .is_none()
        );
    }

    /// Every sync that gave up on an mbox changing under its scan names it
    /// through `mbox_changing`, whichever coroutine ran it; a sync failing
    /// otherwise does not.
    #[test]
    fn a_changing_mbox_is_found_under_any_sync() {
        let src = MboxFsPath::new("src");
        let changing = || MboxIndexSyncError::Changing(src.clone());

        let errs = [
            MboxClientError::IndexSync(changing()),
            MboxClientError::EntryUpdate(MboxEntryUpdateError::Sync(changing())),
            MboxClientError::EntryMove(MboxEntryMoveError::Update(MboxEntryUpdateError::Sync(
                changing(),
            ))),
        ];
        for err in errs {
            assert_eq!(err.mbox_changing(), Some(&src), "{err}");
            assert!(err.mbox_replaced().is_none(), "{err}");
        }

        let missing = MboxIndexSyncError::NotFound(MboxFsPath::new("missing"));
        assert!(
            MboxClientError::IndexSync(missing)
                .mbox_changing()
                .is_none()
        );
    }
}
