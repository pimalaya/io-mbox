//! # Locks
//!
//! Taking and releasing the dotlock and the fcntl lock on the scripted
//! host, and the std lock host on real files.

extern crate alloc;

mod scripted;

mod acquire {
    use core::time::Duration;

    use alloc::{string::ToString, vec::Vec};

    use io_free::fs::{FsError, FsKind, FsMeta};

    use io_mbox::{
        lock::{MboxLock, MboxLockOptions, acquire::*},
        path::MboxFsPath,
    };

    use crate::scripted::{Ask, IO, Reply, script};

    /// The wait between two attempts at a busy lock, as the spec says.
    const RETRY: Duration = Duration::from_millis(100);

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

        for _ in 0..1000 / RETRY.as_millis() - 1 {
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

mod release {
    use io_free::fs::FsError;

    use io_mbox::{
        lock::{MboxLock, release::*},
        path::MboxFsPath,
    };

    use crate::scripted::{Ask, IO, Reply, script};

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

#[cfg(feature = "std")]
mod host {
    use alloc::{format, string::ToString};

    use std::{
        fs::{self, OpenOptions},
        process,
        time::{Duration, UNIX_EPOCH},
    };

    use pimalaya_stream::fs::FsHost;
    use tempfile::tempdir;

    use io_mbox::lock::host::MboxLockHost;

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
