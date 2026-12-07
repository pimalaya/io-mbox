//! # mbox client surfaces
//!
//! Two traits carrying the coroutines as methods: implement one `run`
//! pumping a coroutine against your host, inherit every operation.
//! [`MboxClient`] blocks, [`MboxClientAsync`] returns futures; both fail
//! with [`MboxClientError`] and need no `std`, so a host of its own (a JNI
//! upcall bridge, an in-memory test double) builds with `client` alone.
//!
//! [`MboxClientStd`] (`std`) is the blocking implementation over
//! pimalaya-stream's hosts, offering the operations by mailbox name.
//!
//! [`MboxClientStd`]: crate::client::std::MboxClientStd

pub mod error;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod std;

use core::{future::Future, time::Duration};

use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::String,
    vec::Vec,
};

use io_free::io::Io;

use crate::{
    client::error::MboxClientError,
    coroutine::Mbox,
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
    index::{
        MboxIndex,
        sync::{MboxIndexSyncOptions, MboxIndexSyncOutput, mbox_index_sync},
    },
    lock::MboxLockOptions,
    mbox::{create::mbox_create, delete::mbox_delete, list::mbox_list, rename::mbox_rename},
    path::MboxFsPath,
    store::MboxStore,
};

/// The vocabulary token every client operation runs with.
pub const IO: Io<Mbox> = Io::new();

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
        /// [`MboxClientStd`]: crate::client::std::MboxClientStd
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
