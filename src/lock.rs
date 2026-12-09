//! # Lock
//!
//! The two locks an mbox writer holds, taken and released in the order
//! MTAs and MUAs agree on: first the dotlock (the file `<mbox>.lock`,
//! created exclusively), then an fcntl write lock on the mbox itself.
//! A dotlock older than [`MboxLockOptions::stale_secs`] is taken as
//! left behind by a crashed writer and broken. So a writer refreshes its
//! dotlock while a long rewrite runs, and a release leaves alone a
//! dotlock another writer replaced.
//!
//! The locks are this crate's own requests, not io-free's filesystem
//! group: what a dotlock holds (the pid of the process), how a writer
//! tells its own dotlock from another's, and which fcntl lock conflicts
//! with an MTA's are mbox matters. They form a group of their own,
//! [`MboxLocks`], routed to the filesystem slot of a catalogue: the fcntl
//! lock is taken on the descriptor the filesystem module holds, so one
//! module answers [`MboxFs`], both groups. The `std` feature's
//! [`host::MboxLockHost`] is that module; a vocabulary of its own embeds
//! the group as `Locks(group io_mbox::mbox_locks_group)`.
//!
//! [`acquire`] takes both and [`release`] drops them. The write
//! coroutines of [`crate::entry`] and [`crate::mbox`] run them around
//! their own steps, so a caller never writes unlocked by mistake.
//!
//! Refs: <https://doc.dovecot.org/admin_manual/mbox/mbox_locking/>

pub mod acquire;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod host;
pub mod release;

use core::{error::Error, future::Future};

use alloc::string::String;

use io_free::{
    buffer::HostBuffers,
    forward::{self, Forward},
    fs::{FsError, FsFallible},
    io::Io,
    pump::Answer,
    slot::{self, Route},
    vocab,
    vocab::{Request, Yields},
};

use crate::{
    coroutine::{MboxFsError, MboxReadTick, interrupted},
    path::MboxFsPath,
    store::LOCK,
};

/// Default time to wait for a lock.
pub(crate) const TIMEOUT_SECS: u64 = 10;

/// Default age after which a dotlock is broken.
pub(crate) const STALE_SECS: u64 = 300;

/// Delay between two attempts at a busy lock, in milliseconds.
pub(crate) const RETRY_MS: u64 = 100;

/// Reads a writer does between two refreshes of its dotlock: 16 MiB at
/// the default read size.
pub(crate) const REFRESH_READS: u32 = 256;

/// Which locks to take, and how long to wait for them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxLockOptions {
    /// Do not take the dotlock, for a spool directory the user cannot
    /// write to. Other writers then rely on fcntl alone.
    pub skip_dotlock: bool,
    /// Do not take the fcntl lock.
    pub skip_fcntl: bool,
    /// Seconds to wait for a busy lock, 10 when unset.
    pub timeout_secs: Option<u64>,
    /// Age in seconds after which a dotlock is broken, 300 when unset.
    pub stale_secs: Option<u64>,
}

/// The locks held on an mbox file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxLock {
    /// The locked mbox.
    pub path: MboxFsPath,
    /// Whether the dotlock is held.
    pub dotlock: bool,
    /// Whether the fcntl lock is held.
    pub fcntl: bool,
}

impl MboxLock {
    /// Path of the dotlock of `path`.
    pub fn dotlock_path(path: &MboxFsPath) -> MboxFsPath {
        path.with_suffix(LOCK)
    }
}

/// Creates the dotlock at the path exclusively (`O_CREAT | O_EXCL`),
/// writing the pid of the process into it; replies `false` when a file is
/// there already, another writer's.
///
/// The host remembers the dotlocks it created, by what they are (inode)
/// and what they hold (the pid), so that it refreshes or removes one only
/// while it still is its own. A dotlock the host may not create (a spool
/// directory the user cannot write to) is
/// [`FsError::PermissionDenied`].
pub enum MboxDotlockCreate {}

impl Request for MboxDotlockCreate {
    type Params = String;
    type Output<'a> = Result<bool, FsError>;
}

/// Marks the dotlock at the path, which the host created, as still in use
/// (its modification time set to now), so no other writer takes it for
/// stale.
///
/// A dotlock another writer replaced since is left alone, and answered
/// done.
pub enum MboxDotlockRefresh {}

impl Request for MboxDotlockRefresh {
    type Params = String;
    type Output<'a> = Result<(), FsError>;
}

/// Removes the dotlock at the path, which the host created.
///
/// A dotlock another writer replaced since is left in place, and one
/// already gone is no failure: both are answered done. A dotlock created
/// in an earlier run is known by the pid it holds.
pub enum MboxDotlockRemove {}

impl Request for MboxDotlockRemove {
    type Params = String;
    type Output<'a> = Result<(), FsError>;
}

/// Tries to take an exclusive fcntl write lock on the whole mbox at the
/// path, without blocking; replies `false` when another process holds a
/// conflicting lock.
///
/// The lock is held until [`MboxFcntlUnlock`], or until the host closes
/// the file it locked. Every request on the mbox meanwhile goes through
/// that very file: a classic POSIX lock is released when the process
/// closes any descriptor of it.
pub enum MboxFcntlLock {}

impl Request for MboxFcntlLock {
    type Params = String;
    type Output<'a> = Result<bool, FsError>;
}

/// Releases the fcntl lock taken on the mbox at the path; a lock already
/// gone (its file removed) is no failure.
pub enum MboxFcntlUnlock {}

impl Request for MboxFcntlUnlock {
    type Params = String;
    type Output<'a> = Result<(), FsError>;
}

/// Drops every lock the host still holds for the writes it answered:
/// removes the dotlocks it created that still are its own, and closes
/// the files it locked, which drops their fcntl locks.
///
/// What a run that failed or was interrupted left behind: a coroutine
/// interrupted, or whose release failed, leaves its locks. The commands of
/// [`crate::client`] ask it after a failed write; never while another
/// write of the host still runs.
pub enum MboxLocksAbort {}

impl Request for MboxLocksAbort {
    type Params = ();
    type Output<'a> = ();
}

/// The reply owns its data: a layer passes the request one level down as
/// is.
impl Forward for MboxLocksAbort {
    fn forward<V, W, B>(io: Io<V>, ask: (), answer: Answer<'_, W, B>) -> impl Future<Output = ()>
    where
        V: Yields<Self>,
        W: Yields<Self>,
        B: HostBuffers,
    {
        forward::owned::<Self, _, _, _, _>(io, ask, answer)
    }
}

macro_rules! mbox_lock_requests {
    ($($q:ty),* $(,)?) => {
        $(
            impl FsFallible for $q {
                fn fail<'a>(err: FsError) -> Self::Output<'a> {
                    Err(err)
                }
            }

            /// The reply owns its data: a layer passes the request one
            /// level down as is.
            impl Forward for $q {
                fn forward<V, W, B>(
                    io: Io<V>,
                    ask: Self::Params,
                    answer: Answer<'_, W, B>,
                ) -> impl Future<Output = ()>
                where
                    V: Yields<Self>,
                    W: Yields<Self>,
                    B: HostBuffers,
                {
                    forward::owned::<Self, _, _, _, _>(io, ask, answer)
                }
            }
        )*
    };
}

mbox_lock_requests!(
    MboxDotlockCreate,
    MboxDotlockRefresh,
    MboxDotlockRemove,
    MboxFcntlLock,
    MboxFcntlUnlock,
);

vocab! {
    MboxLocks, MboxLocksYield, MboxLocksOutput {
        DotlockCreate(MboxDotlockCreate),
        DotlockRefresh(MboxDotlockRefresh),
        DotlockRemove(MboxDotlockRemove),
        FcntlLock(MboxFcntlLock),
        FcntlUnlock(MboxFcntlUnlock),
        Abort(MboxLocksAbort),
    }
}

vocab! {
    MboxFs, MboxFsYield, MboxFsOutput {
        Fs(group io_free::fs_group),
        Locks(group crate::mbox_locks_group),
    }
}

/// Routes the lock requests to the filesystem slot of a catalogue: the
/// fcntl lock is taken on the descriptor the filesystem module holds, so
/// one module answers both groups ([`MboxFs`]).
macro_rules! route_fs {
    ($($q:ty),* $(,)?) => {
        $(
            impl Route for $q {
                type Slot = slot::Fs;
            }
        )*
    };
}

route_fs!(
    MboxDotlockCreate,
    MboxDotlockRefresh,
    MboxDotlockRemove,
    MboxFcntlLock,
    MboxFcntlUnlock,
    MboxLocksAbort,
);

/// The [`MboxLocks`] group of requests, for a vocabulary entry.
///
/// Embedded by an entry written `Locks(group io_mbox::mbox_locks_group)`;
/// the vocabulary's crate names io-free `io_free`.
#[macro_export]
macro_rules! mbox_locks_group {
    (@yield) => { $crate::lock::MboxLocksYield };
    (@output $a:lifetime) => { $crate::lock::MboxLocksOutput<$a> };
    (@embed $($args:tt)*) => {
        ::io_free::vocab!(@embed $crate::lock::MboxLocks, [
            $crate::lock::MboxDotlockCreate,
            $crate::lock::MboxDotlockRefresh,
            $crate::lock::MboxDotlockRemove,
            $crate::lock::MboxFcntlLock,
            $crate::lock::MboxFcntlUnlock,
            $crate::lock::MboxLocksAbort,
        ], $($args)*);
    };
}

/// Refreshes the dotlock a long run holds every [`REFRESH_READS`] reads,
/// so no other writer takes it for stale.
pub(crate) struct MboxDotlockTick {
    /// The dotlock to refresh, none when the run holds no dotlock.
    dotlock: Option<MboxFsPath>,
    /// Reads done since the dotlock was taken or last refreshed.
    reads: u32,
}

impl MboxDotlockTick {
    /// Refreshes the dotlock of `lock` when it holds one.
    pub(crate) fn new(lock: &MboxLock) -> Self {
        Self {
            dotlock: lock.dotlock.then(|| MboxLock::dotlock_path(&lock.path)),
            reads: 0,
        }
    }
}

impl<V: Yields<MboxDotlockRefresh>> MboxReadTick<V> for MboxDotlockTick {
    async fn tick(&mut self, io: Io<V>) -> Result<(), MboxFsError> {
        let Some(dotlock) = &self.dotlock else {
            return Ok(());
        };

        self.reads += 1;

        if self.reads < REFRESH_READS {
            return Ok(());
        }

        self.reads = 0;
        let ask = dotlock.as_str().into();
        let reply = io.r#yield::<MboxDotlockRefresh, _, _>(ask, |reply| reply);
        reply.await.map_err(|err| MboxFsError::new(dotlock, err))
    }
}

/// Releases `lock` once a write ended with `result`, then gives that
/// result back.
///
/// A write the host interrupted asks nothing more: its locks are the
/// host's to clean up. A failed write keeps its own error over a failed
/// release, the release failing only a write that succeeded.
pub(crate) async fn mbox_lock_release_after<V, T, E>(
    io: Io<V>,
    lock: &MboxLock,
    result: Result<T, E>,
) -> Result<T, E>
where
    V: Yields<MboxFcntlUnlock> + Yields<MboxDotlockRemove>,
    E: Error + From<release::MboxLockReleaseError> + 'static,
{
    if let Err(err) = &result
        && interrupted(err)
    {
        return result;
    }

    let released = release::mbox_lock_release(io, lock).await;

    match (result, released) {
        (Ok(output), Ok(())) => Ok(output),
        (Ok(_), Err(err)) => Err(err.into()),
        (Err(err), _) => Err(err),
    }
}
