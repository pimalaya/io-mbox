//! # Lock host
//!
//! [`MboxLockHost`], the blocking filesystem module of a catalogue running
//! io-mbox: io-fs-std's [`FsHostStd`] answering io-fs's filesystem
//! group, beside the answers to the lock requests of [`crate::lock`].
//!
//! The lock requests route to the filesystem slot ([`MboxFs`]): the fcntl
//! lock is taken on the descriptor [`FsHostStd::hold`] gives, so every
//! request on the mbox goes through that very descriptor while it is
//! locked, and released by closing it ([`FsHostStd::release`]): closing
//! any descriptor drops a classic POSIX lock, whatever its kind. One
//! module so holds both. An application names it in its catalogue in
//! place of io-fs-std's own filesystem module:
//!
//! ```rust,ignore
//! use io_free::app;
//!
//! app! {
//!     fs: io_mbox::lock::host;
//!     time: io_time_std;
//! }
//! ```
//!
//! A dotlock holds the pid of the process, and is only refreshed or
//! removed while it still is the file this host created, by its inode and
//! what it holds: another writer may have broken and replaced it.
//!
//! The fcntl lock is an open file description lock (`F_OFD_SETLK`) on
//! Linux, which conflicts with the classic POSIX locks MTAs take, and a
//! classic `F_SETLK` on other Unix systems. On Windows the fcntl lock is
//! a no-op and the dotlock does the work.

use core::mem;

use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
    vec::Vec,
};

#[cfg(unix)]
use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    process,
    time::SystemTime,
};

use io_free::{
    app::{self, Serve},
    buffer::HostBuffers,
    pump::Answer,
    vocab::Yields,
};
use io_fs::{Fs, FsError, FsIo, FsSlot};
use io_fs_std::FsHostStd;
use log::{trace, warn};

use crate::lock::{
    MboxDotlockCreate, MboxDotlockRefresh, MboxDotlockRemove, MboxFcntlLock, MboxFcntlUnlock,
    MboxFs, MboxFsYield, MboxLocksAbort, MboxLocksYield,
};

/// Answers the filesystem and lock requests of mbox coroutines, and
/// cleans up after a failed run.
#[derive(Debug, Default)]
pub struct MboxLockHost {
    /// The filesystem module, holding the files locked with fcntl.
    pub fs: FsHostStd,
    /// Dotlocks created and not yet removed, by path.
    dotlocks: BTreeMap<String, MboxDotlock>,
    /// Mboxes locked with fcntl and not yet unlocked.
    locked: Vec<MboxLocked>,
}

impl MboxLockHost {
    /// Creates a host holding no lock.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates the dotlock at `path` exclusively, writing the pid of the
    /// process into it; `false` when a file is there already.
    pub fn dotlock_create(&mut self, path: &str) -> Result<bool, FsError> {
        let created = OpenOptions::new().write(true).create_new(true).open(path);

        let created = match created {
            Ok(mut file) => {
                let pid = process::id().to_string();
                let written = file.write_all(pid.as_bytes()).is_ok();
                let inode = file.metadata().map(|meta| inode(&meta));
                let dotlock = MboxDotlock {
                    inode: inode.ok(),
                    content: if written { pid } else { String::new() },
                };
                self.dotlocks.insert(path.to_string(), dotlock);
                true
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => false,
            Err(err) => return Err(fs_error(err)),
        };

        trace!("create dotlock {path}: {created}");
        Ok(created)
    }

    /// Sets the modification time of the dotlock at `path` to now, while
    /// it still is the one this host created.
    ///
    /// A refresh that fails, or a dotlock another writer replaced, is
    /// logged and answered done: the write goes on, its dotlock as fresh
    /// as it could be.
    pub fn dotlock_refresh(&self, path: &str) -> Result<(), FsError> {
        match self.dotlocks.get(path) {
            Some(dotlock) if dotlock.is_at(path) => {
                let file = OpenOptions::new().write(true).open(path);
                let refreshed = file.and_then(|file| file.set_modified(SystemTime::now()));
                trace!("refresh dotlock {path}: {refreshed:?}");
            }
            _ => warn!("dotlock {path} was replaced by another writer"),
        }

        Ok(())
    }

    /// Removes the dotlock at `path`, unless another writer replaced it; a
    /// dotlock already gone is no failure.
    ///
    /// A dotlock this host did not create, taken in an earlier run of the
    /// process, is known by the pid it holds.
    pub fn dotlock_remove(&mut self, path: &str) -> Result<(), FsError> {
        let dotlock = self.dotlocks.remove(path).unwrap_or_else(|| MboxDotlock {
            inode: None,
            content: process::id().to_string(),
        });

        if !dotlock.is_at(path) {
            warn!("dotlock {path} was replaced by another writer, left in place");
            return Ok(());
        }

        trace!("remove dotlock {path}");

        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(fs_error(err)),
        }
    }

    /// Tries to take a whole-file write lock on the mbox at `path`, held
    /// open in [`Self::fs`], without blocking; `false` when another process
    /// holds a conflicting one, the file then closed again.
    ///
    /// A file this host locked already, at `path` or at any other path
    /// leading to it, is answered `false` as well, its file left held: on
    /// the descriptor [`FsHostStd::hold`] gives again, the lock would succeed
    /// and the first unlock would drop both, so two coroutines on one host
    /// never share a lock. Outside Unix, where the lock is a no-op, only
    /// `path` itself is told apart.
    pub fn fcntl_lock(&mut self, path: &str) -> Result<bool, FsError> {
        if held(&self.locked, path, None) {
            trace!("fcntl lock {path}: locked by this host already");
            return Ok(false);
        }

        let file = self.fs.hold(path)?;
        let id = file_id(file);

        if held(&self.locked, path, id) {
            trace!("fcntl lock {path}: locked by this host already");
            return Ok(false);
        }

        let locked = fcntl_lock(file);
        trace!("fcntl lock {path}: {locked:?}");

        match locked {
            Ok(true) => {
                let path = path.to_string();
                self.locked.push(MboxLocked { path, id });
                Ok(true)
            }
            Ok(false) => {
                self.fs.release(path);
                Ok(false)
            }
            Err(err) => {
                self.fs.release(path);
                Err(fs_error(err))
            }
        }
    }

    /// Releases the fcntl lock taken on the mbox at `path`, closing the
    /// file [`Self::fs`] held for it; a file removed since, and closed then,
    /// is no failure.
    pub fn fcntl_unlock(&mut self, path: &str) -> Result<(), FsError> {
        trace!("fcntl unlock {path}");

        if let Some(i) = self.locked.iter().position(|locked| locked.path == path) {
            self.locked.swap_remove(i);
            self.fs.release(path);
        }

        Ok(())
    }

    /// Answers one request of the lock group with the method matching it,
    /// the fcntl lock held open in [`Self::fs`].
    pub fn answer<V, B>(&mut self, ask: MboxLocksYield, answer: Answer<'_, V, B>)
    where
        V: Yields<MboxDotlockCreate>
            + Yields<MboxDotlockRefresh>
            + Yields<MboxDotlockRemove>
            + Yields<MboxFcntlLock>
            + Yields<MboxFcntlUnlock>
            + Yields<MboxLocksAbort>,
        B: HostBuffers,
    {
        match ask {
            MboxLocksYield::DotlockCreate(path) => {
                let reply = self.dotlock_create(&path);
                answer.reply(<V as Yields<MboxDotlockCreate>>::reply(reply));
            }
            MboxLocksYield::DotlockRefresh(path) => {
                let reply = self.dotlock_refresh(&path);
                answer.reply(<V as Yields<MboxDotlockRefresh>>::reply(reply));
            }
            MboxLocksYield::DotlockRemove(path) => {
                let reply = self.dotlock_remove(&path);
                answer.reply(<V as Yields<MboxDotlockRemove>>::reply(reply));
            }
            MboxLocksYield::FcntlLock(path) => {
                let reply = self.fcntl_lock(&path);
                answer.reply(<V as Yields<MboxFcntlLock>>::reply(reply));
            }
            MboxLocksYield::FcntlUnlock(path) => {
                let reply = self.fcntl_unlock(&path);
                answer.reply(<V as Yields<MboxFcntlUnlock>>::reply(reply));
            }
            MboxLocksYield::Abort(()) => {
                self.abort();
                answer.reply(<V as Yields<MboxLocksAbort>>::reply(()));
            }
        }
    }

    /// Cleans up after a run that failed or that the host interrupted:
    /// removes the dotlocks it created that still are its own, and closes
    /// the files it locked, which drops their fcntl locks.
    ///
    /// It knows the locks only, never the temporary file of a rewrite the
    /// host interrupted, which the error names ([`TempLeft`],
    /// [`Interrupted`]): the host removes that file, or recovers the mbox
    /// from it.
    ///
    /// It cleans up every lock the host holds, whichever coroutine took it:
    /// a host answering several coroutines at once aborts once none of them
    /// still writes. A host answers one writer per mbox at a time, a second
    /// lock of a file it locked already answered busy
    /// ([`Self::fcntl_lock`]).
    ///
    /// [`TempLeft`]: crate::entry::update::MboxEntryUpdateError::TempLeft
    /// [`Interrupted`]: crate::entry::update::MboxEntryUpdateError::Interrupted
    pub fn abort(&mut self) {
        for (path, dotlock) in mem::take(&mut self.dotlocks) {
            if dotlock.is_at(&path) {
                trace!("remove dotlock {path} left behind");
                let _ = fs::remove_file(&path);
            }
        }

        for locked in mem::take(&mut self.locked) {
            self.fs.release(&locked.path);
        }
    }
}

/// Built from nothing, holding no file and no lock.
impl app::Module<'_> for MboxLockHost {
    type Vocab = MboxFs;
    type View = ();

    fn new((): ()) -> Self {
        Self::default()
    }
}

/// Serves io-fs's filesystem group with [`Self::fs`], and the lock group.
impl<V> Serve<MboxFs, V> for MboxLockHost
where
    V: FsIo
        + Yields<MboxDotlockCreate>
        + Yields<MboxDotlockRefresh>
        + Yields<MboxDotlockRemove>
        + Yields<MboxFcntlLock>
        + Yields<MboxFcntlUnlock>
        + Yields<MboxLocksAbort>,
{
    fn serve<B: HostBuffers>(&mut self, ask: MboxFsYield, answer: Answer<'_, V, B>) {
        match ask {
            MboxFsYield::Fs(ask) => Serve::<Fs, V>::serve(&mut self.fs, ask, answer),
            MboxFsYield::Locks(ask) => self.answer(ask, answer),
        }
    }
}

/// The module `app!` reads.
pub type Module<'a> = MboxLockHost;

/// Its slot.
pub type Slot = FsSlot;

/// An mbox this host locked with fcntl.
#[derive(Debug)]
struct MboxLocked {
    /// The path it was locked at.
    path: String,
    /// What the locked file is, its device and inode, where the platform
    /// tells.
    id: Option<(u64, u64)>,
}

/// A dotlock as this host created it.
#[derive(Debug)]
struct MboxDotlock {
    /// Inode of the file, when known.
    inode: Option<u64>,
    /// What the file holds: the pid, or nothing when writing it failed.
    content: String,
}

impl MboxDotlock {
    /// Whether the file at `path` still is this dotlock, another writer
    /// not having broken and replaced it.
    fn is_at(&self, path: &str) -> bool {
        let inode = fs::metadata(path).map(|meta| inode(&meta));
        let content = fs::read_to_string(path);
        self.owns(inode.ok(), content.ok().as_deref())
    }

    /// Whether a file of `inode` holding `content`, each `None` when it
    /// could not be read, is this dotlock: its inode when known, and what
    /// it holds.
    fn owns(&self, inode: Option<u64>, content: Option<&str>) -> bool {
        let same_file = inode.is_some_and(|inode| self.inode.is_none_or(|own| own == inode));
        same_file && content.is_some_and(|content| content == self.content)
    }
}

/// Whether this host locked the mbox at `path` already, or the file `id`
/// names when given: a second lock of it is answered busy.
fn held(locked: &[MboxLocked], path: &str, id: Option<(u64, u64)>) -> bool {
    locked
        .iter()
        .any(|locked| locked.path == path || (id.is_some() && locked.id == id))
}

/// The group's error for `err`, its kind told apart where the group names
/// it, kept whole otherwise.
fn fs_error(err: io::Error) -> FsError {
    match err.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => FsError::NotFound,
        io::ErrorKind::AlreadyExists => FsError::AlreadyExists,
        io::ErrorKind::PermissionDenied => FsError::PermissionDenied,
        _ => FsError::failed(err),
    }
}

/// What the open file `file` is, its device and inode.
#[cfg(unix)]
fn file_id(file: &File) -> Option<(u64, u64)> {
    let meta = file.metadata().ok()?;
    Some((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_id(_file: &File) -> Option<(u64, u64)> {
    None
}

#[cfg(unix)]
fn inode(meta: &fs::Metadata) -> u64 {
    meta.ino()
}

#[cfg(not(unix))]
fn inode(_meta: &fs::Metadata) -> u64 {
    0
}

/// Takes a whole-file write lock without blocking, returning `false` when
/// another process holds a conflicting one.
#[cfg(unix)]
fn fcntl_lock(file: &File) -> io::Result<bool> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const SETLK: libc::c_int = libc::F_OFD_SETLK;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const SETLK: libc::c_int = libc::F_SETLK;

    // SAFETY: flock is plain data, zeroed is a valid value.
    let mut flock: libc::flock = unsafe { mem::zeroed() };
    flock.l_type = libc::F_WRLCK as _;
    flock.l_whence = libc::SEEK_SET as _;

    // SAFETY: the descriptor stays open, flock is a valid initialised struct.
    let ret = unsafe { libc::fcntl(file.as_raw_fd(), SETLK, &mut flock) };

    if ret == 0 {
        return Ok(true);
    }

    let err = io::Error::last_os_error();

    match err.raw_os_error() {
        Some(libc::EAGAIN) | Some(libc::EACCES) => Ok(false),
        _ => Err(err),
    }
}

#[cfg(not(unix))]
fn fcntl_lock(_file: &File) -> io::Result<bool> {
    Ok(true)
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use crate::lock::host::{MboxDotlock, MboxLocked, held};

    #[test]
    fn a_dotlock_replaced_by_another_writer_is_left_alone() {
        let own = MboxDotlock {
            inode: Some(7),
            content: "42".to_string(),
        };
        assert!(own.owns(Some(7), Some("42")));
        assert!(!own.owns(Some(8), Some("42")), "another file");
        assert!(!own.owns(Some(7), Some("1")), "another writer's pid");
        assert!(!own.owns(None, Some("42")), "gone");
        assert!(!own.owns(Some(7), None), "unreadable");

        let earlier = MboxDotlock {
            inode: None,
            content: "42".to_string(),
        };
        assert!(earlier.owns(Some(9), Some("42")), "known by its pid alone");
        assert!(!earlier.owns(Some(9), Some("1")));
    }

    #[test]
    fn one_host_refuses_a_second_lock_of_a_file_it_locked() {
        let locked = vec![MboxLocked {
            path: "/m/box".to_string(),
            id: Some((1, 2)),
        }];
        assert!(held(&locked, "/m/box", None));
        assert!(held(&locked, "/m/./box", Some((1, 2))), "another spelling");
        assert!(!held(&locked, "/m/./box", None));
        assert!(!held(&locked, "/m/other", Some((1, 3))));

        let unknown = vec![MboxLocked {
            path: "/m/box".to_string(),
            id: None,
        }];
        assert!(!held(&unknown, "/m/./box", None), "no id, the path alone");
    }
}
