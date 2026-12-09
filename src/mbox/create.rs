//! # Mbox create
//!
//! I/O-free coroutine creating an empty mbox file.

use core::{error::Error, fmt};

use alloc::{string::ToString, vec::Vec};

use io_free::{
    fs::{
        FsError,
        dir::FsDirCreate,
        file::{FsFileWrite, FsFileWriteMode, FsFileWriteParams},
    },
    io::Io,
    vocab::Yields,
};
use log::debug;

use crate::{coroutine::MboxFsError, path::MboxFsPath};

/// Failure causes of [`mbox_create`].
#[derive(Clone, Debug)]
pub enum MboxCreateError {
    /// A file already exists at the path.
    AlreadyExists(MboxFsPath),
    /// A filesystem request failed.
    Fs(MboxFsError),
}

impl fmt::Display for MboxCreateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists(path) => write!(f, "Mbox create failed: {path} already exists"),
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxCreateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::AlreadyExists(_) => None,
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxFsError> for MboxCreateError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// Creates an empty mbox file at `path`, and its parent directories.
pub async fn mbox_create<V>(io: Io<V>, path: &MboxFsPath) -> Result<(), MboxCreateError>
where
    V: Yields<FsDirCreate> + Yields<FsFileWrite>,
{
    if let Some(parent) = path.parent() {
        let created = io.dir_create(parent.as_str()).await;
        created.map_err(|err| MboxFsError::new(&parent, err))?;
    }

    let params = FsFileWriteParams {
        path: path.as_str().to_string(),
        bytes: Vec::new(),
        mode: FsFileWriteMode::CreateNew,
        private: false,
    };

    match io.file_write(params).await {
        Ok(()) => {
            debug!("mbox created");
            Ok(())
        }
        Err(FsError::AlreadyExists) => Err(MboxCreateError::AlreadyExists(path.clone())),
        Err(err) => Err(MboxFsError::new(path, err).into()),
    }
}
