//! I/O-free coroutine renaming an mbox file.
//!
//! Only the file moves: in the Thunderbird layout, the `.sbd` directory
//! holding its children keeps its name. The Thunderbird summary of the
//! source is removed, Thunderbird rebuilding one for the target.

use io_free::{fs::FsIo, io::Io};
use log::debug;
use thiserror::Error;

use crate::{
    coroutine::{MboxFsError, file_meta, file_remove},
    path::MboxFsPath,
    store::MSF,
};

/// Failure causes of [`mbox_rename`].
#[derive(Clone, Debug, Error)]
pub enum MboxRenameError {
    /// The source does not exist.
    #[error("Mbox rename failed: {0} not found")]
    NotFound(MboxFsPath),
    /// The target already exists.
    #[error("Mbox rename failed: {0} already exists")]
    AlreadyExists(MboxFsPath),
    /// A filesystem request failed.
    #[error(transparent)]
    Fs(#[from] MboxFsError),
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

#[cfg(test)]
mod tests {
    use crate::{
        coroutine::script::{Ask, IO, Reply, script},
        mbox::rename::*,
        path::MboxFsPath,
    };

    fn rename(from: &str, to: &str, steps: &[(Ask, Reply)]) -> Result<(), MboxRenameError> {
        let (from, to) = (MboxFsPath::new(from), MboxFsPath::new(to));
        script(mbox_rename(IO, &from, &to), steps)
    }

    #[test]
    fn renames_into_a_new_parent() {
        let steps = [
            (Ask::meta("a"), Reply::meta(0)),
            (Ask::meta("b"), Reply::not_found()),
            (
                Ask::Rename {
                    from: "a".into(),
                    to: "b".into(),
                },
                Reply::Done,
            ),
            (Ask::Remove("a.msf".into()), Reply::Done),
        ];
        rename("a", "b", &steps).unwrap();

        let steps = [
            (Ask::meta("a"), Reply::meta(0)),
            (Ask::meta("d/b"), Reply::not_found()),
            (Ask::DirCreate("d".into()), Reply::Done),
            (
                Ask::Rename {
                    from: "a".into(),
                    to: "d/b".into(),
                },
                Reply::Done,
            ),
            (Ask::Remove("a.msf".into()), Reply::not_found()),
        ];
        rename("a", "d/b", &steps).unwrap();
    }

    #[test]
    fn refuses_missing_sources_and_existing_targets() {
        let steps = [(Ask::meta("a"), Reply::not_found())];
        let result = rename("a", "b", &steps);
        assert!(matches!(result, Err(MboxRenameError::NotFound(_))));

        let steps = [
            (Ask::meta("a"), Reply::meta(0)),
            (Ask::meta("b"), Reply::meta(0)),
        ];
        let result = rename("a", "b", &steps);
        assert!(matches!(result, Err(MboxRenameError::AlreadyExists(_))));
    }
}
