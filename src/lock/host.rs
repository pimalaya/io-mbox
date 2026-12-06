//! Blocking std answers to the lock requests of [`crate::lock`].
//!
//! [`MboxLockHost`] answers [`MboxLocks`](crate::lock::MboxLocks) beside
//! pimalaya-stream's [`FsHost`], which answers io-free's filesystem group:
//! an application whose vocabulary embeds both groups answers the first
//! with this host and the second with the [`FsHost`] it hands to it.
//!
//! A dotlock holds the pid of the process, and is only refreshed or
//! removed while it still is the file this host created, by its inode and
//! what it holds: another writer may have broken and replaced it.
//!
//! The fcntl lock is an open file description lock (`F_OFD_SETLK`) on
//! Linux, which conflicts with the classic POSIX locks MTAs take, and a
//! classic `F_SETLK` on other Unix systems. It is taken on the descriptor
//! [`FsHost::hold`] gives, so every request on the mbox goes through that
//! very descriptor while it is locked, and released by closing it
//! ([`FsHost::release`]): closing the descriptor drops the lock, whatever
//! its kind. On Windows the fcntl lock is a no-op and the dotlock does the
//! work.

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

use io_free::{buffer::HostBuffers, fs::FsError, pump::Answer, vocab::Yields};
use log::{trace, warn};
use pimalaya_stream::fs::FsHost;

use crate::lock::{
    MboxDotlockCreate, MboxDotlockRefresh, MboxDotlockRemove, MboxFcntlLock, MboxFcntlUnlock,
    MboxLocksYield,
};

/// Answers the lock requests of mbox coroutines, and cleans up after a
/// failed run.
#[derive(Debug, Default)]
pub struct MboxLockHost {
    /// Dotlocks created and not yet removed, by path.
    dotlocks: BTreeMap<String, MboxDotlock>,
    /// Mboxes locked with fcntl and not yet unlocked.
    locked: Vec<MboxLocked>,
}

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
        let same_file = inode.is_ok_and(|inode| self.inode.is_none_or(|own| own == inode));
        let content = fs::read_to_string(path);
        same_file && content.is_ok_and(|content| content == self.content)
    }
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
    /// open in `fs`, without blocking; `false` when another process holds
    /// a conflicting one, the file then closed again.
    ///
    /// A file this host locked already, at `path` or at any other path
    /// leading to it, is answered `false` as well, its file left held: on
    /// the descriptor [`FsHost::hold`] gives again, the lock would succeed
    /// and the first unlock would drop both, so two coroutines on one host
    /// never share a lock. Outside Unix, where the lock is a no-op, only
    /// `path` itself is told apart.
    pub fn fcntl_lock(&mut self, fs: &mut FsHost, path: &str) -> Result<bool, FsError> {
        if self.locked.iter().any(|locked| locked.path == path) {
            trace!("fcntl lock {path}: locked by this host already");
            return Ok(false);
        }

        let file = fs.hold(path)?;
        let id = file_id(file);

        if id.is_some() && self.locked.iter().any(|locked| locked.id == id) {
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
                fs.release(path);
                Ok(false)
            }
            Err(err) => {
                fs.release(path);
                Err(fs_error(err))
            }
        }
    }

    /// Releases the fcntl lock taken on the mbox at `path`, closing the
    /// file `fs` held for it; a file removed since, and closed then, is no
    /// failure.
    pub fn fcntl_unlock(&mut self, fs: &mut FsHost, path: &str) -> Result<(), FsError> {
        trace!("fcntl unlock {path}");

        if let Some(i) = self.locked.iter().position(|locked| locked.path == path) {
            self.locked.swap_remove(i);
            fs.release(path);
        }

        Ok(())
    }

    /// Answers one request of the lock group with the method matching it,
    /// the fcntl lock held open in `fs`.
    ///
    /// For a vocabulary embedding the group as `Locks(group
    /// io_mbox::mbox_locks_group)`, its arm is `Yield::Locks(ask) =>
    /// locks.answer(&mut fs, ask, answer)`.
    pub fn answer<V, B>(&mut self, fs: &mut FsHost, ask: MboxLocksYield, answer: Answer<'_, V, B>)
    where
        V: Yields<MboxDotlockCreate>
            + Yields<MboxDotlockRefresh>
            + Yields<MboxDotlockRemove>
            + Yields<MboxFcntlLock>
            + Yields<MboxFcntlUnlock>,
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
                let reply = self.fcntl_lock(fs, &path);
                answer.reply(<V as Yields<MboxFcntlLock>>::reply(reply));
            }
            MboxLocksYield::FcntlUnlock(path) => {
                let reply = self.fcntl_unlock(fs, &path);
                answer.reply(<V as Yields<MboxFcntlUnlock>>::reply(reply));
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
    pub fn abort(&mut self, fs: &mut FsHost) {
        for (path, dotlock) in mem::take(&mut self.dotlocks) {
            if dotlock.is_at(&path) {
                trace!("remove dotlock {path} left behind");
                let _ = fs::remove_file(&path);
            }
        }

        for locked in mem::take(&mut self.locked) {
            fs.release(&locked.path);
        }
    }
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
    use alloc::{format, string::ToString};

    use std::{
        fs::{self, OpenOptions},
        process,
        time::{Duration, UNIX_EPOCH},
    };

    use pimalaya_stream::fs::FsHost;
    use tempfile::tempdir;

    use crate::lock::host::MboxLockHost;

    #[test]
    fn a_dotlock_replaced_by_another_writer_is_left_alone() {
        let tmp = tempdir().unwrap();
        let dotlock = tmp.path().join("box.lock");
        let dotlock = dotlock.to_str().unwrap();
        let pid = process::id().to_string();
        let old = UNIX_EPOCH + Duration::from_secs(1000);
        let age = |path: &str| {
            let file = OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(old).unwrap();
        };
        let modified = |path: &str| fs::metadata(path).unwrap().modified().unwrap();

        let mut host = MboxLockHost::new();
        assert!(host.dotlock_create(dotlock).unwrap());
        assert!(!host.dotlock_create(dotlock).unwrap());
        assert_eq!(fs::read_to_string(dotlock).unwrap(), pid);
        age(dotlock);
        host.dotlock_refresh(dotlock).unwrap();
        assert!(modified(dotlock) > old);

        fs::remove_file(dotlock).unwrap();
        fs::write(dotlock, b"1").unwrap();
        age(dotlock);
        host.dotlock_refresh(dotlock).unwrap();
        assert_eq!(modified(dotlock), old);
        host.dotlock_remove(dotlock).unwrap();
        assert_eq!(fs::read(dotlock).unwrap(), b"1");

        fs::remove_file(dotlock).unwrap();
        host.dotlock_remove(dotlock).unwrap();

        let mut host = MboxLockHost::new();
        let mut fs_host = FsHost::new();
        assert!(host.dotlock_create(dotlock).unwrap());
        fs::remove_file(dotlock).unwrap();
        fs::write(dotlock, b"1").unwrap();
        host.abort(&mut fs_host);
        assert_eq!(fs::read(dotlock).unwrap(), b"1");
    }

    #[test]
    fn abort_removes_the_dotlocks_and_closes_the_locked_files() {
        let tmp = tempdir().unwrap();
        let mbox = tmp.path().join("box");
        let mbox = mbox.to_str().unwrap();
        let dotlock = format!("{mbox}.lock");
        fs::write(mbox, b"").unwrap();

        let mut host = MboxLockHost::new();
        let mut fs_host = FsHost::new();
        assert!(host.dotlock_create(&dotlock).unwrap());
        assert!(host.fcntl_lock(&mut fs_host, mbox).unwrap());
        host.abort(&mut fs_host);

        assert!(!fs::exists(&dotlock).unwrap());
        assert!(!fs_host.release(mbox), "the locked file is closed");
    }

    #[test]
    fn an_unlock_closes_the_locked_file_and_survives_its_removal() {
        let tmp = tempdir().unwrap();
        let mbox = tmp.path().join("box");
        let mbox = mbox.to_str().unwrap();
        fs::write(mbox, b"").unwrap();

        let mut host = MboxLockHost::new();
        let mut fs_host = FsHost::new();
        assert!(host.fcntl_lock(&mut fs_host, mbox).unwrap());
        host.fcntl_unlock(&mut fs_host, mbox).unwrap();
        assert!(!fs_host.release(mbox), "the locked file is closed");

        assert!(host.fcntl_lock(&mut fs_host, mbox).unwrap());
        fs_host.file_remove(mbox).unwrap();
        host.fcntl_unlock(&mut fs_host, mbox).unwrap();
    }

    /// Two coroutines on one host never share an fcntl lock: the second
    /// lock of a file the host locked, by its path or another spelling of
    /// it, is answered busy, and leaves the first lock held.
    #[cfg(unix)]
    #[test]
    fn one_host_refuses_a_second_lock_of_a_file_it_locked() {
        let tmp = tempdir().unwrap();
        let mbox = tmp.path().join("box");
        fs::write(&mbox, b"").unwrap();
        let mbox = mbox.to_str().unwrap();
        let spelling = format!("{}/./box", tmp.path().to_str().unwrap());

        let mut fs_host = FsHost::new();
        let mut host = MboxLockHost::new();
        assert!(host.fcntl_lock(&mut fs_host, mbox).unwrap());
        assert!(!host.fcntl_lock(&mut fs_host, mbox).unwrap());
        assert!(!host.fcntl_lock(&mut fs_host, &spelling).unwrap());

        let mut other_fs = FsHost::new();
        let mut other = MboxLockHost::new();
        assert!(!other.fcntl_lock(&mut other_fs, mbox).unwrap());

        host.fcntl_unlock(&mut fs_host, &spelling).unwrap();
        assert!(
            !other.fcntl_lock(&mut other_fs, mbox).unwrap(),
            "the refused lock unlocks nothing"
        );

        host.fcntl_unlock(&mut fs_host, mbox).unwrap();
        assert!(other.fcntl_lock(&mut other_fs, mbox).unwrap());
    }
}
