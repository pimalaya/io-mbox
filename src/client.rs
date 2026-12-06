//! # mbox client surfaces
//!
//! Two traits and one implementation of them. [`MboxClient`] and
//! [`MboxClientAsync`] carry the coroutines as methods: implement one
//! `run` method that pumps a coroutine against your host, and inherit
//! every operation. [`MboxClientStd`] (`std` feature) is the opinionated
//! blocking implementation, answering the filesystem with
//! pimalaya-stream's [`FsHost`], the locks with [`MboxLockHost`] and the
//! clock with pimalaya-stream's [`TimeHost`], and offering the operations
//! by mailbox name through its [`MboxStore`].
//!
//! The traits and their error need no `std`: a host of its own (a JNI
//! upcall bridge, an in-memory test double) builds with the `client`
//! feature alone.
//!
//! [`FsHost`]: pimalaya_stream::fs::FsHost
//! [`TimeHost`]: pimalaya_stream::time::TimeHost
//! [`MboxLockHost`]: crate::lock::host::MboxLockHost

use core::{error::Error, fmt, future::Future, time::Duration};

use alloc::{
    boxed::Box,
    collections::{BTreeMap, BTreeSet},
    string::String,
    vec::Vec,
};

#[cfg(feature = "std")]
use core::pin::{Pin, pin};

#[cfg(feature = "std")]
use alloc::string::ToString;

#[cfg(feature = "std")]
use std::{
    env,
    fs::File,
    io::Read,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use io_free::io::Io;
#[cfg(feature = "std")]
use io_free::{
    buffer::ReadBuffer,
    pump::{Pump, PumpState},
};
#[cfg(feature = "std")]
use pimalaya_stream::{fs::FsHost, time::TimeHost};

use crate::{
    coroutine::Mbox,
    entry::{
        MboxEntry, MboxFullEntry,
        append::{
            MboxEntryAppendError, MboxEntryAppendItem, MboxEntryAppendOptions, mbox_entry_append,
        },
        copy::{MboxEntryCopyError, MboxEntryCopyOptions, mbox_entry_copy},
        get::{MboxEntryGetError, MboxEntryGetOptions, mbox_entry_get},
        r#move::{MboxEntryMoveError, MboxEntryMoveOptions, MboxEntryMoveOutput, mbox_entry_move},
        update::{
            MboxEntryUpdateEdit, MboxEntryUpdateError, MboxEntryUpdateOptions,
            MboxEntryUpdateOutput, mbox_entry_update,
        },
    },
    index::{
        MboxIndex,
        sync::{MboxIndexSyncError, MboxIndexSyncOptions, MboxIndexSyncOutput, mbox_index_sync},
    },
    lock::{MboxLockOptions, acquire::MboxLockAcquireError, release::MboxLockReleaseError},
    mbox::{
        create::{MboxCreateError, mbox_create},
        delete::{MboxDeleteError, mbox_delete},
        list::{MboxListError, mbox_list},
        rename::{MboxRenameError, mbox_rename},
    },
    path::MboxFsPath,
    range::MboxRangeCopyError,
    store::MboxStore,
};
#[cfg(feature = "std")]
use crate::{
    coroutine::MboxYield,
    format::MboxFormat,
    from_line::{HEAD_LEN, MboxFromLine},
    lock::host::MboxLockHost,
    path::MboxPath,
    scan::MboxScannerOptions,
};

/// Failure causes returned by a [`MboxClient`] or a [`MboxClientAsync`].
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
    /// The range copy coroutine failed.
    RangeCopy(MboxRangeCopyError),
    /// The lock acquire coroutine failed.
    LockAcquire(MboxLockAcquireError),
    /// The lock release coroutine failed.
    LockRelease(MboxLockReleaseError),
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
    /// The host failed on its own, outside any request it answered.
    Transport(Box<dyn Error + Send + Sync>),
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
            Self::RangeCopy(err) => Some(err),
            Self::LockAcquire(err) => Some(err),
            Self::LockRelease(err) => Some(err),
            Self::MboxCreate(err) => Some(err),
            Self::MboxDelete(err) => Some(err),
            Self::MboxList(err) => Some(err),
            Self::MboxRename(err) => Some(err),
            Self::Transport(err) => Some(&**err),
            Self::InvalidName(_) | Self::MessageNotFound(_) => None,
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

impl From<MboxRangeCopyError> for MboxClientError {
    fn from(err: MboxRangeCopyError) -> Self {
        Self::RangeCopy(err)
    }
}

impl From<MboxLockAcquireError> for MboxClientError {
    fn from(err: MboxLockAcquireError) -> Self {
        Self::LockAcquire(err)
    }
}

impl From<MboxLockReleaseError> for MboxClientError {
    fn from(err: MboxLockReleaseError) -> Self {
        Self::LockRelease(err)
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

impl MboxClientError {
    /// The lock error a write failed with, whichever write it was.
    fn lock(&self) -> Option<&MboxLockAcquireError> {
        match self {
            Self::EntryAppend(err) => err.lock(),
            Self::EntryUpdate(err) => err.lock(),
            Self::EntryCopy(err) => err.lock(),
            Self::EntryMove(err) => err.lock(),
            Self::MboxDelete(err) => err.lock(),
            Self::LockAcquire(err) => Some(err),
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
            | Self::RangeCopy(_)
            | Self::LockAcquire(_)
            | Self::LockRelease(_)
            | Self::MboxCreate(_)
            | Self::MboxDelete(_)
            | Self::MboxList(_)
            | Self::MboxRename(_)
            | Self::InvalidName(_)
            | Self::MessageNotFound(_)
            | Self::Transport(_) => None,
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
            | Self::RangeCopy(_)
            | Self::LockAcquire(_)
            | Self::LockRelease(_)
            | Self::MboxCreate(_)
            | Self::MboxDelete(_)
            | Self::MboxList(_)
            | Self::MboxRename(_)
            | Self::InvalidName(_)
            | Self::MessageNotFound(_)
            | Self::Transport(_) => None,
        }
    }
}

/// Emits the [`MboxClient`] and [`MboxClientAsync`] surfaces from a single
/// list of delegations.
///
/// Both traits carry the same one-line bodies, differing only in whether
/// they hand back a value or a future. Writing them twice is how two
/// implementations of one thing drift apart, so the list is written once
/// and expanded twice.
macro_rules! mbox_client_methods {
    (
        $(
            $(#[$meta:meta])*
            fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $out:ty {
                $coroutine:expr
            }
        )*
    ) => {
        /// Blocking mbox surface: implement [`run`] and inherit every
        /// operation.
        ///
        /// [`MboxClientStd`] implements it over pimalaya-stream's hosts
        /// (`std` feature); a caller whose host is its own (an
        /// application's vocabulary, a JNI upcall bridge, an in-memory test
        /// double) implements the same one method and gets the rest.
        ///
        /// The operations are coroutines over the [`Mbox`] vocabulary,
        /// given paths rather than mailbox names: [`MboxStore::resolve`]
        /// turns a name into its path. A write takes the wall clock, the
        /// time since the Unix epoch, as `now`.
        ///
        /// [`run`] takes any future, as io-free pumps them: a coroutine of
        /// another vocabulary, or a future that is no coroutine at all,
        /// compiles and panics at its first resume. The operations below
        /// run over [`Mbox`] only.
        ///
        /// A run that fails, or that the host interrupted, may leave the
        /// locks its coroutine took: an implementation removes the dotlocks
        /// it created and closes the files it locked
        /// ([`MboxLockHost::abort`]). A coroutine that failed otherwise
        /// released them itself.
        ///
        /// The trait is not dyn-compatible, because [`run`] is generic.
        ///
        /// [`run`]: Self::run
        /// [`MboxLockHost::abort`]: crate::lock::host::MboxLockHost::abort
        pub trait MboxClient {
            /// Runs a coroutine to completion, answering its filesystem,
            /// lock and time requests against the host.
            fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, MboxClientError>
            where
                F: Future<Output = Result<T, E>>,
                MboxClientError: From<E>;

            $(
                $(#[$meta])*
                fn $name(&mut self, $($arg: $ty),*) -> Result<$out, MboxClientError> {
                    self.run($coroutine)
                }
            )*
        }

        /// Async mbox surface, the [`MboxClient`] twin for callers whose
        /// host is a future.
        ///
        /// The coroutines know nothing of the runtime: [`run`] answers
        /// their requests with the host's own futures between two resumes.
        /// The `Send` bounds keep every operation spawnable: a plain
        /// `async fn` in a trait cannot promise that the future it returns
        /// is `Send`, so the return types are spelled out as
        /// `impl Future<..> + Send`, with `Send` as a supertrait so
        /// `&mut Self` carries through. [`MboxClient`] carries no such
        /// bound: a blocking call returns a value, and requiring `Send`
        /// there would exclude a client built on a thread-affine handle.
        ///
        /// [`run`]: Self::run
        pub trait MboxClientAsync: Send {
            /// Runs a coroutine to completion, answering its filesystem,
            /// lock and time requests against the host.
            fn run<F, T, E>(
                &mut self,
                coroutine: F,
            ) -> impl Future<Output = Result<T, MboxClientError>> + Send
            where
                F: Future<Output = Result<T, E>> + Send,
                T: Send,
                E: Send,
                MboxClientError: From<E>;

            $(
                $(#[$meta])*
                fn $name(
                    &mut self,
                    $($arg: $ty),*
                ) -> impl Future<Output = Result<$out, MboxClientError>> + Send {
                    async move { self.run($coroutine).await }
                }
            )*
        }
    };
}

/// The vocabulary token every client operation runs with.
pub const IO: Io<Mbox> = Io::new();

mbox_client_methods! {
    /// Creates an empty mbox file at `path`, and its parent directories.
    fn mbox_create(path: &MboxFsPath) -> () {
        mbox_create(IO, path)
    }

    /// Deletes the mbox file at `path`, under the locks of `opts`.
    fn mbox_delete(path: &MboxFsPath, opts: &MboxLockOptions, now: Duration) -> () {
        mbox_delete(IO, path, opts, now)
    }

    /// Lists the mailboxes of `store`.
    fn mbox_list(store: &MboxStore) -> BTreeSet<crate::mbox::Mbox> {
        mbox_list(IO, store)
    }

    /// Renames the mbox file at `from` to `to`, refusing to overwrite
    /// another.
    fn mbox_rename(from: &MboxFsPath, to: &MboxFsPath) -> () {
        mbox_rename(IO, from, to)
    }

    /// Brings `index`, if any, up to date with the mbox at `path`.
    fn index_sync(
        path: &MboxFsPath,
        index: Option<MboxIndex>,
        opts: &MboxIndexSyncOptions,
    ) -> MboxIndexSyncOutput {
        mbox_index_sync(IO, path, index, opts)
    }

    /// Reads the message of `entry` in the mbox at `path`.
    fn entry_get(
        path: &MboxFsPath,
        entry: &MboxEntry,
        opts: &MboxEntryGetOptions,
    ) -> MboxFullEntry {
        mbox_entry_get(IO, path, entry, opts)
    }

    /// Appends `items` to the mbox at `path`, under lock.
    fn entry_append(
        path: &MboxFsPath,
        items: &[MboxEntryAppendItem],
        opts: &MboxEntryAppendOptions,
        now: Duration,
    ) -> Vec<MboxEntry> {
        mbox_entry_append(IO, path, items, opts, now)
    }

    /// Rewrites flags and removes messages of the mbox at `path`, under
    /// lock.
    fn entry_update(
        path: &MboxFsPath,
        edits: &BTreeMap<String, MboxEntryUpdateEdit>,
        index: Option<MboxIndex>,
        opts: &MboxEntryUpdateOptions,
        now: Duration,
    ) -> MboxEntryUpdateOutput {
        mbox_entry_update(IO, path, edits, index, opts, now)
    }

    /// Copies `entries` of the mbox at `from` to the end of the mbox at
    /// `to`.
    fn entry_copy(
        from: &MboxFsPath,
        to: &MboxFsPath,
        entries: &[MboxEntry],
        opts: &MboxEntryCopyOptions,
        now: Duration,
    ) -> Vec<MboxEntry> {
        mbox_entry_copy(IO, from, to, entries, opts, now)
    }

    /// Moves `entries` of the mbox at `from` to the end of the mbox at
    /// `to`, syncing `index`, the index of `from`, before the removal.
    fn entry_move(
        from: &MboxFsPath,
        to: &MboxFsPath,
        entries: &[MboxEntry],
        index: Option<MboxIndex>,
        opts: &MboxEntryMoveOptions,
        now: Duration,
    ) -> MboxEntryMoveOutput {
        mbox_entry_move(IO, from, to, entries, index, opts, now)
    }
}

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
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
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

#[cfg(feature = "std")]
impl MboxClient for MboxClientStd {
    fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, MboxClientError>
    where
        F: Future<Output = Result<T, E>>,
        MboxClientError: From<E>,
    {
        self.exec(coroutine)
    }
}

#[cfg(feature = "std")]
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

/// Runs a coroutine over [`Mbox`] to completion, each request answered by
/// a host of its own, and cleans up after a failure.
///
/// The coroutine comes behind a trait object, so this loop compiles once
/// per output type, not once per operation.
#[cfg(feature = "std")]
fn pump<T, E>(coroutine: Pin<&mut dyn Future<Output = Result<T, E>>>) -> Result<T, E> {
    let mut fs = FsHost::new();
    let mut locks = MboxLockHost::new();
    let time = TimeHost::new();
    let mut buffer = ReadBuffer::new(PUMP_BUFFER_SIZE, PUMP_BUFFER_SIZE);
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

/// The size of the read buffer a pump needs, which no mbox request uses.
#[cfg(feature = "std")]
const PUMP_BUFFER_SIZE: usize = 16;

/// The wall clock, the time since the Unix epoch.
#[cfg(feature = "std")]
fn now() -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default()
}

/// Whether the file at `path` opens an mbox, `true` when it cannot be
/// read.
#[cfg(feature = "std")]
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

#[cfg(all(test, feature = "std"))]
mod tests {
    use core::{
        error::Error,
        future::{Future, poll_fn},
        pin::pin,
    };

    use alloc::{
        boxed::Box,
        collections::BTreeMap,
        format,
        string::{String, ToString},
        vec::Vec,
    };

    use std::{
        env, fs,
        io::{Seek, SeekFrom, Write},
        path::Path,
    };

    use io_free::{
        buffer::ReadBuffer,
        fs::{FsError, FsFileReadRange, FsYield},
        pump::{Pump, PumpState},
        vocab::Yields,
    };
    use pimalaya_stream::{fs::FsHost, time::TimeHost};
    use tempfile::tempdir;

    use crate::{
        client::*,
        coroutine::{Mbox, MboxYield},
        entry::{
            append::{MboxEntryAppendError, MboxEntryAppendItem, MboxEntryAppendOptions},
            r#move::MboxEntryMoveError,
            update::{
                MboxEntryUpdateEdit, MboxEntryUpdateError, MboxEntryUpdateOptions,
                MboxEntryUpdateOutput,
            },
        },
        lock::{
            MboxLockOptions, MboxLocksYield,
            acquire::{MboxLockAcquireError, mbox_lock_acquire},
            host::MboxLockHost,
        },
        mbox::{delete::MboxDeleteError, list::MboxListError},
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
        let mut buffer = ReadBuffer::new(16, 16);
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

    #[test]
    fn abort_removes_dotlocks_and_keeps_a_temp_file_being_copied_back() {
        let tmp = tempdir().unwrap();
        let mut client = MboxClientStd::new(tmp.path());
        let mbox = client.mbox_resolve("box").unwrap();
        fs::write(mbox.as_str(), MBOX).unwrap();
        let dotlock = tmp.path().join("box.lock");

        let failing = async {
            let opts = MboxLockOptions::default();
            let lock = mbox_lock_acquire(IO, &mbox, &opts, now()).await?;
            assert!(lock.dotlock && lock.fcntl);
            assert!(fs::exists(&dotlock).unwrap());
            Err::<(), _>(MboxLockAcquireError::FcntlBusy(mbox.clone()))
        };
        let err = client.exec(failing).unwrap_err();
        assert!(err.lock_busy().is_some());
        assert!(!fs::exists(&dotlock).unwrap());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            client.chunk_size = Some(8);
            let index = client.index_sync_by_name("box", None).unwrap().index;
            let edits =
                BTreeMap::from([(index.entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
            let opts = MboxEntryUpdateOptions {
                chunk_size: client.chunk_size,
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

            let update = async {
                let mut update = pin!(mbox_entry_update(IO, &mbox, &edits, None, &opts, now()));
                poll_fn(|cx| {
                    cut_half_way();
                    update.as_mut().poll(cx)
                })
                .await
            };
            let result = client.exec(update);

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
    fn temps(dir: &Path) -> Vec<std::path::PathBuf> {
        let entries = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path());
        let temps = entries.filter(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            name.starts_with(".io-mbox-")
        });
        temps.collect()
    }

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

    /// Runs `coroutine` as [`MboxClientStd`] does, with `fs` and `locks`,
    /// telling `hook` of every request, without the abort of a failed run.
    fn hooked<F: Future>(
        coroutine: F,
        fs: &mut FsHost,
        locks: &mut MboxLockHost,
        mut hook: impl FnMut(Hook<'_>) -> bool,
    ) -> F::Output {
        let coroutine = pin!(coroutine);
        let time = TimeHost::new();
        let mut buffer = ReadBuffer::new(16, 16);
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
                        MboxYield::Fs(ask) => fs.answer(ask, answer),
                        MboxYield::Locks(ask) => locks.answer(fs, ask, answer),
                        MboxYield::Now(()) => time.answer_now(answer),
                        MboxYield::Sleep(duration) => time.answer_sleep(duration, answer),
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

        let client = MboxClientStd::new(tmp.path());
        let index = client.index_sync_by_name("box", None).unwrap().index;
        let edits = BTreeMap::from([(index.entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            chunk_size: Some(16),
            ..Default::default()
        };

        let mut fs_host = FsHost::new();
        let mut locks = MboxLockHost::new();
        let mut replaced = false;
        let mut then = false;
        let update = mbox_entry_update(IO, &mbox, &edits, None, &opts, now());

        let result = hooked(update, &mut fs_host, &mut locks, |hook| {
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
        assert!(!fs_host.release(mbox.as_str()), "the locked file is closed");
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
        let mut fs_host = FsHost::new();
        let mut locks = MboxLockHost::new();
        let mut locked = false;
        let append = mbox_entry_append(IO, &mbox, &items, &opts, now());

        let result = hooked(append, &mut fs_host, &mut locks, |hook| {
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

        let client = MboxClientStd::new(tmp.path());
        let index = client.index_sync_by_name("box", None).unwrap().index;
        let edits = BTreeMap::from([(index.entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            chunk_size: Some(16),
            ..Default::default()
        };

        let mut fs_host = FsHost::new();
        let mut locks = MboxLockHost::new();
        let mut temp_written = false;
        let update = mbox_entry_update(IO, &mbox, &edits, None, &opts, now());

        let result = hooked(update, &mut fs_host, &mut locks, |hook| match hook {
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
        locks.abort(&mut fs_host);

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

        let mut client = MboxClientStd::new(tmp.path());
        client.lock.stale_secs = Some(u64::MAX);
        client.lock.timeout_secs = Some(0);
        let result = client.entry_append_by_name("box", vec![Default::default()]);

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

        let client = MboxClientStd::new(root.as_path());
        let result = client.mbox_list_readable();
        assert!(
            matches!(
                &result,
                Err(MboxClientError::MboxList(MboxListError::NotDir(_)))
            ),
            "{result:?}"
        );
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
            MboxClientError::EntryMove(MboxEntryMoveError::Copy(
                crate::entry::copy::MboxEntryCopyError::Append(append),
            )),
            MboxClientError::EntryMove(MboxEntryMoveError::Update(update)),
            MboxClientError::MboxDelete(MboxDeleteError::Lock(busy.clone())),
            MboxClientError::LockAcquire(busy),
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
        let mut fs_host = FsHost::new();
        let mut locks = MboxLockHost::new();
        let mut locked = false;

        hooked(coroutine, &mut fs_host, &mut locks, |hook| {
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

        let client = MboxClientStd::new(tmp.path());
        let entries = client
            .index_sync_by_name("src", None)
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
                MboxClientError::EntryCopy(MboxEntryCopyError::Append(
                    MboxEntryAppendError::Replaced(_)
                ))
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
                MboxClientError::EntryMove(MboxEntryMoveError::Update(
                    MboxEntryUpdateError::Replaced(_)
                ))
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
        let mut fs_host = FsHost::new();
        let mut locks = MboxLockHost::new();
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(path.as_str())
            .unwrap();
        let mut sender = b'a';
        let mut scanning = false;

        hooked(coroutine, &mut fs_host, &mut locks, |hook| {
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

        let client = MboxClientStd::new(tmp.path());
        let entries = client
            .index_sync_by_name("src", None)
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
                MboxClientError::EntryUpdate(MboxEntryUpdateError::Sync(
                    MboxIndexSyncError::Changing(_)
                ))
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

        let err = client.index_sync_by_name("missing", None).unwrap_err();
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

        let mut client = MboxClientStd::new(root);
        client.store.inbox = Some(MboxFsPath::from(root.join("spool")));
        let names: Vec<String> = client
            .mbox_list_readable()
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

        let mut client = MboxClientStd::new(root.as_path());
        client.store.inbox = Some(MboxFsPath::from(tmp.path().join("spool")));
        assert!(client.mbox_list_readable().unwrap().is_empty());
    }
}
