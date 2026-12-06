//! I/O-free coroutine creating an empty mbox file.

use alloc::{string::ToString, vec::Vec};

use io_free::{
    fs::{FsDirCreate, FsError, FsFileWrite, FsFileWriteMode, FsFileWriteParams},
    io::Io,
    vocab::Yields,
};
use log::debug;
use thiserror::Error;

use crate::{coroutine::MboxFsError, path::MboxFsPath};

/// Failure causes of [`mbox_create`].
#[derive(Clone, Debug, Error)]
pub enum MboxCreateError {
    /// A file already exists at the path.
    #[error("Mbox create failed: {0} already exists")]
    AlreadyExists(MboxFsPath),
    /// A filesystem request failed.
    #[error(transparent)]
    Fs(#[from] MboxFsError),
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

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use io_free::fs::{FsError, FsFileWriteMode};

    use crate::{
        coroutine::script::{Ask, IO, Reply, script},
        mbox::create::*,
        path::MboxFsPath,
    };

    fn create_file(path: &str) -> Ask {
        Ask::FileWrite {
            path: path.into(),
            bytes: Vec::new(),
            mode: FsFileWriteMode::CreateNew,
            private: false,
        }
    }

    #[test]
    fn creates_parent_then_file() {
        let path = MboxFsPath::new("root/a");
        let steps = [
            (Ask::DirCreate("root".into()), Reply::Done),
            (create_file("root/a"), Reply::Done),
        ];
        script(mbox_create(IO, &path), &steps).unwrap();
    }

    #[test]
    fn refuses_existing_files() {
        let path = MboxFsPath::new("a");
        let steps = [(create_file("a"), Reply::Fail(FsError::AlreadyExists))];
        let result = script(mbox_create(IO, &path), &steps);
        assert!(matches!(result, Err(MboxCreateError::AlreadyExists(_))));

        let steps = [(create_file("a"), Reply::Fail(FsError::PermissionDenied))];
        let result = script(mbox_create(IO, &path), &steps);
        assert!(matches!(result, Err(MboxCreateError::Fs(_))));
    }
}
