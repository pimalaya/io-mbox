//! # Mbox rename
//!
//! I/O-free coroutine renaming an mbox file.
//!
//! Only the file moves: in the Thunderbird layout, the `.sbd` directory
//! holding its children keeps its name. The Thunderbird summary of the
//! source is removed, Thunderbird rebuilding one for the target.

use core::{error::Error, fmt};

use io_free::io::Io;
use io_fs::{FsAsk, FsIo};
use log::debug;

use crate::{
    coroutine::{MboxFsError, file_meta, file_remove},
    path::MboxFsPath,
    store::MSF,
};

/// Failure causes of [`mbox_rename`].
#[derive(Clone, Debug)]
pub enum MboxRenameError {
    /// The source does not exist.
    NotFound(MboxFsPath),
    /// The target already exists.
    AlreadyExists(MboxFsPath),
    /// A filesystem request failed.
    Fs(MboxFsError),
}

impl fmt::Display for MboxRenameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "Mbox rename failed: {path} not found"),
            Self::AlreadyExists(path) => write!(f, "Mbox rename failed: {path} already exists"),
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxRenameError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotFound(_) | Self::AlreadyExists(_) => None,
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxFsError> for MboxRenameError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// Renames the mbox file at `from` to `to`, refusing to overwrite another.
pub async fn mbox_rename<V: FsIo>(
    io: Io<V>,
    from: &MboxFsPath,
    to: &MboxFsPath,
) -> Result<(), MboxRenameError> {
    if file_meta(io, from).await?.is_none() {
        return Err(MboxRenameError::NotFound(from.clone()));
    }

    if file_meta(io, to).await?.is_some() {
        return Err(MboxRenameError::AlreadyExists(to.clone()));
    }

    if let Some(parent) = to.parent() {
        let created = io.dir_create(parent.as_str()).await;
        created.map_err(|err| MboxFsError::new(&parent, err))?;
    }

    let renamed = io.path_rename(from.as_str(), to.as_str()).await;
    renamed.map_err(|err| MboxFsError::new(from, err))?;
    debug!("mbox renamed");

    file_remove(io, &from.with_suffix(MSF)).await?;
    Ok(())
}
