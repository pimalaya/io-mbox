//! # Commands on disk
//!
//! The commands and their error on real files, through io-mbox's lock
//! host: the locks a failed run leaves, another program replacing or
//! rewriting the mbox under a write, the listing filter.

mod on_disk;

use core::{
    error::Error,
    future::{Future, poll_fn},
    pin::pin,
};

use std::{
    collections::BTreeMap,
    env, fs,
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use io_free::{
    app::Serve,
    buffer::ReadBufferNone,
    fs::{Fs, FsError, FsYield, file::FsFileReadRange},
    io::Io,
    pump::{Pump, PumpState},
    run::Run,
    time::{Time, TimeYield},
    vocab::Yields,
};
use io_free_hosts::time::std::TimeHostStd;
use io_mbox::{
    client::{MboxRun, MboxSession, error::MboxClientError},
    coroutine::{Mbox, MboxYield},
    entry::{
        append::{
            MboxEntryAppendError, MboxEntryAppendItem, MboxEntryAppendOptions, mbox_entry_append,
        },
        copy::{MboxEntryCopyError, MboxEntryCopyOptions, mbox_entry_copy},
        r#move::{MboxEntryMoveError, MboxEntryMoveOptions, mbox_entry_move},
        update::{
            MboxEntryUpdateEdit, MboxEntryUpdateError, MboxEntryUpdateOptions,
            MboxEntryUpdateOutput, mbox_entry_update,
        },
    },
    index::sync::{MboxIndexSyncError, MboxIndexSyncOptions, mbox_index_sync},
    lock::{
        MboxLockOptions, MboxLocksYield,
        acquire::{MboxLockAcquireError, mbox_lock_acquire},
        host::MboxLockHost,
    },
    mbox::{delete::MboxDeleteError, list::MboxListError},
    path::MboxFsPath,
};
use tempfile::tempdir;

use crate::on_disk::{OnDisk, now};

/// The token of the coroutines the hooked runs pump over [`Mbox`].
const IO: Io<Mbox> = Io::new();

const MBOX: &[u8] =
    b"From a@b Mon Jan  1 00:00:00 2024\n\nx\n\nFrom c@d Mon Jan  1 00:00:00 2024\n\ny\n";

/// What the review of the port found two programs on one mbox doing: a
/// first file, and the one another program, ignoring the locks,
/// replaces it with (a compaction: message two expunged, a fourth
/// delivered).
const FIRST: &[u8] = b"\
From a@b Mon Jan  1 00:00:00 2024
Subject: one

body one

From c@d Mon Jan  1 00:00:00 2024
Subject: two

body two

From e@f Mon Jan  1 00:00:00 2024
Subject: three

body three
";

const REPLACEMENT: &[u8] = b"\
From a@b Mon Jan  1 00:00:00 2024
Subject: one

body one

From e@f Mon Jan  1 00:00:00 2024
Subject: three

body three

From g@h Mon Jan  1 00:00:00 2024
Subject: four, a long one so the file grows past the old size

body four
";

#[test]
fn abort_removes_dotlocks_and_keeps_a_temp_file_being_copied_back() {
    let tmp = tempdir().unwrap();
    let mut disk = OnDisk::new(tmp.path());
    let mbox = disk.session.mbox_resolve("box").unwrap();
    fs::write(mbox.as_str(), MBOX).unwrap();
    let dotlock = tmp.path().join("box.lock");

    let failing = |io| {
        let mbox = &mbox;

        async move {
            let opts = MboxLockOptions::default();
            let lock = mbox_lock_acquire(io, mbox, &opts, now()).await?;
            assert!(lock.dotlock && lock.fcntl);
            Err::<(), _>(MboxLockAcquireError::FcntlBusy(mbox.clone()))
        }
    };
    let err = disk.app.run(failing).unwrap_err();
    assert!(matches!(err, MboxLockAcquireError::FcntlBusy(_)), "{err}");
    assert!(
        fs::exists(&dotlock).unwrap(),
        "a failed run leaves its locks"
    );
    disk.app.modules.fs.abort();
    assert!(!fs::exists(&dotlock).unwrap());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        disk.session.chunk_size = Some(8);
        let index = disk
            .app
            .mbox_index_sync_by_name(&disk.session, "box", None)
            .unwrap()
            .index;
        let edits = BTreeMap::from([(index.entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            chunk_size: disk.session.chunk_size,
            ..Default::default()
        };

        let mut cut = None;
        let mut root = false;
        let mut cut_half_way = || {
            let copied_back = fs::read(mbox.as_str()).unwrap() != MBOX;

            if cut.is_some() || !copied_back {
                return;
            }

            let temp = temps(tmp.path()).pop().unwrap();
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o000)).unwrap();
            root = fs::read(&temp).is_ok();
            cut = Some(temp);
        };

        let (path, edits, opts) = (&mbox, &edits, &opts);
        let update = move |io| async move {
            let mut update = pin!(mbox_entry_update(io, path, edits, None, opts, now()));
            poll_fn(|cx| {
                cut_half_way();
                update.as_mut().poll(cx)
            })
            .await
        };
        let result = disk.app.run(update).map_err(MboxClientError::from);
        disk.app.modules.fs.abort();

        let temp = cut.unwrap();
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600)).unwrap();

        if root {
            return;
        }

        let err = result.unwrap_err();
        let MboxClientError::EntryUpdate(MboxEntryUpdateError::Interrupted {
            temp: kept,
            path,
            offset: 0,
            ..
        }) = &err
        else {
            panic!("expected the temporary file kept, got {err:?}");
        };

        assert_eq!(kept.as_str(), temp.to_str().unwrap());
        assert_eq!(*path, mbox);
        assert_eq!(
            fs::read(&temp).unwrap(),
            &MBOX[index.entries[1].offset as usize..]
        );
        assert!(!fs::exists(&dotlock).unwrap());

        let message = err.to_string();
        assert!(message.contains(&format!("temporary file kept at {kept}")));
        assert!(message.ends_with(&format!("it holds {mbox} from offset 0 on")));

        let source = Error::source(&err).expect("the failure is the source");
        let source = source.to_string();
        assert!(!message.contains(&source), "{message} repeats {source}");
    }
}

/// The temporary files of rewrites in `dir`.
fn temps(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    let temps = entries.filter(|path| {
        let name = path.file_name().unwrap().to_str().unwrap();
        name.starts_with(".io-mbox-")
    });
    temps.collect()
}

/// Writes `bytes` to a new file renamed over `path`.
fn replace(path: &MboxFsPath, bytes: &[u8]) {
    let new = format!("{path}.new");
    fs::write(&new, bytes).unwrap();
    fs::rename(&new, path.as_str()).unwrap();
}

/// What a hooked run tells its hook.
enum Hook<'a> {
    /// A request is about to be answered: the hook answers whether to
    /// interrupt it instead.
    Ask(&'a MboxYield),
    /// The request was answered.
    Answered,
}

/// Runs `coroutine` over [`Mbox`], answered by `locks` and a clock as a
/// catalogue would, telling `hook` of every request, without the abort
/// of a failed write.
fn hooked<F: Future>(
    coroutine: F,
    locks: &mut MboxLockHost,
    mut hook: impl FnMut(Hook<'_>) -> bool,
) -> F::Output {
    let coroutine = pin!(coroutine);
    let mut time = TimeHostStd::new();
    let mut buffer = ReadBufferNone::default();
    let mut pump = Pump::<Mbox, _, _>::new(coroutine, &mut buffer);

    loop {
        match pump.resume() {
            PumpState::Yielded { request, answer } => {
                if hook(Hook::Ask(&request)) {
                    let MboxYield::Fs(FsYield::FileReadRange(_)) = request else {
                        panic!("only a ranged read is interrupted");
                    };
                    let reply = Err(FsError::Interrupted);
                    answer.reply(<Mbox as Yields<FsFileReadRange>>::reply(reply));
                    continue;
                }

                match request {
                    MboxYield::Fs(ask) => Serve::<Fs, Mbox>::serve(&mut locks.fs, ask, answer),
                    MboxYield::Locks(ask) => locks.answer(ask, answer),
                    MboxYield::Now(()) => {
                        Serve::<Time, Mbox>::serve(&mut time, TimeYield::Now(()), answer)
                    }
                    MboxYield::Sleep(duration) => {
                        Serve::<Time, Mbox>::serve(&mut time, TimeYield::Sleep(duration), answer)
                    }
                }

                hook(Hook::Answered);
            }
            PumpState::Complete(output) => break output,
        }
    }
}

/// When another program replaces the mbox during a locked rewrite.
#[derive(Clone, Copy, Debug)]
enum Replace {
    /// Once the temporary file is created, before it is filled.
    Fill,
    /// Right before the first write of the copy back.
    CopyBack,
    /// Right after the first write of the copy back.
    HalfWay,
}

/// Removes the first message of [`FIRST`] in 16-byte reads, another
/// program replacing the file with [`REPLACEMENT`] at `when`; gives the
/// result, the file left at the path and the temporary files left.
fn update_replaced(
    when: Replace,
) -> (
    Result<MboxEntryUpdateOutput, MboxEntryUpdateError>,
    Vec<u8>,
    Vec<std::path::PathBuf>,
) {
    let tmp = tempdir().unwrap();
    let mbox = MboxFsPath::from(tmp.path().join("box"));
    fs::write(mbox.as_str(), FIRST).unwrap();

    let mut disk = OnDisk::new(tmp.path());
    let index = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "box", None)
        .unwrap()
        .index;
    let edits = BTreeMap::from([(index.entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
    let opts = MboxEntryUpdateOptions {
        chunk_size: Some(16),
        ..Default::default()
    };

    let mut locks = MboxLockHost::new();
    let mut replaced = false;
    let mut then = false;
    let update = mbox_entry_update(IO, &mbox, &edits, None, &opts, now());

    let result = hooked(update, &mut locks, |hook| {
        match hook {
            Hook::Ask(MboxYield::Fs(FsYield::FileWrite(_))) => {
                then = matches!(when, Replace::Fill);
            }
            Hook::Ask(MboxYield::Fs(FsYield::FileWriteRange(params)))
                if params.path == mbox.as_str() =>
            {
                match when {
                    Replace::CopyBack if !replaced => {
                        replace(&mbox, REPLACEMENT);
                        replaced = true;
                    }
                    Replace::HalfWay => then = true,
                    _ => {}
                }
            }
            Hook::Ask(_) => {}
            Hook::Answered if then && !replaced => {
                replace(&mbox, REPLACEMENT);
                replaced = true;
            }
            Hook::Answered => {}
        }

        false
    });

    assert!(replaced, "{when:?}");
    assert!(!fs::exists(tmp.path().join("box.lock")).unwrap());
    assert!(
        !locks.fs.release(mbox.as_str()),
        "the locked file is closed"
    );
    (result, fs::read(mbox.as_str()).unwrap(), temps(tmp.path()))
}

/// Another program replacing the mbox during a locked rewrite (a
/// compaction ignoring the locks): no request reaches the new file,
/// which stays whole, and the rewrite reports the mbox replaced,
/// keeping its temporary file exactly when the copy back wrote.
#[test]
fn a_replacement_during_a_locked_update_leaves_the_new_file_whole() {
    for when in [Replace::Fill, Replace::CopyBack] {
        let (result, file, temps) = update_replaced(when);
        assert!(
            matches!(&result, Err(MboxEntryUpdateError::Replaced(_))),
            "{when:?}: {result:?}"
        );
        assert_eq!(file, REPLACEMENT, "{when:?}");
        assert!(temps.is_empty(), "{when:?}: {temps:?}");
    }

    let (result, file, temps) = update_replaced(Replace::HalfWay);
    let Err(MboxEntryUpdateError::Interrupted { source, temp, .. }) = &result else {
        panic!("expected the temporary file kept, got {result:?}");
    };
    assert!(matches!(**source, MboxEntryUpdateError::Replaced(_)));
    assert_eq!(file, REPLACEMENT);
    assert_eq!(temps.len(), 1);
    assert_eq!(temp.as_str(), temps[0].to_str().unwrap());
}

/// Another program replacing the mbox once an append locked it: the
/// append writes nothing to the new file and reports the mbox replaced.
#[test]
fn a_replacement_during_a_locked_append_leaves_the_new_file_whole() {
    let tmp = tempdir().unwrap();
    let mbox = MboxFsPath::from(tmp.path().join("box"));
    fs::write(mbox.as_str(), FIRST).unwrap();

    let items = [MboxEntryAppendItem {
        contents: b"Subject: five\n\nbody five\n".to_vec(),
        ..Default::default()
    }];
    let opts = MboxEntryAppendOptions::default();

    let mut locks = MboxLockHost::new();
    let mut locked = false;
    let append = mbox_entry_append(IO, &mbox, &items, &opts, now());

    let result = hooked(append, &mut locks, |hook| {
        match hook {
            Hook::Ask(MboxYield::Locks(MboxLocksYield::FcntlLock(_))) => locked = true,
            Hook::Answered if locked => {
                replace(&mbox, REPLACEMENT);
                locked = false;
            }
            _ => {}
        }

        false
    });

    assert!(
        matches!(&result, Err(MboxEntryAppendError::Replaced(path)) if *path == mbox),
        "{result:?}"
    );
    assert_eq!(fs::read(mbox.as_str()).unwrap(), REPLACEMENT);
    assert!(!fs::exists(tmp.path().join("box.lock")).unwrap());
}

/// The host interrupting a rewrite once it wrote its temporary file:
/// the rewrite asks nothing more, its error names the file, and the
/// lock host's abort removes the dotlock but leaves the file to the
/// host.
#[test]
fn an_interrupted_rewrite_names_its_temp_file() {
    let tmp = tempdir().unwrap();
    let mbox = MboxFsPath::from(tmp.path().join("box"));
    fs::write(mbox.as_str(), FIRST).unwrap();

    let mut disk = OnDisk::new(tmp.path());
    let index = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "box", None)
        .unwrap()
        .index;
    let edits = BTreeMap::from([(index.entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
    let opts = MboxEntryUpdateOptions {
        chunk_size: Some(16),
        ..Default::default()
    };

    let mut locks = MboxLockHost::new();
    let mut temp_written = false;
    let update = mbox_entry_update(IO, &mbox, &edits, None, &opts, now());

    let result = hooked(update, &mut locks, |hook| match hook {
        Hook::Ask(MboxYield::Fs(FsYield::FileWriteRange(params)))
            if params.path.contains(".io-mbox-") =>
        {
            temp_written = true;
            false
        }
        Hook::Ask(MboxYield::Fs(FsYield::FileReadRange(_))) => temp_written,
        _ => false,
    });

    let err = result.unwrap_err();
    locks.abort();

    let temps = temps(tmp.path());
    assert_eq!(temps.len(), 1, "the temporary file is left");
    let MboxEntryUpdateError::TempLeft { temp, .. } = &err else {
        panic!("expected the temporary file named, got {err:?}");
    };
    assert_eq!(temp.as_str(), temps[0].to_str().unwrap());
    assert!(err.to_string().contains(temp.as_str()));
    assert!(!fs::exists(tmp.path().join("box.lock")).unwrap());
    assert_eq!(fs::read(mbox.as_str()).unwrap(), FIRST);
}

/// A dotlock stale age too large for the clock (meant as "never")
/// never breaks another writer's fresh dotlock.
#[test]
fn a_huge_stale_age_never_breaks_a_fresh_dotlock() {
    let tmp = tempdir().unwrap();
    fs::write(tmp.path().join("box"), FIRST).unwrap();
    fs::write(tmp.path().join("box.lock"), b"1").unwrap();

    let mut disk = OnDisk::new(tmp.path());
    disk.session.lock.stale_secs = Some(u64::MAX);
    disk.session.lock.timeout_secs = Some(0);
    let result =
        disk.app
            .mbox_entry_append_by_name(&disk.session, "box", vec![Default::default()], now());

    assert!(result.unwrap_err().lock_busy().is_some());
    assert_eq!(fs::read(tmp.path().join("box.lock")).unwrap(), b"1");
    assert_eq!(fs::read(tmp.path().join("box")).unwrap(), FIRST);
}

/// A store root that is a file, an mbox given as the root by mistake,
/// fails to list rather than listing empty.
#[test]
fn a_root_that_is_a_file_fails_to_list() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("mbox");
    fs::write(&root, FIRST).unwrap();

    let mut disk = OnDisk::new(root.as_path());
    let result = disk.app.mbox_list_readable(&disk.session);
    assert!(
        matches!(
            &result,
            Err(MboxClientError::MboxList(MboxListError::NotDir(_)))
        ),
        "{result:?}"
    );
}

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
        MboxClientError::EntryMove(MboxEntryMoveError::Copy(MboxEntryCopyError::Append(append))),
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

/// Runs `coroutine` as [`hooked`] does, another program replacing the
/// mbox at `path` with [`REPLACEMENT`] once its fcntl lock is taken.
fn replaced_once_locked<F: Future>(coroutine: F, path: &MboxFsPath) -> F::Output {
    let mut locks = MboxLockHost::new();
    let mut locked = false;

    hooked(coroutine, &mut locks, |hook| {
        match hook {
            Hook::Ask(MboxYield::Locks(MboxLocksYield::FcntlLock(locking))) => {
                locked = locking == path.as_str();
            }
            Hook::Ask(_) => {}
            Hook::Answered if locked => {
                replace(path, REPLACEMENT);
                locked = false;
            }
            Hook::Answered => {}
        }

        false
    })
}

/// Every write that found its mbox replaced names it through
/// `mbox_replaced`, whichever coroutine ran it; a rewrite stopped
/// during its copy back does not, its temporary file being to recover
/// first.
#[test]
fn a_replaced_mbox_is_found_under_any_write() {
    let tmp = tempdir().unwrap();
    let src = MboxFsPath::from(tmp.path().join("src"));
    let dst = MboxFsPath::from(tmp.path().join("dst"));

    let fill = || {
        fs::write(src.as_str(), FIRST).unwrap();
        fs::write(dst.as_str(), FIRST).unwrap();
    };
    fill();

    let mut disk = OnDisk::new(tmp.path());
    let entries = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "src", None)
        .unwrap()
        .index
        .entries;
    let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
    let items = [MboxEntryAppendItem {
        contents: b"Subject: five\n\nbody five\n".to_vec(),
        ..Default::default()
    }];

    let append_opts = MboxEntryAppendOptions::default();
    let append = mbox_entry_append(IO, &dst, &items, &append_opts, now());
    let err = MboxClientError::from(replaced_once_locked(append, &dst).unwrap_err());
    assert!(
        matches!(
            &err,
            MboxClientError::EntryAppend(MboxEntryAppendError::Replaced(_))
        ),
        "{err:?}"
    );
    assert_eq!(err.mbox_replaced(), Some(&dst));
    assert!(err.mbox_changing().is_none());

    fill();
    let copy_opts = MboxEntryCopyOptions::default();
    let copy = mbox_entry_copy(IO, &src, &dst, &entries[..1], &copy_opts, now());
    let err = MboxClientError::from(replaced_once_locked(copy, &dst).unwrap_err());
    assert!(
        matches!(
            &err,
            MboxClientError::EntryCopy(MboxEntryCopyError::Append(MboxEntryAppendError::Replaced(
                _
            )))
        ),
        "{err:?}"
    );
    assert_eq!(err.mbox_replaced(), Some(&dst));

    fill();
    let update_opts = MboxEntryUpdateOptions::default();
    let update = mbox_entry_update(IO, &src, &edits, None, &update_opts, now());
    let err = MboxClientError::from(replaced_once_locked(update, &src).unwrap_err());
    assert!(
        matches!(
            &err,
            MboxClientError::EntryUpdate(MboxEntryUpdateError::Replaced(_))
        ),
        "{err:?}"
    );
    assert_eq!(err.mbox_replaced(), Some(&src));
    assert!(err.mbox_changing().is_none());

    fill();
    let move_opts = MboxEntryMoveOptions::default();
    let r#move = mbox_entry_move(IO, &src, &dst, &entries[..1], None, &move_opts, now());
    let err = MboxClientError::from(replaced_once_locked(r#move, &dst).unwrap_err());
    assert!(
        matches!(
            &err,
            MboxClientError::EntryMove(MboxEntryMoveError::Copy(MboxEntryCopyError::Append(
                MboxEntryAppendError::Replaced(_)
            )))
        ),
        "{err:?}"
    );
    assert_eq!(err.mbox_replaced(), Some(&dst));

    fill();
    let r#move = mbox_entry_move(IO, &src, &dst, &entries[..1], None, &move_opts, now());
    let err = MboxClientError::from(replaced_once_locked(r#move, &src).unwrap_err());
    assert!(
        matches!(
            &err,
            MboxClientError::EntryMove(MboxEntryMoveError::Update(MboxEntryUpdateError::Replaced(
                _
            )))
        ),
        "{err:?}"
    );
    assert_eq!(err.mbox_replaced(), Some(&src));

    let (result, _, _) = update_replaced(Replace::HalfWay);
    let err = MboxClientError::from(result.unwrap_err());
    let MboxClientError::EntryUpdate(MboxEntryUpdateError::Interrupted { source, .. }) = &err
    else {
        panic!("expected the temporary file kept, got {err:?}");
    };
    assert!(source.mbox_replaced().is_some());
    assert!(err.mbox_replaced().is_none());
}

/// Runs `coroutine` as [`hooked`] does, another program rewriting in
/// place the sender of the first message of the mbox at `path` after
/// the first 16-byte read of each scan: every pass finds the part it
/// scanned changed.
fn changing_on_every_pass<F: Future>(coroutine: F, path: &MboxFsPath) -> F::Output {
    let mut locks = MboxLockHost::new();
    let mut file = fs::OpenOptions::new()
        .write(true)
        .open(path.as_str())
        .unwrap();
    let mut sender = b'a';
    let mut scanning = false;

    hooked(coroutine, &mut locks, |hook| {
        match hook {
            Hook::Ask(ask) => {
                scanning = matches!(
                    ask,
                    MboxYield::Fs(FsYield::FileReadRange(read))
                        if read.path == path.as_str() && read.offset == 0 && read.len == 16
                );
            }
            Hook::Answered if scanning => {
                sender = if sender == b'a' { b'z' } else { b'a' };
                file.seek(SeekFrom::Start(5)).unwrap();
                file.write_all(&[sender]).unwrap();
            }
            Hook::Answered => {}
        }

        false
    })
}

/// Every sync that gave up on an mbox changing under its scan names it
/// through `mbox_changing`, whichever coroutine ran it; a sync failing
/// otherwise does not.
#[test]
fn a_changing_mbox_is_found_under_any_sync() {
    let tmp = tempdir().unwrap();
    let src = MboxFsPath::from(tmp.path().join("src"));
    let dst = MboxFsPath::from(tmp.path().join("dst"));
    fs::write(src.as_str(), FIRST).unwrap();
    fs::write(dst.as_str(), FIRST).unwrap();

    let mut disk = OnDisk::new(tmp.path());
    let entries = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "src", None)
        .unwrap()
        .index
        .entries;
    let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);

    let sync_opts = MboxIndexSyncOptions {
        chunk_size: Some(16),
        ..Default::default()
    };
    let sync = mbox_index_sync(IO, &src, None, &sync_opts);
    let err = MboxClientError::from(changing_on_every_pass(sync, &src).unwrap_err());
    assert!(
        matches!(
            &err,
            MboxClientError::IndexSync(MboxIndexSyncError::Changing(_))
        ),
        "{err:?}"
    );
    assert_eq!(err.mbox_changing(), Some(&src));
    assert!(err.mbox_replaced().is_none());

    fs::write(src.as_str(), FIRST).unwrap();
    let update_opts = MboxEntryUpdateOptions {
        chunk_size: Some(16),
        ..Default::default()
    };
    let update = mbox_entry_update(IO, &src, &edits, None, &update_opts, now());
    let err = MboxClientError::from(changing_on_every_pass(update, &src).unwrap_err());
    assert!(
        matches!(
            &err,
            MboxClientError::EntryUpdate(MboxEntryUpdateError::Sync(MboxIndexSyncError::Changing(
                _
            )))
        ),
        "{err:?}"
    );
    assert_eq!(err.mbox_changing(), Some(&src));
    assert!(err.mbox_replaced().is_none());

    fs::write(src.as_str(), FIRST).unwrap();
    let move_opts = MboxEntryMoveOptions {
        chunk_size: Some(16),
        ..Default::default()
    };
    let r#move = mbox_entry_move(IO, &src, &dst, &entries[1..2], None, &move_opts, now());
    let err = MboxClientError::from(changing_on_every_pass(r#move, &src).unwrap_err());
    assert!(
        matches!(
            &err,
            MboxClientError::EntryMove(MboxEntryMoveError::Update(MboxEntryUpdateError::Sync(
                MboxIndexSyncError::Changing(_)
            )))
        ),
        "{err:?}"
    );
    assert_eq!(err.mbox_changing(), Some(&src));

    let err = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "missing", None)
        .unwrap_err();
    assert!(
        matches!(
            &err,
            MboxClientError::IndexSync(MboxIndexSyncError::NotFound(_))
        ),
        "{err:?}"
    );
    assert!(err.mbox_changing().is_none());
}

#[test]
fn a_listing_leaves_out_files_that_are_no_mbox() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("mbox"),
        b"From a@b Mon Jan  1 00:00:00 2024\n\nx\n",
    )
    .unwrap();
    fs::write(root.join("empty"), b"").unwrap();
    fs::write(root.join("README"), b"read me\n").unwrap();
    fs::write(root.join("spool"), b"not yet").unwrap();

    let mut disk = OnDisk::new(root);
    disk.session.store.inbox = Some(MboxFsPath::from(root.join("spool")));
    let names: Vec<String> = disk
        .app
        .mbox_list_readable(&disk.session)
        .unwrap()
        .into_iter()
        .map(|mbox| mbox.name.to_string())
        .collect();
    assert_eq!(names, ["INBOX", "empty", "mbox"]);
}

#[test]
fn a_listing_leaves_out_a_spool_that_is_a_directory() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::create_dir(tmp.path().join("spool")).unwrap();

    let mut disk = OnDisk::new(root.as_path());
    disk.session.store.inbox = Some(MboxFsPath::from(tmp.path().join("spool")));
    assert!(
        disk.app
            .mbox_list_readable(&disk.session)
            .unwrap()
            .is_empty()
    );
}

/// The lock host of a catalogue, telling the temporary file a rewrite
/// created, and interrupting the ranged writes when asked.
mod watched {
    use std::fs;

    use io_free::{
        app::{self, Serve},
        buffer::HostBuffers,
        fs::{FsError, FsYield, file::FsFileWriteRange},
        pump::Answer,
        slot,
        vocab::Yields,
    };
    use io_mbox::{
        client::MboxClientIo,
        lock::{MboxFs, MboxFsYield, host::MboxLockHost},
        path::MboxFsPath,
    };

    #[derive(Default)]
    pub struct Watched {
        pub inner: MboxLockHost,
        pub temp: Option<(MboxFsPath, u32)>,
        pub interrupt_writes: bool,
    }

    impl app::Module<'_> for Watched {
        type Vocab = MboxFs;
        type View = ();

        fn new((): ()) -> Self {
            Self::default()
        }
    }

    impl<V: MboxClientIo> Serve<MboxFs, V> for Watched {
        fn serve<B: HostBuffers>(&mut self, ask: MboxFsYield, answer: Answer<'_, V, B>) {
            let created = match &ask {
                MboxFsYield::Fs(FsYield::FileWrite(params)) => Some(params.path.clone()),
                MboxFsYield::Fs(FsYield::FileWriteRange(_)) if self.interrupt_writes => {
                    let reply = Err(FsError::Interrupted);
                    return answer.reply(<V as Yields<FsFileWriteRange>>::reply(reply));
                }
                _ => None,
            };

            self.inner.serve(ask, answer);

            if let Some(created) = created
                && let Ok(meta) = fs::metadata(&created)
            {
                self.temp = Some((MboxFsPath::new(created), crate::mode(&meta)));
            }
        }
    }

    pub type Module<'a> = Watched;

    pub type Slot = slot::Fs;
}

/// A catalogue over [`watched`].
mod watching {
    io_free::app! {
        fs: crate::watched;
        time: io_free_hosts::time::std;
    }
}

#[cfg(unix)]
fn mode(meta: &fs::Metadata) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions())
}

#[cfg(not(unix))]
fn mode(_meta: &fs::Metadata) -> u32 {
    0o600
}

/// Removes the first message of the mailbox `name` with the update
/// command, and gives the temporary file the rewrite created with its
/// mode, read right after its creation.
fn temp_of(app: &mut watching::App<'_>, session: &MboxSession, name: &str) -> (MboxFsPath, u32) {
    let index = app.mbox_index_sync_by_name(session, name, None);
    let index = index.unwrap().index;
    let edits = BTreeMap::from([(index.entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);

    let updated = app.mbox_entry_update_by_name(session, name, edits, None, now());
    updated.unwrap();

    app.modules.fs.temp.take().unwrap()
}

#[cfg(unix)]
#[test]
fn a_temp_file_is_private_and_beside_its_mbox() {
    let tmp = tempdir().unwrap();
    fs::write(tmp.path().join("box"), MBOX).unwrap();
    let mut app = watching::App::new(&());
    let mut session = MboxSession::new(tmp.path());

    let (beside, mode) = temp_of(&mut app, &session, "box");
    let mbox = session.mbox_resolve("box").unwrap();
    assert_eq!(beside.parent(), mbox.parent());
    assert!(beside.file_name().unwrap().starts_with(".io-mbox-"));
    assert_eq!(mode & 0o777, 0o600);
    assert!(
        !fs::exists(beside.as_str()).unwrap(),
        "removed once copied back"
    );

    let dir = tmp.path().join("elsewhere");
    fs::create_dir(&dir).unwrap();
    session.temp_dir = Some(MboxFsPath::from(dir.as_path()));
    let (elsewhere, _) = temp_of(&mut app, &session, "box");
    assert_eq!(elsewhere.parent(), Some(MboxFsPath::from(dir.as_path())));
}

#[cfg(unix)]
#[test]
fn a_temp_file_falls_back_to_the_system_directory() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let spool = tmp.path().join("spool");
    fs::create_dir(&spool).unwrap();
    fs::write(spool.join("box"), MBOX).unwrap();
    let read_only = fs::Permissions::from_mode(0o555);
    fs::set_permissions(&spool, read_only).unwrap();

    let mut app = watching::App::new(&());
    let mut session = MboxSession::new(spool.as_path());
    session.lock.skip_dotlock = true;
    session.temp_fallback_dir = Some(MboxFsPath::from(env::temp_dir()));
    let probe = fs::write(spool.join("probe"), b"");
    let (temp, _) = temp_of(&mut app, &session, "box");
    fs::set_permissions(&spool, fs::Permissions::from_mode(0o755)).unwrap();

    if probe.is_err() {
        assert!(Path::new(temp.as_str()).starts_with(env::temp_dir()));
    }
}

/// A write command whose coroutine was interrupted, its locks left
/// taken, asks the host to drop them: the dotlock is gone, the locked
/// file closed, and the next write takes the locks again.
#[test]
fn a_failed_write_command_drops_the_locks_it_left() {
    let tmp = tempdir().unwrap();
    fs::write(tmp.path().join("box"), FIRST).unwrap();
    let mut app = watching::App::new(&());
    let session = MboxSession::new(tmp.path());
    let mbox = session.mbox_resolve("box").unwrap();
    let item = || MboxEntryAppendItem {
        contents: b"Subject: five\n\nbody five\n".to_vec(),
        ..Default::default()
    };

    app.modules.fs.interrupt_writes = true;
    let err = app
        .mbox_entry_append_by_name(&session, "box", vec![item()], now())
        .unwrap_err();
    assert!(Error::source(&err).is_some(), "{err:?}");
    assert!(!fs::exists(tmp.path().join("box.lock")).unwrap());
    assert!(!app.modules.fs.inner.fs.release(mbox.as_str()), "closed");

    app.modules.fs.interrupt_writes = false;
    let appended = app.mbox_entry_append_by_name(&session, "box", vec![item()], now());
    assert_eq!(appended.unwrap().len(), 1);
}
