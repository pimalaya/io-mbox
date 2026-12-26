//! # Commands on disk
//!
//! The commands and their error on real files, through io-mbox's lock
//! host: a stale age, a root that is a file, the listing filter. Two
//! tests still run on a hooked or wrapped host, waiting on the owner
//! (change two-level-tests, question 6).

mod on_disk;

use core::{future::Future, pin::pin};

use std::{collections::BTreeMap, fs};

use io_free::{
    app::Serve,
    buffer::ReadBufferNone,
    io::Io,
    pump::{Pump, PumpState},
    vocab::Yields,
};
use io_fs::{Fs, FsError, FsYield, file::FsFileReadRange};
use io_mbox::{
    client::{MboxRun, MboxSession, error::MboxClientError},
    coroutine::{Mbox, MboxYield},
    entry::{
        append::{
            MboxEntryAppendError, MboxEntryAppendItem, MboxEntryAppendOptions, mbox_entry_append,
        },
        update::MboxEntryUpdateEdit,
    },
    lock::{MboxLocksYield, host::MboxLockHost},
    mbox::list::MboxListError,
    path::MboxFsPath,
};
use io_time::{Time, TimeYield};
use io_time_std::TimeHostStd;
use tempfile::tempdir;

use crate::on_disk::OnDisk;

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
                    MboxYield::Wall(()) => {
                        Serve::<Time, Mbox>::serve(&mut time, TimeYield::Wall(()), answer)
                    }
                }

                hook(Hook::Answered);
            }
            PumpState::Complete(output) => break output,
        }
    }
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
    let append = mbox_entry_append(IO, &mbox, &items, &opts);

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
    let result = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "box", vec![Default::default()]);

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
        pump::Answer,
        vocab::Yields,
    };
    use io_fs::{FsError, FsSlot, FsYield, file::FsFileWriteRange};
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

    pub type Slot = FsSlot;
}

/// A catalogue over [`watched`].
mod watching {
    use io_free::app;

    app! {
        fs: crate::watched;
        time: io_time_std;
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

    let updated = app.mbox_entry_update_by_name(session, name, edits, None);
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
