//! I/O-free coroutine copying a byte range between two files, chunk by
//! chunk, so a rewrite never holds more than one chunk in memory.
//!
//! [`crate::entry::update`] copies the unchanged parts of an mbox to a
//! temporary file and back with it.

use core::{error::Error, fmt, mem};

use io_free::{
    fs::{FsFileReadRange, FsFileWriteRange},
    io::Io,
    vocab::Yields,
};

use crate::{
    coroutine::{MboxFsError, MboxNoTick, MboxReadTick, file_read_tick, file_write, replaced},
    path::MboxFsPath,
};

/// Failure causes of [`mbox_range_copy`].
#[derive(Clone, Debug)]
pub enum MboxRangeCopyError {
    /// The source ended before the range did.
    ShortRead {
        /// The source file.
        path: MboxFsPath,
        /// Where it ended.
        offset: u64,
    },
    /// A filesystem request failed.
    Fs(MboxFsError),
}

impl fmt::Display for MboxRangeCopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ShortRead { path, offset } => write!(
                f,
                "Mbox range copy failed: {path} ended at {offset}, before the range did"
            ),
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxRangeCopyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::ShortRead { .. } => None,
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxFsError> for MboxRangeCopyError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

/// A byte range of a file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxRange {
    /// The file.
    pub path: MboxFsPath,
    /// Start of the range.
    pub offset: u64,
}

/// Copies `len` bytes from the range `src` to the range `dst`, reading
/// `chunk_size` bytes at a time.
pub async fn mbox_range_copy<V>(
    io: Io<V>,
    src: &MboxRange,
    dst: &MboxRange,
    len: u64,
    chunk_size: usize,
) -> Result<(), MboxRangeCopyError>
where
    V: Yields<FsFileReadRange> + Yields<FsFileWriteRange>,
{
    let mut written = false;
    range_copy(io, &mut MboxNoTick, src, dst, len, chunk_size, &mut written).await
}

/// Copies `len` bytes from `src` to `dst`, ticking after each read and
/// setting `written` before each write to `dst`, which may write part of
/// its bytes; a write the host refused as the file replaced wrote nothing,
/// and leaves `written` as it was.
pub(crate) async fn range_copy<V, T>(
    io: Io<V>,
    tick: &mut T,
    src: &MboxRange,
    dst: &MboxRange,
    len: u64,
    chunk_size: usize,
    written: &mut bool,
) -> Result<(), MboxRangeCopyError>
where
    V: Yields<FsFileReadRange> + Yields<FsFileWriteRange>,
    T: MboxReadTick<V>,
{
    let chunk_size = chunk_size.max(1) as u64;
    let (mut from, mut to, mut remaining) = (src.offset, dst.offset, len);

    while remaining > 0 {
        let ask = chunk_size.min(remaining) as usize;
        let mut bytes = file_read_tick(io, tick, &src.path, from, ask).await?;

        if bytes.is_empty() {
            let path = src.path.clone();
            return Err(MboxRangeCopyError::ShortRead { path, offset: from });
        }

        let n = (bytes.len() as u64).min(remaining);
        bytes.truncate(n as usize);
        let wrote = mem::replace(written, true);

        if let Err(err) = file_write(io, &dst.path, to, bytes).await {
            if replaced(&err.source) {
                *written = wrote;
            }

            return Err(err.into());
        }

        from += n;
        to += n;
        remaining -= n;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use crate::{
        coroutine::script::{Ask, IO, Reply, host},
        path::MboxFsPath,
        range::*,
    };

    fn range(path: &str, offset: u64) -> MboxRange {
        MboxRange {
            path: MboxFsPath::new(path),
            offset,
        }
    }

    #[test]
    fn copies_in_chunks() {
        let src = b"0123456789";
        let mut dst = Vec::new();
        let (from, to) = (range("src", 2), range("dst", 0));
        let copy = mbox_range_copy(IO, &from, &to, 7, 3);
        host(copy, |ask| match ask {
            Ask::ReadRange { offset, len, .. } => {
                let start = offset as usize;
                Reply::Bytes(src[start..(start + len + 1).min(10)].to_vec())
            }
            Ask::WriteRange { offset, bytes, .. } => {
                assert_eq!(offset as usize, dst.len());
                dst.extend(bytes);
                Reply::Done
            }
            ask => panic!("unexpected {ask:?}"),
        })
        .unwrap();
        assert_eq!(dst, b"2345678");
    }

    #[test]
    fn short_reads_and_bad_replies_fail() {
        let (src, dst) = (range("src", 0), range("dst", 0));
        let copy = mbox_range_copy(IO, &src, &dst, 4, 3);
        let result = host(copy, |_| Reply::Bytes(Vec::new()));
        assert!(matches!(result, Err(MboxRangeCopyError::ShortRead { .. })));

        let (src, dst) = (range("src", 0), range("dst", 0));
        let copy = mbox_range_copy(IO, &src, &dst, 0, 3);
        host(copy, |ask| panic!("unexpected {ask:?}")).unwrap();

        let (src, dst) = (range("src", 0), range("dst", 0));
        let copy = mbox_range_copy(IO, &src, &dst, 4, 3);
        let result = host(copy, |_| Reply::not_found());
        assert!(matches!(result, Err(MboxRangeCopyError::Fs(err)) if err.path.as_str() == "src"));
    }
}
