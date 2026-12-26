//! # Hand driver
//!
//! The one hand driver of the crate's tests: each request a coroutine
//! asks goes to a closure as an [`Ask`], which answers it with a
//! [`Reply`], in process, with no catalogue and no host: [`script`]
//! checks the requests against a list of steps, [`MemFs`] answers them
//! from files held in memory.

#![allow(dead_code)]

use core::{future::Future, pin::pin, time::Duration};

use std::collections::BTreeMap;

use io_free::{
    buffer::ReadBufferNone,
    io::Io,
    pump::{Answer as PumpAnswer, Pump, PumpState},
    vocab::Yields,
};
use io_fs::{
    FsError, FsYield,
    dir::{FsDirCreate, FsDirEntry, FsDirRead, FsDirRemove, FsDirRemoveParams, FsDirSync},
    file::{
        FsFileRead, FsFileReadRange, FsFileReadRangeParams, FsFileRemove, FsFileSync,
        FsFileTruncate, FsFileTruncateParams, FsFileWrite, FsFileWriteMode, FsFileWriteParams,
        FsFileWriteRange, FsFileWriteRangeParams,
    },
    path::{FsKind, FsMeta, FsPath, FsPathCanonicalize, FsPathMeta, FsPathPair, FsPathRename},
};
use io_mbox::{
    coroutine::{Mbox, MboxYield},
    lock::{
        MboxDotlockCreate, MboxDotlockRefresh, MboxDotlockRemove, MboxFcntlLock, MboxFcntlUnlock,
        MboxLocksYield,
    },
};
use io_time::{TimeInterrupted, TimeNow, TimeSleep, TimeWall};

/// The vocabulary token every scripted coroutine runs with.
pub const IO: Io<Mbox> = Io::new();

/// A request the coroutine asked, its data owned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ask {
    FileRead(String),
    FileWrite {
        path: String,
        bytes: Vec<u8>,
        mode: FsFileWriteMode,
        private: bool,
    },
    ReadRange {
        path: String,
        offset: u64,
        len: usize,
    },
    WriteRange {
        path: String,
        offset: u64,
        bytes: Vec<u8>,
    },
    Truncate {
        path: String,
        len: u64,
    },
    Remove(String),
    Sync(String),
    DirRead(String),
    DirCreate(String),
    DirRemove {
        path: String,
        recursive: bool,
    },
    DirSync(String),
    Rename {
        from: String,
        to: String,
    },
    Meta(String),
    Canonicalize(String),
    DotlockCreate(String),
    DotlockRefresh(String),
    DotlockRemove(String),
    FcntlLock(String),
    FcntlUnlock(String),
    Now,
    Wall,
    Sleep(Duration),
}

impl Ask {
    /// A stat of `path`.
    pub fn meta(path: &str) -> Self {
        Self::Meta(path.to_string())
    }

    /// A read of `len` bytes of `path` from `offset`.
    pub fn read(path: &str, offset: u64, len: usize) -> Self {
        let path = path.to_string();
        Self::ReadRange { path, offset, len }
    }
}

/// How the host answers a request.
#[derive(Clone, Debug)]
pub enum Reply {
    /// Done, for a request replying nothing.
    Done,
    Bool(bool),
    Bytes(Vec<u8>),
    Meta(FsMeta),
    Dir(Vec<FsDirEntry>),
    Path(String),
    /// A time: the monotonic clock, or the wall clock since the Unix
    /// epoch.
    Now(Duration),
    /// The request failed.
    Fail(FsError),
    /// The sleep was interrupted.
    Interrupted,
}

impl Reply {
    /// The metadata of a file of `len` bytes.
    pub fn meta(len: u64) -> Self {
        Self::Meta(FsMeta {
            kind: FsKind::File,
            len,
            modified: None,
            inode: 0,
        })
    }

    /// A missing path.
    pub fn not_found() -> Self {
        Self::Fail(FsError::NotFound)
    }
}

/// Runs `coroutine` over [`Mbox`], each request answered by `answer`.
pub fn host<F: Future>(coroutine: F, mut answer: impl FnMut(Ask) -> Reply) -> F::Output {
    let coroutine = pin!(coroutine);
    let mut buffer = ReadBufferNone::default();
    let mut pump = Pump::<Mbox, _, _>::new(coroutine, &mut buffer);

    loop {
        match pump.resume() {
            PumpState::Yielded { request, answer: a } => match request {
                MboxYield::Fs(ask) => fs(ask, &mut answer, a),
                MboxYield::Locks(ask) => locks(ask, &mut answer, a),
                MboxYield::Now(()) => match answer(Ask::Now) {
                    Reply::Now(now) => a.reply(<Mbox as Yields<TimeNow>>::reply(now)),
                    reply => panic!("expected a time, got {reply:?}"),
                },
                MboxYield::Wall(()) => match answer(Ask::Wall) {
                    Reply::Now(now) => a.reply(<Mbox as Yields<TimeWall>>::reply(now)),
                    reply => panic!("expected a time, got {reply:?}"),
                },
                MboxYield::Sleep(duration) => {
                    let reply = match answer(Ask::Sleep(duration)) {
                        Reply::Done => Ok(()),
                        Reply::Interrupted => Err(TimeInterrupted),
                        reply => panic!("expected a sleep, got {reply:?}"),
                    };
                    a.reply(<Mbox as Yields<TimeSleep>>::reply(reply));
                }
            },
            PumpState::Complete(output) => break output,
        }
    }
}

/// Runs `coroutine` against `steps`, each request checked against the
/// next one and answered with its reply, then checks every step was asked.
pub fn script<F: Future>(coroutine: F, steps: &[(Ask, Reply)]) -> F::Output {
    let mut steps = steps.iter();

    let output = host(coroutine, |ask| match steps.next() {
        Some((expected, reply)) => {
            assert_eq!(&ask, expected, "unexpected request");
            reply.clone()
        }
        None => panic!("no step left for {ask:?}"),
    });

    let left: Vec<_> = steps.collect();
    assert!(left.is_empty(), "steps never asked: {left:?}");
    output
}

type Answer<'a, 'b> = PumpAnswer<'a, Mbox, &'b mut ReadBufferNone>;

fn unit(reply: Reply) -> Result<(), FsError> {
    match reply {
        Reply::Done => Ok(()),
        Reply::Fail(err) => Err(err),
        reply => panic!("expected nothing, got {reply:?}"),
    }
}

fn bool(reply: Reply) -> Result<bool, FsError> {
    match reply {
        Reply::Bool(value) => Ok(value),
        Reply::Fail(err) => Err(err),
        reply => panic!("expected a bool, got {reply:?}"),
    }
}

fn bytes(reply: Reply) -> Result<Vec<u8>, FsError> {
    match reply {
        Reply::Bytes(bytes) => Ok(bytes),
        Reply::Fail(err) => Err(err),
        reply => panic!("expected bytes, got {reply:?}"),
    }
}

/// The text of a path a coroutine asked, built from text.
fn text(path: &FsPath) -> String {
    path.to_str().expect("an mbox path is valid UTF-8").into()
}

fn fs(ask: FsYield, answer: &mut impl FnMut(Ask) -> Reply, a: Answer<'_, '_>) {
    match ask {
        FsYield::FileRead(path) => {
            let reply = bytes(answer(Ask::FileRead(text(&path))));
            a.reply(<Mbox as Yields<FsFileRead>>::reply(reply));
        }
        FsYield::FileWrite(FsFileWriteParams {
            path,
            bytes,
            mode,
            private,
        }) => {
            let ask = Ask::FileWrite {
                path,
                bytes,
                mode,
                private,
            };
            let reply = unit(answer(ask));
            a.reply(<Mbox as Yields<FsFileWrite>>::reply(reply));
        }
        FsYield::FileReadRange(FsFileReadRangeParams { path, offset, len }) => {
            let reply = bytes(answer(Ask::ReadRange { path, offset, len }));
            a.reply(<Mbox as Yields<FsFileReadRange>>::reply(reply));
        }
        FsYield::FileWriteRange(FsFileWriteRangeParams {
            path,
            offset,
            bytes,
        }) => {
            let ask = Ask::WriteRange {
                path,
                offset,
                bytes,
            };
            let reply = unit(answer(ask));
            a.reply(<Mbox as Yields<FsFileWriteRange>>::reply(reply));
        }
        FsYield::FileTruncate(FsFileTruncateParams { path, len }) => {
            let reply = unit(answer(Ask::Truncate { path, len }));
            a.reply(<Mbox as Yields<FsFileTruncate>>::reply(reply));
        }
        FsYield::FileRemove(path) => {
            let reply = unit(answer(Ask::Remove(path)));
            a.reply(<Mbox as Yields<FsFileRemove>>::reply(reply));
        }
        FsYield::FileCopy(FsPathPair { from, to }) => {
            panic!("no mbox coroutine copies a file, got {from} to {to}")
        }
        FsYield::FileSync(path) => {
            let reply = unit(answer(Ask::Sync(path)));
            a.reply(<Mbox as Yields<FsFileSync>>::reply(reply));
        }
        FsYield::DirRead(path) => {
            let reply = match answer(Ask::DirRead(path)) {
                Reply::Dir(entries) => Ok(entries),
                Reply::Fail(err) => Err(err),
                reply => panic!("expected entries, got {reply:?}"),
            };
            a.reply(<Mbox as Yields<FsDirRead>>::reply(reply));
        }
        FsYield::DirCreate(path) => {
            let reply = unit(answer(Ask::DirCreate(path)));
            a.reply(<Mbox as Yields<FsDirCreate>>::reply(reply));
        }
        FsYield::DirRemove(FsDirRemoveParams { path, recursive }) => {
            let reply = unit(answer(Ask::DirRemove { path, recursive }));
            a.reply(<Mbox as Yields<FsDirRemove>>::reply(reply));
        }
        FsYield::DirSync(path) => {
            let reply = unit(answer(Ask::DirSync(path)));
            a.reply(<Mbox as Yields<FsDirSync>>::reply(reply));
        }
        FsYield::PathRename(FsPathPair { from, to }) => {
            let reply = unit(answer(Ask::Rename { from, to }));
            a.reply(<Mbox as Yields<FsPathRename>>::reply(reply));
        }
        FsYield::PathMeta(path) => {
            let reply = match answer(Ask::Meta(text(&path))) {
                Reply::Meta(meta) => Ok(meta),
                Reply::Fail(err) => Err(err),
                reply => panic!("expected metadata, got {reply:?}"),
            };
            a.reply(<Mbox as Yields<FsPathMeta>>::reply(reply));
        }
        FsYield::PathCanonicalize(path) => {
            let reply = match answer(Ask::Canonicalize(path)) {
                Reply::Path(path) => Ok(path),
                Reply::Fail(err) => Err(err),
                reply => panic!("expected a path, got {reply:?}"),
            };
            a.reply(<Mbox as Yields<FsPathCanonicalize>>::reply(reply));
        }
    }
}

fn locks(ask: MboxLocksYield, answer: &mut impl FnMut(Ask) -> Reply, a: Answer<'_, '_>) {
    match ask {
        MboxLocksYield::DotlockCreate(path) => {
            let reply = bool(answer(Ask::DotlockCreate(path)));
            a.reply(<Mbox as Yields<MboxDotlockCreate>>::reply(reply));
        }
        MboxLocksYield::DotlockRefresh(path) => {
            let reply = unit(answer(Ask::DotlockRefresh(path)));
            a.reply(<Mbox as Yields<MboxDotlockRefresh>>::reply(reply));
        }
        MboxLocksYield::DotlockRemove(path) => {
            let reply = unit(answer(Ask::DotlockRemove(path)));
            a.reply(<Mbox as Yields<MboxDotlockRemove>>::reply(reply));
        }
        MboxLocksYield::FcntlLock(path) => {
            let reply = bool(answer(Ask::FcntlLock(path)));
            a.reply(<Mbox as Yields<MboxFcntlLock>>::reply(reply));
        }
        MboxLocksYield::FcntlUnlock(path) => {
            let reply = unit(answer(Ask::FcntlUnlock(path)));
            a.reply(<Mbox as Yields<MboxFcntlUnlock>>::reply(reply));
        }
        MboxLocksYield::Abort(()) => panic!("a coroutine asks no abort, its command does"),
    }
}

/// Files held in memory, answering the filesystem requests of a
/// coroutine; every lock is free and the clock stands at zero.
#[derive(Debug, Default)]
pub struct MemFs {
    /// The files, by path.
    pub files: BTreeMap<String, Vec<u8>>,
}

impl MemFs {
    /// Holds one file, `mbox`, with `bytes`.
    pub fn mbox(bytes: &[u8]) -> Self {
        let mut fs = Self::default();
        fs.files.insert("mbox".into(), bytes.to_vec());
        fs
    }

    /// The bytes of the file `mbox`.
    pub fn bytes(&self) -> &[u8] {
        &self.files["mbox"]
    }

    /// Answers `ask` from the files.
    pub fn answer(&mut self, ask: Ask) -> Reply {
        let missing = Reply::Fail(FsError::NotFound);

        match ask {
            Ask::Meta(path) => match self.files.get(&path) {
                Some(file) => Reply::meta(file.len() as u64),
                None => missing,
            },
            Ask::FileRead(path) => match self.files.get(&path) {
                Some(file) => Reply::Bytes(file.clone()),
                None => missing,
            },
            Ask::ReadRange { path, offset, len } => match self.files.get(&path) {
                Some(file) => {
                    let start = (offset as usize).min(file.len());
                    let end = start.saturating_add(len).min(file.len());
                    Reply::Bytes(file[start..end].to_vec())
                }
                None => missing,
            },
            Ask::WriteRange {
                path,
                offset,
                bytes,
            } => match self.files.get_mut(&path) {
                Some(file) => {
                    let end = offset as usize + bytes.len();
                    if file.len() < end {
                        file.resize(end, 0);
                    }
                    file[offset as usize..end].copy_from_slice(&bytes);
                    Reply::Done
                }
                None => missing,
            },
            Ask::FileWrite {
                path, bytes, mode, ..
            } => {
                let exists = self.files.contains_key(&path);
                match mode {
                    FsFileWriteMode::CreateNew if exists => Reply::Fail(FsError::AlreadyExists),
                    FsFileWriteMode::Truncate if !exists => missing,
                    _ => {
                        self.files.insert(path, bytes);
                        Reply::Done
                    }
                }
            }
            Ask::Truncate { path, len } => match self.files.get_mut(&path) {
                Some(file) => {
                    file.resize(len as usize, 0);
                    Reply::Done
                }
                None => missing,
            },
            Ask::Remove(path) => match self.files.remove(&path) {
                Some(_) => Reply::Done,
                None => missing,
            },
            Ask::Sync(path) => match self.files.contains_key(&path) {
                true => Reply::Done,
                false => missing,
            },
            Ask::DirCreate(_) => Reply::Done,
            Ask::Rename { from, to } => match self.files.remove(&from) {
                Some(file) => {
                    self.files.insert(to, file);
                    Reply::Done
                }
                None => missing,
            },
            Ask::DotlockCreate(_) | Ask::FcntlLock(_) => Reply::Bool(true),
            Ask::DotlockRefresh(_) | Ask::DotlockRemove(_) | Ask::FcntlUnlock(_) => Reply::Done,
            Ask::Now | Ask::Wall => Reply::Now(Duration::ZERO),
            Ask::Sleep(_) => Reply::Done,
            ask => panic!("unexpected {ask:?}"),
        }
    }
}
