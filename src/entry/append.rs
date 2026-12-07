//! I/O-free coroutine appending messages to an mbox.
//!
//! The file is locked, padded so the previous message ends with a blank
//! line, then each message is written as a `From_` line, its header with
//! the flag fields replaced (plus a `Content-Length` for the mboxcl
//! variants), its quoted body and a separator. The whole batch goes out
//! in one positioned write at the end of the file, once it is scanned
//! back: a message that would not read back as one entry, with the
//! scanner options given, fails the append before the write. A write
//! that fails leaves the file at its former length: the host restores it
//! ([`FsFileWriteRange`](io_free::fs::FsFileWriteRange)).
//!
//! Messages are stored with LF line endings, as MTAs deliver them: a
//! CRLF message is converted. Other readers do not take a CRLF `From_`
//! line for a separator, and GNU mailutils rewrites such a file with the
//! line quoted, merging the message into the previous one.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_mbox::{client::MboxClientStd, entry::append::MboxEntryAppendItem};
//!
//! let client = MboxClientStd::new("/path/to/mail");
//! let item = MboxEntryAppendItem {
//!     contents: b"Subject: hello\n\nworld\n".to_vec(),
//!     ..Default::default()
//! };
//! let entries = client.entry_append_by_name("archive", vec![item]).unwrap();
//!
//! println!("appended {}", entries[0].id);
//! ```

use core::{error::Error, fmt, time::Duration};

use alloc::{string::String, vec::Vec};

use io_free::io::Io;
use log::{debug, trace};

use crate::{
    coroutine::{
        MboxFsError, MboxWallClock, MboxWriteIo, file_meta, file_read, file_sync, file_write,
        mbox_replaced,
    },
    entry::MboxEntry,
    flag::{FLAG_FIELDS, MboxFlags},
    format::MboxFormat,
    from_line::{HEAD_LEN, MboxFromLine},
    header,
    lock::{
        MboxLockOptions,
        acquire::{MboxLockAcquireError, lock_acquire},
        mbox_lock_release_after,
        release::MboxLockReleaseError,
    },
    path::MboxFsPath,
    scan::{MboxScanner, MboxScannerOptions},
};

/// Failure causes of [`mbox_entry_append`].
#[derive(Clone, Debug)]
pub enum MboxEntryAppendError {
    /// The mbox does not exist.
    NotFound(MboxFsPath),
    /// The file is not empty and does not open on a `From_` line.
    NotMbox(MboxFsPath),
    /// The message at this index would not read back as one message.
    Unreadable(usize),
    /// Another program renamed, removed or replaced the mbox while it was
    /// locked: the request that found it out wrote nothing, and the append
    /// stopped there.
    Replaced(MboxFsPath),
    /// The locks could not be taken.
    Lock(MboxLockAcquireError),
    /// The locks could not be released.
    Unlock(MboxLockReleaseError),
    /// A filesystem request failed.
    Fs(MboxFsError),
}

impl fmt::Display for MboxEntryAppendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "Mbox message append failed: {path} not found"),
            Self::NotMbox(path) => write!(
                f,
                "Mbox message append failed: {path} is not an mbox, it does not open on a From_ line"
            ),
            Self::Unreadable(i) => write!(
                f,
                "Mbox message append failed: message {i} would not read back as one message"
            ),
            Self::Replaced(path) => write!(
                f,
                "Mbox message append failed: {path} was replaced by another program while locked"
            ),
            Self::Lock(err) => fmt::Display::fmt(err, f),
            Self::Unlock(err) => fmt::Display::fmt(err, f),
            Self::Fs(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for MboxEntryAppendError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotFound(_) | Self::NotMbox(_) | Self::Unreadable(_) | Self::Replaced(_) => None,
            Self::Lock(err) => err.source(),
            Self::Unlock(err) => err.source(),
            Self::Fs(err) => err.source(),
        }
    }
}

impl From<MboxLockAcquireError> for MboxEntryAppendError {
    fn from(err: MboxLockAcquireError) -> Self {
        Self::Lock(err)
    }
}

impl From<MboxLockReleaseError> for MboxEntryAppendError {
    fn from(err: MboxLockReleaseError) -> Self {
        Self::Unlock(err)
    }
}

impl From<MboxFsError> for MboxEntryAppendError {
    fn from(err: MboxFsError) -> Self {
        Self::Fs(err)
    }
}

impl MboxEntryAppendError {
    /// The lock error this append failed with, if any.
    pub fn lock(&self) -> Option<&MboxLockAcquireError> {
        match self {
            Self::Lock(err) => Some(err),
            _ => None,
        }
    }

    /// The mbox this append found replaced behind its locks, if any.
    pub fn mbox_replaced(&self) -> Option<&MboxFsPath> {
        match self {
            Self::Replaced(path) => Some(path),
            Self::NotFound(_)
            | Self::NotMbox(_)
            | Self::Unreadable(_)
            | Self::Lock(_)
            | Self::Unlock(_)
            | Self::Fs(_) => None,
        }
    }
}

/// A message to append.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxEntryAppendItem {
    /// The raw message, unquoted, without `From_` line. CRLF line endings
    /// are stored as LF.
    pub contents: Vec<u8>,
    /// Flags to store, replacing any flag field the message carries.
    pub flags: MboxFlags,
    /// Envelope sender for the `From_` line. Unset, it is taken from the
    /// `Return-Path` or `From` field, else `MAILER-DAEMON`.
    pub sender: Option<String>,
    /// Delivery date for the `From_` line, seconds since the Unix epoch.
    /// Unset, the wall clock the append was given.
    pub timestamp: Option<i64>,
}

/// Options of [`mbox_entry_append`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxEntryAppendOptions {
    /// Format to write in, mboxrd when unset.
    pub format: MboxFormat,
    /// Locks to take.
    pub lock: MboxLockOptions,
    /// Scanner options the returned entries are produced with.
    pub scanner: MboxScannerOptions,
}

/// Appends `items` to the mbox at `path`, under lock.
///
/// `now` is the wall clock, the time since the Unix epoch: the date of a
/// `From_` line an item gives none, and what a busy dotlock's age is
/// judged against.
///
/// The returned entries carry content ids. A message already present
/// in the file gets the id of its first copy rather than a numbered one:
/// sync the index for exact ids.
pub async fn mbox_entry_append<V: MboxWriteIo>(
    io: Io<V>,
    path: &MboxFsPath,
    items: &[MboxEntryAppendItem],
    opts: &MboxEntryAppendOptions,
    now: Duration,
) -> Result<Vec<MboxEntry>, MboxEntryAppendError> {
    let mut clock = MboxWallClock::start(io, now, &opts.lock).await;
    entry_append(io, path, items, opts, &mut clock).await
}

/// Appends as [`mbox_entry_append`] does, the wall clock read from `clock`,
/// which the coroutine given it started.
pub(crate) async fn entry_append<V: MboxWriteIo>(
    io: Io<V>,
    path: &MboxFsPath,
    items: &[MboxEntryAppendItem],
    opts: &MboxEntryAppendOptions,
    clock: &mut MboxWallClock,
) -> Result<Vec<MboxEntry>, MboxEntryAppendError> {
    if file_meta(io, path).await?.is_none() {
        return Err(MboxEntryAppendError::NotFound(path.clone()));
    }

    let lock = lock_acquire(io, path, &opts.lock, clock).await?;
    let result = append(io, path, items, opts, clock.given()).await;

    let result = result.map_err(|err| match err {
        MboxEntryAppendError::Fs(err) if mbox_replaced(&err, path) => {
            MboxEntryAppendError::Replaced(path.clone())
        }
        err => err,
    });

    mbox_lock_release_after(io, &lock, result).await
}

/// Appends under lock.
async fn append<V: MboxWriteIo>(
    io: Io<V>,
    path: &MboxFsPath,
    items: &[MboxEntryAppendItem],
    opts: &MboxEntryAppendOptions,
    now: Duration,
) -> Result<Vec<MboxEntry>, MboxEntryAppendError> {
    let Some(meta) = file_meta(io, path).await? else {
        return Err(MboxEntryAppendError::NotFound(path.clone()));
    };

    let size = meta.size;

    if size > 0 {
        let head = file_read(io, path, 0, size.min(HEAD_LEN) as usize).await?;

        if !MboxFromLine::opens_mbox(&head) {
            return Err(MboxEntryAppendError::NotMbox(path.clone()));
        }
    }

    let len = size.min(3);
    let tail = file_read(io, path, size - len, len as usize).await?;

    let mut bytes = Vec::new();

    if size > 0 {
        if !tail.ends_with(b"\n") {
            bytes.push(b'\n');
        }

        if !tail.ends_with(b"\n\n") && !tail.ends_with(b"\n\r\n") {
            bytes.push(b'\n');
        }
    }

    let pad = bytes.len();
    let now = now.as_secs() as i64;
    let mut starts = Vec::with_capacity(items.len());

    for item in items {
        starts.push(size + bytes.len() as u64);
        bytes.extend(render(item, opts.format, now));
    }

    let mut scanner = MboxScanner::new(size + pad as u64, opts.scanner.clone());
    let mut entries = scanner.feed(&bytes[pad..]);
    entries.extend(scanner.finish());

    if let Some(i) = unreadable(&entries, &starts) {
        return Err(MboxEntryAppendError::Unreadable(i));
    }

    trace!("bytes: {}", bytes.len());
    file_write(io, path, size, bytes).await?;
    file_sync(io, path).await?;

    debug!("appended mbox messages");
    trace!("count: {}", entries.len());
    Ok(entries)
}

/// The first message, by index, whose rendered bytes starting at `starts`
/// do not read back as exactly one of `entries`, opening on its own
/// `From_` line.
fn unreadable(entries: &[MboxEntry], starts: &[u64]) -> Option<usize> {
    let mut offsets = entries.iter().map(|entry| entry.offset).peekable();

    (0..starts.len()).find(|i| {
        let next = starts.get(i + 1).copied().unwrap_or(u64::MAX);
        let opened = offsets.next_if_eq(&starts[*i]).is_some();
        !opened || offsets.peek().is_some_and(|offset| *offset < next)
    })
}

/// Renders one message as stored: `From_` line, header, quoted body and
/// separator.
///
/// mbox is an LF format, as MTAs deliver it: a reader that meets a CRLF
/// `From_` line takes it for body text, and a rewrite then quotes it,
/// merging the message into the previous one.
pub(crate) fn render(item: &MboxEntryAppendItem, format: MboxFormat, now: i64) -> Vec<u8> {
    let contents = to_lf(&item.contents);

    let header_end = header_end(&contents);
    let (head, rest) = contents.split_at(header_end);
    let eol: &[u8] = b"\n";

    let sender = item.sender.clone().unwrap_or_else(|| {
        header::find(head, "Return-Path")
            .or_else(|| header::find(head, "From"))
            .and_then(|value| header::addr_spec(&value))
            .unwrap_or_default()
    });
    let timestamp = item.timestamp.unwrap_or(now);

    let mut dropped: Vec<&str> = FLAG_FIELDS.to_vec();
    if format.has_content_length() {
        dropped.push("content-length");
    }

    let mut head = strip_fields(head, &dropped);
    if !head.is_empty() && !head.ends_with(b"\n") {
        head.extend_from_slice(eol);
    }
    head.extend(item.flags.to_header(false));

    let mut body = if rest.is_empty() {
        eol.to_vec()
    } else {
        rest.to_vec()
    };
    if !body.ends_with(b"\n") {
        body.extend_from_slice(eol);
    }

    let mut out = MboxFromLine::format(&sender, timestamp);

    let body = format.escape(&body);
    out.extend(format.escape(&head));
    if format.has_content_length() {
        let len = body.len() - 1;
        out.extend_from_slice(format!("Content-Length: {len}").as_bytes());
        out.extend_from_slice(eol);
    }
    out.extend(body);
    out.extend_from_slice(eol);
    out
}

/// Turns every CRLF line ending into LF, a lone CR being left alone.
fn to_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut iter = bytes.iter().peekable();
    while let Some(byte) = iter.next() {
        if *byte == b'\r' && iter.peek() == Some(&&b'\n') {
            continue;
        }
        out.push(*byte);
    }
    out
}

/// Offset where the header of `contents` ends: right after the newline
/// ending its last field, so the blank line starts the rest.
fn header_end(contents: &[u8]) -> usize {
    let mut offset = 0;
    for line in contents.split_inclusive(|b| *b == b'\n') {
        if header::trim_eol(line).is_empty() && line.ends_with(b"\n") {
            return offset;
        }
        offset += line.len();
    }
    contents.len()
}

/// Removes the fields named in `names` (lowercase) from a header block,
/// continuation lines included.
pub(crate) fn strip_fields(head: &[u8], names: &[&str]) -> Vec<u8> {
    let mut out = Vec::with_capacity(head.len());
    let mut dropping = false;
    for line in head.split_inclusive(|b| *b == b'\n') {
        if !matches!(line.first(), Some(b' ' | b'\t')) {
            dropping = header::field_name(line).is_some_and(|name| {
                let name = String::from_utf8_lossy(name).to_ascii_lowercase();
                names.contains(&name.as_str())
            });
        }
        if !dropping {
            out.extend_from_slice(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use core::time::Duration;

    use alloc::vec::Vec;

    use io_free::fs::FsError;

    use crate::{
        coroutine::script::{Ask, IO, MemFs, Reply, host, script},
        entry::append::*,
        flag::{MboxFlag, MboxFlags},
        format::MboxFormat,
        lock::MboxLockOptions,
        path::MboxFsPath,
    };

    fn item(contents: &[u8]) -> MboxEntryAppendItem {
        MboxEntryAppendItem {
            contents: contents.to_vec(),
            timestamp: Some(0),
            ..Default::default()
        }
    }

    fn unlocked() -> MboxEntryAppendOptions {
        MboxEntryAppendOptions {
            lock: MboxLockOptions {
                skip_dotlock: true,
                skip_fcntl: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Runs an append against an in-memory file.
    fn run(
        file: &mut Vec<u8>,
        items: Vec<MboxEntryAppendItem>,
        opts: MboxEntryAppendOptions,
    ) -> Result<Vec<MboxEntry>, MboxEntryAppendError> {
        let mut fs = MemFs::mbox(file);
        let path = MboxFsPath::new("mbox");
        let append = mbox_entry_append(IO, &path, &items, &opts, Duration::ZERO);
        let result = host(append, |ask| {
            if let Ask::WriteRange { offset, .. } = &ask {
                assert_eq!(*offset as usize, fs.bytes().len());
            }
            fs.answer(ask)
        });
        *file = fs.bytes().to_vec();
        result
    }

    #[test]
    fn appends_to_an_empty_file() {
        let mut file = Vec::new();
        let mut one = item(b"From: A <a@b.c>\nSubject: x\nStatus: RO\n\nFrom here\n");
        one.flags = MboxFlags::from_iter([MboxFlag::Flagged]);
        let entries = run(
            &mut file,
            vec![one, item(b"Subject: y\n\nno newline")],
            unlocked(),
        )
        .unwrap();
        assert_eq!(
            file,
            b"From a@b.c Thu Jan  1 00:00:00 1970\nFrom: A <a@b.c>\nSubject: x\nX-Status: F\n\n>From here\n\n\
From MAILER-DAEMON Thu Jan  1 00:00:00 1970\nSubject: y\n\nno newline\n\n"
                .as_slice()
        );
        assert_eq!(entries.len(), 2);
        assert!(entries[0].flags.contains(&MboxFlag::Flagged));
        assert_eq!(entries[1].offset, 88);
    }

    #[test]
    fn pads_the_previous_message() {
        for (before, pad) in [
            (b"x".as_slice(), b"\n\n".as_slice()),
            (b"x\n", b"\n"),
            (b"x\n\n", b""),
            (b"x\r\n\r\n", b""),
        ] {
            let mut file = b"From a@b Mon Jan  1 00:00:00 2024\n\n".to_vec();
            file.extend_from_slice(before);
            let before = file.clone();
            let entries = run(&mut file, vec![item(b"Subject: x\n\nbody\n")], unlocked()).unwrap();
            let offset = before.len() + pad.len();
            assert_eq!(&file[before.len()..offset], pad);
            assert_eq!(entries[0].offset as usize, offset);
        }
    }

    #[test]
    fn refuses_a_file_that_is_no_mbox() {
        for before in [b"root:x:0:0::/root:/bin/sh\n".as_slice(), b"\x7fELF\x02"] {
            let mut file = before.to_vec();
            let result = run(&mut file, vec![item(b"Subject: x\n\nbody\n")], unlocked());
            assert!(matches!(result, Err(MboxEntryAppendError::NotMbox(_))));
            assert_eq!(file, before);
        }

        let mut file = b"\nFrom a@b Mon Jan  1 00:00:00 2024\n\nx\n".to_vec();
        assert!(run(&mut file, vec![item(b"Subject: x\n\nbody\n")], unlocked()).is_ok());
    }

    #[test]
    fn a_sender_too_long_for_the_from_line_is_replaced() {
        let mut file = Vec::new();
        let contents = format!("From: <{}@b.c>\nSubject: x\n\nbody\n", "a".repeat(4096));
        let entries = run(&mut file, vec![item(contents.as_bytes())], unlocked()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].sender, "MAILER-DAEMON");
        assert!(file.starts_with(b"From MAILER-DAEMON Thu Jan  1 00:00:00 1970\n"));
    }

    #[test]
    fn a_message_that_does_not_read_back_as_one_is_refused() {
        let opts = MboxEntryAppendOptions {
            format: MboxFormat::MboxCl2,
            ..unlocked()
        };
        let before = b"From a@b Mon Jan  1 00:00:00 2024\n\nx\n\n";
        let one = item(b"Subject: x\n\nbody\n");
        let two = item(b"Subject: y\n\nx\n\nFrom c@d Mon Jan  1 00:00:00 2024\ny\n");

        let mut file = before.to_vec();
        let result = run(&mut file, vec![one, two], opts);
        assert!(matches!(result, Err(MboxEntryAppendError::Unreadable(1))));
        assert_eq!(file, before);
    }

    #[test]
    fn content_length_variants() {
        let mut file = Vec::new();
        let opts = MboxEntryAppendOptions {
            format: MboxFormat::MboxCl2,
            ..unlocked()
        };
        run(
            &mut file,
            vec![item(b"Content-Length: 99\nReturn-Path: <r@s>\n\nFrom x\n")],
            opts,
        )
        .unwrap();
        assert_eq!(
            file,
            b"From r@s Thu Jan  1 00:00:00 1970\nReturn-Path: <r@s>\nContent-Length: 7\n\nFrom x\n\n".as_slice()
        );

        let mut file = Vec::new();
        let opts = MboxEntryAppendOptions {
            format: MboxFormat::MboxCl,
            ..unlocked()
        };
        run(&mut file, vec![item(b"Subject: none")], opts).unwrap();
        assert_eq!(
            file,
            b"From MAILER-DAEMON Thu Jan  1 00:00:00 1970\nSubject: none\nContent-Length: 0\n\n\n"
                .as_slice()
        );
    }

    #[test]
    fn crlf_messages_are_stored_with_lf() {
        let mut file = Vec::new();
        let mut one = item(b"Subject: x\r\n\r\nbody\r\nlone\rcr\r\n");
        one.flags = MboxFlags::from_iter([MboxFlag::Seen]);
        let entries = run(&mut file, vec![one], unlocked()).unwrap();
        assert_eq!(
            file,
            b"From MAILER-DAEMON Thu Jan  1 00:00:00 1970\nSubject: x\nStatus: R\n\nbody\nlone\rcr\n\n".as_slice()
        );
        assert!(!entries[0].crlf);
    }

    #[test]
    fn missing_file_releases_the_locks() {
        let opts = MboxEntryAppendOptions {
            lock: MboxLockOptions {
                skip_dotlock: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let append = |opts| mbox_entry_append(IO, &path, &[], opts, Duration::ZERO);

        let steps = [(Ask::meta("mbox"), Reply::not_found())];
        let result = script(append(&opts), &steps);
        assert!(matches!(result, Err(MboxEntryAppendError::NotFound(_))));

        let steps = [
            (Ask::meta("mbox"), Reply::meta(0)),
            (Ask::FcntlLock("mbox".into()), Reply::Bool(true)),
            (Ask::meta("mbox"), Reply::not_found()),
            (Ask::FcntlUnlock("mbox".into()), Reply::Done),
        ];
        let result = script(append(&opts), &steps);
        assert!(matches!(result, Err(MboxEntryAppendError::NotFound(_))));
    }

    #[test]
    fn unexpected_replies_release_the_locks() {
        let opts = MboxEntryAppendOptions {
            lock: MboxLockOptions {
                skip_dotlock: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let append = |opts| mbox_entry_append(IO, &path, &[], opts, Duration::ZERO);

        let steps = [
            (Ask::meta("mbox"), Reply::meta(10)),
            (Ask::FcntlLock("mbox".into()), Reply::Bool(true)),
            (Ask::meta("mbox"), Reply::meta(10)),
            (
                Ask::read("mbox", 0, 10),
                Reply::Fail(FsError::PermissionDenied),
            ),
            (Ask::FcntlUnlock("mbox".into()), Reply::Done),
        ];
        let result = script(append(&opts), &steps);
        assert!(matches!(result, Err(MboxEntryAppendError::Fs(_))));

        let steps = [
            (Ask::meta("mbox"), Reply::meta(10)),
            (Ask::FcntlLock("mbox".into()), Reply::Bool(true)),
            (Ask::meta("mbox"), Reply::meta(10)),
            (Ask::read("mbox", 0, 10), Reply::Fail(FsError::Interrupted)),
        ];
        let result = script(append(&opts), &steps);
        assert!(matches!(result, Err(MboxEntryAppendError::Fs(_))));
    }

    /// The host says the mbox was replaced behind the locks with io-free's
    /// own variant, no std error behind it.
    #[test]
    fn a_write_refused_as_replaced_reports_the_mbox_replaced() {
        let before = b"From a@b Mon Jan  1 00:00:00 2024\n\nx\n\n";
        let mut fs = MemFs::mbox(before);
        let path = MboxFsPath::new("mbox");
        let items = [item(b"Subject: x\n\nbody\n")];
        let opts = MboxEntryAppendOptions::default();
        let append = mbox_entry_append(IO, &path, &items, &opts, Duration::ZERO);
        let mut refused = false;
        let mut after = Vec::new();

        let result = host(append, |ask| match ask {
            Ask::WriteRange { .. } => {
                refused = true;
                Reply::Fail(FsError::Replaced)
            }
            ask => {
                if refused {
                    after.push(ask.clone());
                }
                fs.answer(ask)
            }
        });

        assert!(
            matches!(&result, Err(MboxEntryAppendError::Replaced(mbox)) if *mbox == path),
            "{result:?}"
        );
        assert_eq!(fs.bytes(), before);
        assert_eq!(
            after,
            [
                Ask::FcntlUnlock("mbox".into()),
                Ask::DotlockRemove("mbox.lock".into()),
            ]
        );
    }

    #[test]
    fn a_from_line_without_date_takes_the_wall_clock_given() {
        let mut fs = MemFs::mbox(b"");
        let path = MboxFsPath::new("mbox");
        let item = MboxEntryAppendItem {
            contents: b"Subject: x\n\nbody\n".to_vec(),
            ..Default::default()
        };
        let now = Duration::from_secs(86_400);
        let (items, opts) = ([item], unlocked());
        let append = mbox_entry_append(IO, &path, &items, &opts, now);
        let entries = host(append, |ask| fs.answer(ask)).unwrap();
        assert_eq!(entries[0].timestamp, 86_400);
        assert!(
            fs.bytes()
                .starts_with(b"From MAILER-DAEMON Fri Jan  2 00:00:00 1970\n")
        );
    }
}
