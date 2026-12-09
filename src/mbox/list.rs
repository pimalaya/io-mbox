//! # Mbox list
//!
//! I/O-free coroutine listing the mbox files of a store.
//!
//! The root is walked recursively. Every regular file is a mailbox, except
//! hidden files and the side files of other tools (`.lock` dotlocks,
//! Thunderbird `.msf` summaries). A directory named like a dotlock or a
//! summary is not walked, no name resolving into it. The spool, when set,
//! is listed as `INBOX` if it exists. A directory missing lists empty, a
//! root that is a file fails.
//!
//! Each directory is walked once, whatever symbolic links lead to it: the
//! walk tracks the canonical path of every directory it reaches, and a
//! link to a directory is followed last, only when it leads somewhere
//! new. A directory below the root is so listed under its own name, and a
//! link back into the tree cannot make the walk loop.

use core::{error::Error, fmt};

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};

use io_free::{
    fs::{
        FsError,
        dir::FsDirRead,
        path::{FsKind, FsPathCanonicalize, FsPathMeta},
    },
    io::Io,
    vocab::Yields,
};
use log::{debug, trace};

use crate::{
    coroutine::{MboxFsError, file_meta},
    mbox::Mbox,
    path::{MboxFsPath, MboxPath},
    store::{INBOX, LOCK, MSF, MboxStore},
};

/// Suffix of a file another tool keeps beside an mbox, no mailbox.
const LCK: &str = ".lck";

/// Failure causes of [`mbox_list`].
#[derive(Clone, Debug)]
pub enum MboxListError {
    /// The root is not a directory: a file, such as an mbox given as the
    /// root by mistake.
    NotDir(MboxFsPath),
    /// A filesystem request failed.
    Fs(MboxFsError),
}

impl fmt::Display for MboxListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotDir(path) => write!(f, "Mbox list failed: root {path} is not a directory"),
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxListError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotDir(_) => None,
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxFsError> for MboxListError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// What a directory entry is, for the walk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MboxListKind {
    /// A regular file, or a symbolic link to one.
    File,
    /// A directory.
    Dir,
    /// A symbolic link to a directory.
    DirLink,
    /// Anything else.
    Other,
}

/// The walk of a store: the directories left to read and the ones reached.
#[derive(Default)]
struct MboxListWalk {
    /// Directories left to read, each with its canonical path.
    dirs: VecDeque<(MboxFsPath, MboxFsPath)>,
    /// Links to a directory, resolved once no directory is left to read.
    links: VecDeque<MboxFsPath>,
    /// Canonical paths of the directories reached.
    reached: BTreeSet<MboxFsPath>,
}

impl MboxListWalk {
    /// Queues the directory at `path` unless `canonical` was reached.
    fn reach(&mut self, path: MboxFsPath, canonical: MboxFsPath) {
        if self.reached.insert(canonical.clone()) {
            self.dirs.push_back((path, canonical));
        }
    }
}

/// Lists the mailboxes of `store`.
pub async fn mbox_list<V>(io: Io<V>, store: &MboxStore) -> Result<BTreeSet<Mbox>, MboxListError>
where
    V: Yields<FsDirRead> + Yields<FsPathCanonicalize> + Yields<FsPathMeta>,
{
    let mut walk = MboxListWalk::default();
    let mut mboxes = BTreeSet::new();

    let root = store.root.clone();
    let canonical = canonicalize(io, &root).await?;
    walk.reach(root.clone(), canonical.unwrap_or(root));

    loop {
        if let Some((dir, canonical)) = walk.dirs.pop_front() {
            let Some(entries) = dir_read(io, &dir).await? else {
                if dir == store.root {
                    root_missing(io, &dir).await?;
                }

                continue;
            };

            for (path, kind) in entries {
                let Some(name) = path.file_name() else {
                    continue;
                };

                let side = name.ends_with(LOCK) || name.ends_with(MSF);

                if name.starts_with('.') || side {
                    continue;
                }

                match kind {
                    MboxListKind::Dir => {
                        let canonical = canonical.join(name);
                        walk.reach(path, canonical);
                    }
                    MboxListKind::DirLink => walk.links.push_back(path),
                    MboxListKind::File => {
                        if name.ends_with(LCK) || store.inbox.as_ref() == Some(&path) {
                            continue;
                        }

                        if let Some(name) = store.relative(&path) {
                            mboxes.insert(Mbox { name, path });
                        }
                    }
                    MboxListKind::Other => {}
                }
            }

            continue;
        }

        if let Some(link) = walk.links.pop_front() {
            if let Some(canonical) = canonicalize(io, &link).await? {
                walk.reach(link, canonical);
            }

            continue;
        }

        break;
    }

    if let Some(inbox) = &store.inbox
        && file_meta(io, inbox).await?.is_some()
    {
        let name = MboxPath::from(INBOX);
        let path = inbox.clone();
        mboxes.insert(Mbox { name, path });
    }

    debug!("listed mboxes");
    trace!("count: {}", mboxes.len());
    Ok(mboxes)
}

/// The canonical path of the directory at `path`, `None` when it does not
/// resolve.
async fn canonicalize<V: Yields<FsPathCanonicalize>>(
    io: Io<V>,
    path: &MboxFsPath,
) -> Result<Option<MboxFsPath>, MboxFsError> {
    match io.path_canonicalize(path.as_str()).await {
        Ok(canonical) => Ok(Some(MboxFsPath::from(canonical))),
        Err(FsError::Interrupted) => Err(MboxFsError::new(path, FsError::Interrupted)),
        Err(_) => Ok(None),
    }
}

/// Checks that the root `root`, which lists as missing, is: a root that is
/// a file or anything else but a directory fails, where a missing one
/// lists empty.
async fn root_missing<V: Yields<FsPathMeta>>(
    io: Io<V>,
    root: &MboxFsPath,
) -> Result<(), MboxListError> {
    match io.path_meta(root.as_str()).await {
        Ok(meta) if meta.kind != FsKind::Dir => Err(MboxListError::NotDir(root.clone())),
        Ok(_) | Err(FsError::NotFound) => Ok(()),
        Err(err) => Err(MboxFsError::new(root, err).into()),
    }
}

/// The entries of the directory at `path` by path, in order, `None` when
/// it is missing.
async fn dir_read<V: Yields<FsDirRead>>(
    io: Io<V>,
    path: &MboxFsPath,
) -> Result<Option<BTreeMap<MboxFsPath, MboxListKind>>, MboxFsError> {
    let entries = match io.dir_read(path.as_str()).await {
        Ok(entries) => entries,
        Err(FsError::NotFound) => return Ok(None),
        Err(err) => return Err(MboxFsError::new(path, err)),
    };

    let entries = entries.into_iter().map(|entry| {
        let kind = match (entry.kind, entry.link) {
            (FsKind::File, _) => MboxListKind::File,
            (FsKind::Dir, true) => MboxListKind::DirLink,
            (FsKind::Dir, false) => MboxListKind::Dir,
            (FsKind::Other | FsKind::Missing, _) => MboxListKind::Other,
        };

        (path.join(&entry.name), kind)
    });

    Ok(Some(entries.collect()))
}
