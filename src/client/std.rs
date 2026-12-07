//! # mbox std client
//!
//! [`MboxClientStd`], the blocking implementation of [`MboxClient`],
//! answering the filesystem with pimalaya-stream's [`FsHost`], the locks
//! with [`MboxLockHost`] and the clock with pimalaya-stream's
//! [`TimeHost`], and offering the operations by mailbox name.

use core::{
    future::Future,
    pin::{Pin, pin},
    time::Duration,
};

use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::{String, ToString},
    vec::Vec,
};

use std::{
    env,
    fs::File,
    io::Read,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use io_free::{
    buffer::ReadBufferNone,
    pump::{Pump, PumpState},
};
use pimalaya_stream::{fs::FsHost, time::TimeHost};

use crate::{
    client::{IO, MboxClient, error::MboxClientError},
    coroutine::{Mbox, MboxYield},
    entry::{
        MboxEntry, MboxFullEntry,
        append::{MboxEntryAppendItem, MboxEntryAppendOptions, mbox_entry_append},
        copy::{MboxEntryCopyOptions, mbox_entry_copy},
        get::{MboxEntryGetOptions, mbox_entry_get},
        r#move::{MboxEntryMoveOptions, MboxEntryMoveOutput, mbox_entry_move},
        update::{
            MboxEntryUpdateEdit, MboxEntryUpdateOptions, MboxEntryUpdateOutput, mbox_entry_update,
        },
    },
    format::MboxFormat,
    from_line::{HEAD_LEN, MboxFromLine},
    index::{
        MboxIndex,
        sync::{MboxIndexSyncOptions, MboxIndexSyncOutput, mbox_index_sync},
    },
    lock::{MboxLockOptions, host::MboxLockHost},
    mbox::{create::mbox_create, delete::mbox_delete, list::mbox_list, rename::mbox_rename},
    path::{MboxFsPath, MboxPath},
    scan::MboxScannerOptions,
    store::MboxStore,
};

/// The blocking mbox client: every request answered on the spot with
/// std, and every operation offered by mailbox name.
///
/// It implements [`MboxClient`], whose operations take paths, options and
/// the wall clock. Its own methods add what the trait lacks: they take
/// mailbox names, resolved through [`Self::store`], fill the options from
/// the client's configuration and read the wall clock, each named after
/// the trait operation it runs with `_by_name` ([`Self::entry_get_by_id`]
/// finds the message by id, [`Self::mbox_list_readable`] leaves out the
/// files that are no mbox).
///
/// Each run answers the filesystem with a fresh pimalaya-stream
/// [`FsHost`], which opens what each request
/// needs and holds the mbox a write locked, the locks with a fresh
/// [`MboxLockHost`] and the clock with a fresh
/// [`TimeHost`]; a sleep runs to its end.
/// A run that fails removes the dotlocks it created and closes the files
/// it locked ([`MboxLockHost::abort`]). The client so holds nothing
/// between two runs but its configuration, and its operations take
/// `&self`.
///
/// The temporary file of a rewrite is created beside the mbox, hidden and
/// readable by its owner alone, so it shares its filesystem and outlives
/// a reboot, or in [`Self::temp_dir`]; the system directory is the
/// fallback where the directory of the mbox cannot be written to.
#[derive(Clone, Debug, Default)]
pub struct MboxClientStd {
    /// Root, spool and layout.
    pub store: MboxStore,
    /// Format written by appends and undone by reads.
    pub format: MboxFormat,
    /// Locks taken by writes.
    pub lock: MboxLockOptions,
    /// Scanner options, `Content-Length` trusted for the mboxcl variants.
    pub scanner: MboxScannerOptions,
    /// Size of a read, 64 KiB when unset.
    pub chunk_size: Option<usize>,
    /// Directory holding the temporary files of rewrites. Unset, the one
    /// of the mbox, or the system one where that cannot be written to. A
    /// rewrite of a large mbox needs as much free room there as the
    /// rewritten tail.
    pub temp_dir: Option<PathBuf>,
}

impl MboxClientStd {
    /// Builds a client rooted at `root`, with every other option at its
    /// default.
    pub fn new(root: impl Into<MboxFsPath>) -> Self {
        Self {
            store: MboxStore {
                root: root.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Runs a coroutine to completion, as [`MboxClient::run`] does, from a
    /// shared reference: the client holds nothing between two runs.
    pub fn exec<F, T, E>(&self, coroutine: F) -> Result<T, MboxClientError>
    where
        F: Future<Output = Result<T, E>>,
        MboxClientError: From<E>,
    {
        let coroutine = pin!(coroutine);
        Ok(pump(coroutine)?)
    }

    /// Resolves the mailbox `name` to its path through the store.
    pub fn mbox_resolve(&self, name: impl Into<MboxPath>) -> Result<MboxFsPath, MboxClientError> {
        let name = name.into();
        let path = self.store.resolve(&name);
        path.ok_or_else(|| MboxClientError::InvalidName(name.to_string()))
    }

    /// Lists the mailboxes of the store.
    ///
    /// A file below the root that does not open on a `From_` line, as
    /// [`MboxFromLine::opens_mbox`] tells, is no mailbox and is left out.
    /// One that cannot be read is kept, and the spool is unless it is a
    /// directory, which no read opens.
    pub fn mbox_list_readable(&self) -> Result<BTreeSet<crate::mbox::Mbox>, MboxClientError> {
        let mut mboxes = self.exec(mbox_list(IO, &self.store))?;
        mboxes.retain(|mbox| match self.store.inbox.as_ref() == Some(&mbox.path) {
            true => !std::fs::metadata(mbox.path.as_str()).is_ok_and(|meta| meta.is_dir()),
            false => opens_mbox(&mbox.path),
        });
        Ok(mboxes)
    }

    /// Creates the empty mailbox `name`.
    pub fn mbox_create_by_name(&self, name: impl Into<MboxPath>) -> Result<(), MboxClientError> {
        self.exec(mbox_create(IO, &self.mbox_resolve(name)?))
    }

    /// Deletes the mailbox `name`, under lock.
    pub fn mbox_delete_by_name(&self, name: impl Into<MboxPath>) -> Result<(), MboxClientError> {
        let path = self.mbox_resolve(name)?;
        self.exec(mbox_delete(IO, &path, &self.lock, now()))
    }

    /// Renames the mailbox `from` to `to`.
    pub fn mbox_rename_by_name(
        &self,
        from: impl Into<MboxPath>,
        to: impl Into<MboxPath>,
    ) -> Result<(), MboxClientError> {
        let (from, to) = (self.mbox_resolve(from)?, self.mbox_resolve(to)?);
        self.exec(mbox_rename(IO, &from, &to))
    }

    /// Brings `index`, if any, up to date with the mailbox `name`.
    pub fn index_sync_by_name(
        &self,
        name: impl Into<MboxPath>,
        index: Option<MboxIndex>,
    ) -> Result<MboxIndexSyncOutput, MboxClientError> {
        let opts = MboxIndexSyncOptions {
            scanner: self.scanner.clone(),
            chunk_size: self.chunk_size,
        };
        let path = self.mbox_resolve(name)?;
        self.exec(mbox_index_sync(IO, &path, index, &opts))
    }

    /// Reads the message of `entry` in the mailbox `name`.
    pub fn entry_get_by_name(
        &self,
        name: impl Into<MboxPath>,
        entry: MboxEntry,
    ) -> Result<MboxFullEntry, MboxClientError> {
        let opts = MboxEntryGetOptions {
            format: self.format,
            scanner: self.scanner.clone(),
            chunk_size: self.chunk_size,
        };
        let path = self.mbox_resolve(name)?;
        self.exec(mbox_entry_get(IO, &path, &entry, &opts))
    }

    /// Reads the message `id` of the mailbox `name`, syncing `index`
    /// first.
    pub fn entry_get_by_id(
        &self,
        name: impl Into<MboxPath>,
        id: &str,
        index: Option<MboxIndex>,
    ) -> Result<MboxFullEntry, MboxClientError> {
        let name = name.into();
        let index = self.index_sync_by_name(name.clone(), index)?.index;
        let entry = index
            .get(id)
            .cloned()
            .ok_or_else(|| MboxClientError::MessageNotFound(id.to_string()))?;
        self.entry_get_by_name(name, entry)
    }

    /// Appends messages to the mailbox `name`, under lock.
    pub fn entry_append_by_name(
        &self,
        name: impl Into<MboxPath>,
        items: Vec<MboxEntryAppendItem>,
    ) -> Result<Vec<MboxEntry>, MboxClientError> {
        let opts = MboxEntryAppendOptions {
            format: self.format,
            lock: self.lock.clone(),
            scanner: self.scanner.clone(),
        };
        let path = self.mbox_resolve(name)?;
        self.exec(mbox_entry_append(IO, &path, &items, &opts, now()))
    }

    /// Rewrites flags and removes messages of the mailbox `name`, under
    /// lock.
    pub fn entry_update_by_name(
        &self,
        name: impl Into<MboxPath>,
        edits: BTreeMap<String, MboxEntryUpdateEdit>,
        index: Option<MboxIndex>,
    ) -> Result<MboxEntryUpdateOutput, MboxClientError> {
        let (temp_dir, temp_fallback_dir) = self.temp_dirs();
        let opts = MboxEntryUpdateOptions {
            lock: self.lock.clone(),
            scanner: self.scanner.clone(),
            chunk_size: self.chunk_size,
            temp_dir,
            temp_fallback_dir,
        };
        let path = self.mbox_resolve(name)?;
        self.exec(mbox_entry_update(IO, &path, &edits, index, &opts, now()))
    }

    /// Copies `entries` of the mailbox `from` to the end of `to`.
    pub fn entry_copy_by_name(
        &self,
        from: impl Into<MboxPath>,
        to: impl Into<MboxPath>,
        entries: Vec<MboxEntry>,
    ) -> Result<Vec<MboxEntry>, MboxClientError> {
        let opts = MboxEntryCopyOptions {
            format: self.format,
            lock: self.lock.clone(),
            scanner: self.scanner.clone(),
            chunk_size: self.chunk_size,
        };
        let (from, to) = (self.mbox_resolve(from)?, self.mbox_resolve(to)?);
        self.exec(mbox_entry_copy(IO, &from, &to, &entries, &opts, now()))
    }

    /// Moves `entries` of the mailbox `from` to the end of `to`.
    pub fn entry_move_by_name(
        &self,
        from: impl Into<MboxPath>,
        to: impl Into<MboxPath>,
        entries: Vec<MboxEntry>,
        index: Option<MboxIndex>,
    ) -> Result<MboxEntryMoveOutput, MboxClientError> {
        let (temp_dir, temp_fallback_dir) = self.temp_dirs();
        let opts = MboxEntryMoveOptions {
            format: self.format,
            lock: self.lock.clone(),
            scanner: self.scanner.clone(),
            chunk_size: self.chunk_size,
            temp_dir,
            temp_fallback_dir,
        };
        let (from, to) = (self.mbox_resolve(from)?, self.mbox_resolve(to)?);
        let coroutine = mbox_entry_move(IO, &from, &to, &entries, index, &opts, now());
        self.exec(coroutine)
    }

    /// The directory of the temporary files, and the fallback one: the
    /// system's, when none is configured.
    fn temp_dirs(&self) -> (Option<MboxFsPath>, Option<MboxFsPath>) {
        match &self.temp_dir {
            Some(dir) => (Some(MboxFsPath::from(dir.as_path())), None),
            None => (None, Some(MboxFsPath::from(env::temp_dir()))),
        }
    }
}

impl MboxClient for MboxClientStd {
    fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, MboxClientError>
    where
        F: Future<Output = Result<T, E>>,
        MboxClientError: From<E>,
    {
        self.exec(coroutine)
    }
}

/// Runs a coroutine over [`Mbox`] to completion, each request answered by
/// a host of its own, and cleans up after a failure.
///
/// The coroutine comes behind a trait object, so this loop compiles once
/// per output type, not once per operation.
fn pump<T, E>(coroutine: Pin<&mut dyn Future<Output = Result<T, E>>>) -> Result<T, E> {
    let mut fs = FsHost::new();
    let mut locks = MboxLockHost::new();
    let time = TimeHost::new();
    let mut buffer = ReadBufferNone::default();
    let mut pump = Pump::<Mbox, _, _>::new(coroutine, &mut buffer);

    let output = loop {
        match pump.resume() {
            PumpState::Yielded { request, answer } => match request {
                MboxYield::Fs(ask) => fs.answer(ask, answer),
                MboxYield::Locks(ask) => locks.answer(&mut fs, ask, answer),
                MboxYield::Now(()) => time.answer_now(answer),
                MboxYield::Sleep(duration) => time.answer_sleep(duration, answer),
            },
            PumpState::Complete(output) => break output,
        }
    };

    if output.is_err() {
        locks.abort(&mut fs);
    }

    output
}

/// The wall clock, the time since the Unix epoch.
fn now() -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default()
}

/// Whether the file at `path` opens an mbox, `true` when it cannot be
/// read.
fn opens_mbox(path: &MboxFsPath) -> bool {
    let Ok(file) = File::open(path.as_str()) else {
        return true;
    };

    let mut head = Vec::with_capacity(HEAD_LEN as usize);

    match file.take(HEAD_LEN).read_to_end(&mut head) {
        Ok(_) => MboxFromLine::opens_mbox(&head),
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use core::pin::pin;

    use alloc::collections::BTreeMap;

    use std::{env, fs, path::Path};

    use io_free::{
        buffer::ReadBufferNone,
        fs::FsYield,
        pump::{Pump, PumpState},
    };
    use pimalaya_stream::{fs::FsHost, time::TimeHost};
    use tempfile::tempdir;

    use crate::{
        client::{IO, std::*},
        coroutine::{Mbox, MboxYield},
        entry::update::{MboxEntryUpdateEdit, MboxEntryUpdateOptions, mbox_entry_update},
        lock::host::MboxLockHost,
        path::MboxFsPath,
    };

    const MBOX: &[u8] =
        b"From a@b Mon Jan  1 00:00:00 2024\n\nx\n\nFrom c@d Mon Jan  1 00:00:00 2024\n\ny\n";

    /// Removes the first message of the mailbox `name` with `client`'s
    /// options, answering every request as [`MboxClientStd`] does, and
    /// gives the temporary file the rewrite created with its mode, read
    /// right after its creation.
    fn temp_of(client: &MboxClientStd, name: &str) -> (MboxFsPath, u32) {
        let path = client.mbox_resolve(name).unwrap();
        let index = client.index_sync_by_name(name, None).unwrap().index;
        let edits = BTreeMap::from([(index.entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let (temp_dir, temp_fallback_dir) = client.temp_dirs();
        let opts = MboxEntryUpdateOptions {
            lock: client.lock.clone(),
            temp_dir,
            temp_fallback_dir,
            ..Default::default()
        };

        let coroutine = pin!(mbox_entry_update(IO, &path, &edits, None, &opts, now()));
        let mut fs = FsHost::new();
        let mut locks = MboxLockHost::new();
        let time = TimeHost::new();
        let mut buffer = ReadBufferNone::default();
        let mut pump = Pump::<Mbox, _, _>::new(coroutine, &mut buffer);
        let mut temp = None;

        loop {
            match pump.resume() {
                PumpState::Yielded { request, answer } => match request {
                    MboxYield::Fs(FsYield::FileWrite(params)) => {
                        let created = params.path.clone();
                        fs.answer(FsYield::FileWrite(params), answer);

                        if let Ok(meta) = fs::metadata(&created) {
                            temp = Some((MboxFsPath::new(created), mode(&meta)));
                        }
                    }
                    MboxYield::Fs(ask) => fs.answer(ask, answer),
                    MboxYield::Locks(ask) => locks.answer(&mut fs, ask, answer),
                    MboxYield::Now(()) => time.answer_now(answer),
                    MboxYield::Sleep(duration) => time.answer_sleep(duration, answer),
                },
                PumpState::Complete(output) => {
                    output.unwrap();
                    break;
                }
            }
        }

        temp.unwrap()
    }

    #[cfg(unix)]
    fn mode(meta: &fs::Metadata) -> u32 {
        std::os::unix::fs::PermissionsExt::mode(&meta.permissions())
    }

    #[cfg(not(unix))]
    fn mode(_meta: &fs::Metadata) -> u32 {
        0o600
    }

    #[cfg(unix)]
    #[test]
    fn a_temp_file_is_private_and_beside_its_mbox() {
        let tmp = tempdir().unwrap();
        let mut client = MboxClientStd::new(tmp.path());
        fs::write(tmp.path().join("box"), MBOX).unwrap();

        let (beside, mode) = temp_of(&client, "box");
        let mbox = client.mbox_resolve("box").unwrap();
        assert_eq!(beside.parent(), mbox.parent());
        assert!(beside.file_name().unwrap().starts_with(".io-mbox-"));
        assert_eq!(mode & 0o777, 0o600);
        assert!(
            !fs::exists(beside.as_str()).unwrap(),
            "removed once copied back"
        );

        let dir = tmp.path().join("elsewhere");
        fs::create_dir(&dir).unwrap();
        client.temp_dir = Some(dir.clone());
        let (elsewhere, _) = temp_of(&client, "box");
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

        let mut client = MboxClientStd::new(spool.as_path());
        client.lock.skip_dotlock = true;
        let probe = fs::write(spool.join("probe"), b"");
        let (temp, _) = temp_of(&client, "box");
        fs::set_permissions(&spool, fs::Permissions::from_mode(0o755)).unwrap();

        if probe.is_err() {
            assert!(Path::new(temp.as_str()).starts_with(env::temp_dir()));
        }
    }
}
