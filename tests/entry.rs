//! # Entries
//!
//! Reading, appending, rewriting, copying and moving messages, and the
//! range copy under the rewrites, driven by hand.

extern crate alloc;

mod scripted;

mod append {
    use core::time::Duration;

    use alloc::vec::Vec;

    use io_fs::FsError;

    use io_mbox::{
        entry::{MboxEntry, append::*},
        format::MboxFormat,
        lock::MboxLockOptions,
        path::MboxFsPath,
    };

    use crate::scripted::{Ask, IO, MemFs, Reply, host, script};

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
        let append = mbox_entry_append(IO, &path, &items, &opts);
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

    /// An item giving no date takes the wall clock, asked under lock once
    /// for the batch; one giving its date asks none.
    #[test]
    fn an_undated_item_takes_the_wall_clock_asked_under_lock() {
        let opts = MboxEntryAppendOptions {
            lock: MboxLockOptions {
                skip_dotlock: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let undated = MboxEntryAppendItem {
            contents: b"Subject: x\n\nbody\n".to_vec(),
            ..Default::default()
        };
        let items = [undated.clone(), undated];
        let mut fs = MemFs::mbox(b"");
        let mut asked = Vec::new();

        let append = mbox_entry_append(IO, &path, &items, &opts);
        let entries = host(append, |ask| {
            asked.push(ask.clone());
            match ask {
                Ask::Wall => Reply::Now(Duration::from_secs(86_400)),
                ask => fs.answer(ask),
            }
        })
        .unwrap();

        assert!(
            fs.bytes()
                .starts_with(b"From MAILER-DAEMON Fri Jan  2 00:00:00 1970\n")
        );
        assert_eq!(entries[1].timestamp, 86_400);
        let wall = asked.iter().position(|ask| *ask == Ask::Wall).unwrap();
        let lock = Ask::FcntlLock("mbox".into());
        assert!(asked.iter().position(|ask| *ask == lock).unwrap() < wall);
        assert_eq!(asked.iter().filter(|ask| **ask == Ask::Wall).count(), 1);

        let mut fs = MemFs::mbox(b"");
        let items = [item(b"Subject: x\n\nbody\n")];
        let append = mbox_entry_append(IO, &path, &items, &opts);
        let asked_wall = host(append, |ask| match ask {
            Ask::Wall => panic!("a dated item asks no wall clock"),
            ask => fs.answer(ask),
        });
        assert!(asked_wall.is_ok());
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
    fn missing_file_releases_the_locks() {
        let opts = MboxEntryAppendOptions {
            lock: MboxLockOptions {
                skip_dotlock: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let append = |opts| mbox_entry_append(IO, &path, &[], opts);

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
        let append = |opts| mbox_entry_append(IO, &path, &[], opts);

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

    /// The host says the mbox was replaced behind the locks with io-fs's
    /// own variant, no std error behind it.
    #[test]
    fn a_write_refused_as_replaced_reports_the_mbox_replaced() {
        let before = b"From a@b Mon Jan  1 00:00:00 2024\n\nx\n\n";
        let mut fs = MemFs::mbox(before);
        let path = MboxFsPath::new("mbox");
        let items = [item(b"Subject: x\n\nbody\n")];
        let opts = MboxEntryAppendOptions::default();
        let append = mbox_entry_append(IO, &path, &items, &opts);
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
}

mod get {
    use alloc::{string::String, vec::Vec};

    use io_mbox::{
        entry::{MboxEntry, MboxFullEntry, get::*},
        flag::MboxFlag,
        path::MboxFsPath,
        scan::MboxScanner,
    };

    use crate::scripted::{IO, Reply, host};

    const MBOX: &[u8] = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: one\n\n>From here\n\nFrom c@d Mon Jan  1 00:00:00 2024\nSubject: two\nStatus: R\n\nbody\n";

    fn entries(bytes: &[u8]) -> Vec<MboxEntry> {
        let mut scanner = MboxScanner::new(0, Default::default());
        let mut entries = scanner.feed(bytes);
        entries.extend(scanner.finish());
        entries
    }

    fn run(
        file: &[u8],
        entry: MboxEntry,
        chunk: usize,
    ) -> Result<MboxFullEntry, MboxEntryGetError> {
        let opts = MboxEntryGetOptions {
            chunk_size: Some(chunk),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let mut memfs = crate::scripted::MemFs::default();
        memfs.files.insert("mbox".into(), file.to_vec());
        host(mbox_entry_get(IO, &path, &entry, &opts), |ask| {
            memfs.answer(ask)
        })
    }

    #[test]
    fn reads_and_unquotes() {
        let entries = entries(MBOX);
        for chunk in [1, 5, 4096] {
            let one = run(MBOX, entries[0].clone(), chunk).unwrap();
            assert_eq!(one.contents, b"Subject: one\n\nFrom here\n");
            let two = run(MBOX, entries[1].clone(), chunk).unwrap();
            assert_eq!(two.contents, b"Subject: two\nStatus: R\n\nbody\n");
            assert!(two.entry.flags.contains(&MboxFlag::Seen));
        }
    }

    #[test]
    fn trailing_blank_lines_are_content() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody\n\n\nFrom c@d Mon Jan  1 00:00:00 2024\n\n";
        let entries = entries(bytes);
        let one = run(bytes, entries[0].clone(), 4096).unwrap();
        assert_eq!(one.contents, b"Subject: x\n\nbody\n\n");
    }

    #[test]
    fn flag_changes_are_not_staleness() {
        let entries = entries(MBOX);
        let rewritten = String::from_utf8_lossy(MBOX).replace("Status: R\n", "Status: O\n");
        let two = run(rewritten.as_bytes(), entries[1].clone(), 4096).unwrap();
        assert!(two.entry.flags.contains(&MboxFlag::Old));
        assert!(!two.entry.flags.contains(&MboxFlag::Seen));
    }

    #[test]
    fn moved_messages_are_stale() {
        let entries = entries(MBOX);
        let err = run(&MBOX[1..], entries[0].clone(), 4096).unwrap_err();
        assert!(matches!(err, MboxEntryGetError::Stale(_)));
        let err = run(&MBOX[..40], entries[1].clone(), 4096).unwrap_err();
        assert!(matches!(err, MboxEntryGetError::Stale(_)));
    }

    #[test]
    fn empty_entries_and_bad_replies() {
        let path = MboxFsPath::new("x");
        let entry = MboxEntry::default();
        let opts = MboxEntryGetOptions::default();
        let get = mbox_entry_get(IO, &path, &entry, &opts);
        let result = host(get, |ask| panic!("unexpected {ask:?}"));
        assert!(matches!(result, Err(MboxEntryGetError::Stale(_))));

        let entry = entries(MBOX).remove(0);
        let get = mbox_entry_get(IO, &path, &entry, &opts);
        let result = host(get, |_| Reply::not_found());
        assert!(matches!(result, Err(MboxEntryGetError::Fs(err)) if err.path.as_str() == "x"));
    }
}

mod r#move {
    use core::time::Duration;

    use alloc::vec::Vec;

    use io_fs::path::{FsKind, FsMeta};

    use io_mbox::{entry::r#move::*, lock::MboxLockOptions, path::MboxFsPath, scan::MboxScanner};

    use crate::scripted::{Ask, IO, MemFs, Reply, host};

    const SRC: &[u8] =
        b"From a@b Mon Jan  1 00:00:00 2024\n\nx\n\nFrom c@d Mon Jan  1 00:00:00 2024\n\ny\n";

    /// A move starting at the wall clock 1000 s whose copy takes 400 s
    /// meets the dotlock of its source, last touched at 900 s: the wall
    /// clock asked at the removal's attempt finds it 500 s old, past the
    /// 300 s stale age, and it is broken.
    #[test]
    fn the_wall_clock_is_asked_after_a_long_copy() {
        let mut fs = MemFs::default();
        fs.files.insert("src".into(), SRC.to_vec());
        fs.files.insert("dst".into(), Vec::new());

        let mut scanner = MboxScanner::new(0, Default::default());
        let mut entries = scanner.feed(SRC);
        entries.extend(scanner.finish());

        let opts = MboxEntryMoveOptions {
            lock: MboxLockOptions {
                timeout_secs: Some(0),
                ..Default::default()
            },
            ..Default::default()
        };
        let (src, dst) = (MboxFsPath::new("src"), MboxFsPath::new("dst"));
        let r#move = mbox_entry_move(IO, &src, &dst, &entries[..1], None, &opts);

        let mut wall = Duration::from_secs(1000);
        let mut dotlock = true;

        let output = host(r#move, |ask| match ask {
            Ask::Wall => Reply::Now(wall),
            Ask::WriteRange { ref path, .. } if path == "dst" => {
                wall += Duration::from_secs(400);
                fs.answer(ask)
            }
            Ask::DotlockCreate(ref path) if path == "src.lock" && dotlock => Reply::Bool(false),
            Ask::Meta(ref path) if path == "src.lock" => Reply::Meta(FsMeta {
                kind: FsKind::File,
                len: 0,
                modified: Some(Duration::from_secs(900)),
                inode: 0,
            }),
            Ask::Remove(ref path) if path == "src.lock" => {
                dotlock = false;
                Reply::Done
            }
            ask => fs.answer(ask),
        });

        let output = output.unwrap();
        assert!(!dotlock, "the stale dotlock was broken");
        assert_eq!(output.entries.len(), 1);
        assert_eq!(fs.files["src"], SRC[entries[1].offset as usize..]);
    }
}

mod update {
    use core::time::Duration;

    use alloc::{collections::BTreeMap, string::String, vec::Vec};

    use io_fs::{FsError, file::FsFileWriteMode};

    use io_mbox::{
        entry::{MboxEntry, update::*},
        flag::{MboxFlag, MboxKeyword},
        index::MboxIndex,
        lock::MboxLockOptions,
        path::MboxFsPath,
        range::MboxRangeCopyError,
        scan::{MboxScanner, MboxScannerOptions},
    };

    use crate::scripted::{Ask, IO, MemFs, Reply, host};

    /// The default read size, 64 KiB.
    const CHUNK_SIZE: usize = 64 * 1024;

    /// Reads a rewrite does between two refreshes of its dotlock, as the
    /// spec says.
    const REFRESH_READS: u32 = 256;

    /// The temporary file of an update answered the wall clock zero,
    /// beside an mbox with no directory.
    const TEMP: &str = ".io-mbox-0-0";

    /// In-memory files, answering every request of an update.
    type Fs = MemFs;

    fn unlocked() -> MboxLockOptions {
        MboxLockOptions {
            skip_dotlock: true,
            skip_fcntl: true,
            ..Default::default()
        }
    }

    trait Run {
        fn run(
            &mut self,
            edits: BTreeMap<String, MboxEntryUpdateEdit>,
            chunk: usize,
        ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError>;

        fn run_with(
            &mut self,
            edits: BTreeMap<String, MboxEntryUpdateEdit>,
            index: Option<MboxIndex>,
            chunk: usize,
        ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError>;

        fn mbox(&self) -> &[u8];
    }

    impl Run for MemFs {
        fn run(
            &mut self,
            edits: BTreeMap<String, MboxEntryUpdateEdit>,
            chunk: usize,
        ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
            self.run_with(edits, None, chunk)
        }

        fn run_with(
            &mut self,
            edits: BTreeMap<String, MboxEntryUpdateEdit>,
            index: Option<MboxIndex>,
            chunk: usize,
        ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
            let opts = MboxEntryUpdateOptions {
                lock: unlocked(),
                chunk_size: Some(chunk),
                ..Default::default()
            };
            let path = MboxFsPath::new("mbox");
            let update = mbox_entry_update(IO, &path, &edits, index, &opts);
            host(update, |ask| self.answer(ask))
        }

        fn mbox(&self) -> &[u8] {
            self.bytes()
        }
    }

    fn memfs(bytes: &[u8]) -> Fs {
        let mut fs = Fs::default();
        fs.files.insert("mbox".into(), bytes.to_vec());
        fs
    }

    fn scan(bytes: &[u8]) -> Vec<MboxEntry> {
        let mut scanner = MboxScanner::new(0, Default::default());
        let mut entries = scanner.feed(bytes);
        entries.extend(scanner.finish());
        entries
    }

    const MBOX: &[u8] = b"\
From a@b Mon Jan  1 00:00:00 2024
Subject: one
Status: O
X-Keywords: a
 b

body one

From c@d Mon Jan  1 00:00:00 2024
Subject: two

body two

From e@f Mon Jan  1 00:00:00 2024
Subject: three

body three
";

    fn flags(list: &[MboxFlag]) -> MboxEntryUpdateEdit {
        MboxEntryUpdateEdit::Flags(list.iter().cloned().collect())
    }

    fn keyword(keyword: &str) -> MboxFlag {
        MboxFlag::Keyword(MboxKeyword::new(keyword).unwrap())
    }

    #[test]
    fn rewrites_flags_in_place() {
        let entries = scan(MBOX);
        for chunk in [1, 3, 4096] {
            let mut fs = memfs(MBOX);
            let edits = BTreeMap::from([
                (
                    entries[0].id.clone(),
                    flags(&[MboxFlag::Seen, MboxFlag::Old]),
                ),
                (
                    entries[1].id.clone(),
                    flags(&[MboxFlag::Flagged, keyword("k")]),
                ),
            ]);
            let out = fs.run(edits, chunk).unwrap();
            assert_eq!(out.updated, 2);
            assert_eq!(out.removed, 0);

            let expected = String::from_utf8_lossy(MBOX)
                .replace("Status: O\nX-Keywords: a\n b\n", "Status: RO\n")
                .replace(
                    "Subject: two\n",
                    "Subject: two\nX-Status: F\nX-Keywords: k\n",
                );
            assert_eq!(String::from_utf8_lossy(fs.mbox()), expected);
            assert_eq!(fs.files.len(), 1, "temp file removed");

            let fresh = scan(fs.mbox());
            assert_eq!(out.index.entries, fresh);
            assert_eq!(fresh[0].id, entries[0].id);
            assert_eq!(fresh[1].id, entries[1].id);
        }
    }

    #[test]
    fn clearing_flags_restores_the_original_bytes() {
        let original = scan(MBOX);
        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([(original[1].id.clone(), flags(&[MboxFlag::Draft]))]);
        fs.run(edits, 7).unwrap();
        assert_ne!(fs.mbox(), MBOX);
        let edits = BTreeMap::from([(original[1].id.clone(), flags(&[]))]);
        let out = fs.run(edits, 7).unwrap();
        assert_eq!(fs.mbox(), MBOX);
        assert_eq!(out.index.entries, original);
    }

    #[test]
    fn removes_messages() {
        let entries = scan(MBOX);
        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([
            (entries[0].id.clone(), MboxEntryUpdateEdit::Remove),
            (entries[2].id.clone(), MboxEntryUpdateEdit::Remove),
        ]);
        let out = fs.run(edits, 5).unwrap();
        assert_eq!(out.removed, 2);
        assert_eq!(
            fs.mbox(),
            b"From c@d Mon Jan  1 00:00:00 2024\nSubject: two\n\nbody two\n\n".as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn unterminated_last_header() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x";
        let entries = scan(bytes);
        let mut fs = memfs(bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Seen]))]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\nStatus: R\n".as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));

        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\nStatus: R";
        let entries = scan(bytes);
        let mut fs = memfs(bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Flagged]))]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\nX-Status: F\n".as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn crlf_and_captured_headers() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\r\nSubject: x\r\nStatus: R\r\n\r\nbody\r\n";
        let entries = scan(bytes);
        let mut fs = memfs(bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Answered]))]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From a@b Mon Jan  1 00:00:00 2024\r\nSubject: x\r\nX-Status: A\r\n\r\nbody\r\n"
                .as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn no_op_edits_and_unknown_ids() {
        let entries = scan(MBOX);
        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([(
            entries[0].id.clone(),
            MboxEntryUpdateEdit::Flags(entries[0].flags.clone()),
        )]);
        let out = fs.run(edits, 4096).unwrap();
        assert_eq!((out.updated, out.removed), (0, 0));
        assert_eq!(fs.mbox(), MBOX);

        let edits = BTreeMap::from([("nope".into(), MboxEntryUpdateEdit::Remove)]);
        let err = fs.run(edits, 4096).unwrap_err();
        assert!(matches!(err, MboxEntryUpdateError::MessageNotFound(_)));

        let mut missing = Fs::default();
        let err = missing.run(BTreeMap::new(), 4096).unwrap_err();
        assert!(matches!(err, MboxEntryUpdateError::NotFound(_)));

        let mut empty = fs_empty();
        let out = empty.run(BTreeMap::new(), 4096).unwrap();
        assert!(out.index.entries.is_empty());
    }

    fn fs_empty() -> Fs {
        memfs(b"")
    }

    #[test]
    fn a_flag_write_keeps_the_mozilla_status_in_step() {
        let mbox = b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0011\nX-Mozilla-Status2: 00000000\nStatus: RO\nSubject: one\n\nbody\n";
        let entries = scan(mbox);
        assert_eq!(entries[0].mozilla_status.map(|s| s.bits), Some(0x0011));

        let mut fs = memfs(mbox);
        let edits = BTreeMap::from([(
            entries[0].id.clone(),
            flags(&[MboxFlag::Flagged, MboxFlag::Answered]),
        )]);
        let out = fs.run(edits, 5).unwrap();

        assert_eq!(
            fs.mbox(),
            b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0016\nX-Mozilla-Status2: 00000000\nSubject: one\nX-Status: AF\n\nbody\n"
                .as_slice()
        );
        let fresh = scan(fs.mbox());
        assert_eq!(out.index.entries, fresh);
        assert_eq!(fresh[0].id, entries[0].id);
        assert_eq!(fresh[0].mozilla_status.map(|s| s.bits), Some(0x0016));
    }

    #[test]
    fn a_flag_write_keeps_the_mozilla_keys_in_step() {
        let mbox = b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0001\nX-Mozilla-Keys: $label1 todo      \nSubject: one\nX-Keywords: $label1 todo\n\nbody\n";
        let entries = scan(mbox);
        assert!(entries[0].mozilla_keys);

        let mut fs = memfs(mbox);
        let keyword = keyword("todo");
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Seen, keyword]))]);
        let out = fs.run(edits, 5).unwrap();

        assert_eq!(
            fs.mbox(),
            b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0001\nSubject: one\nStatus: R\nX-Keywords: todo\nX-Mozilla-Keys: todo\n\nbody\n"
                .as_slice()
        );
        let fresh = scan(fs.mbox());
        assert_eq!(out.index.entries, fresh);
        assert_eq!(fresh[0].id, entries[0].id);

        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[]))]);
        fs.run(edits, 5).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0000\nSubject: one\nX-Mozilla-Keys:\n\nbody\n"
                .as_slice()
        );
    }

    #[test]
    fn a_flag_write_starts_from_the_flags_the_file_holds() {
        let one = "From - Mon Jan  1 00:00:00 2024\nX-Mozilla-Status: 0000\nSubject: 1\n\nbody\n\n";
        let two = format!(
            "From - Mon Jan  1 00:00:00 2024\nSubject: 2\n\n{}\n\n",
            "x".repeat(5000)
        );
        let three = "From - Mon Jan  1 00:00:00 2024\nSubject: 3\n\nbody\n";

        let mut fs = memfs([one, two.as_str()].concat().as_bytes());
        let index = fs.run(BTreeMap::new(), 4096).unwrap().index;
        assert!(index.entries[0].flags.is_empty());

        let read = one.replace("0000", "0001");
        let grown = [read.as_str(), two.as_str(), three].concat();
        fs.files.insert("mbox".into(), grown.clone().into_bytes());

        let edits = BTreeMap::from([(index.entries[0].id.clone(), flags(&[]))]);
        let out = fs.run_with(edits, Some(index), 4096).unwrap();
        assert_eq!(out.updated, 1);
        assert_eq!(
            String::from_utf8_lossy(fs.mbox()),
            grown.replace("0001", "0000")
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn a_flag_write_cuts_the_fields_the_file_holds() {
        let before =
            b"From a@b Mon Jan  1 00:00:00 2024\nStatus: RO\nSubject: one\nX-Status: A\n\nbody\n";
        let after =
            b"From a@b Mon Jan  1 00:00:00 2024\nStatus: R\nSubject: one\nX-Status: AF\n\nbody\n";

        let mut fs = memfs(before);
        let index = fs.run(BTreeMap::new(), 4096).unwrap().index;
        fs.files.insert("mbox".into(), after.to_vec());

        let edits = BTreeMap::from([(index.entries[0].id.clone(), flags(&[MboxFlag::Seen]))]);
        let out = fs.run_with(edits, Some(index), 4096).unwrap();
        assert_eq!(
            fs.mbox(),
            b"From a@b Mon Jan  1 00:00:00 2024\nSubject: one\nStatus: R\n\nbody\n".as_slice()
        );
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn an_entry_the_file_no_longer_holds_is_stale() {
        let mut fs = memfs(MBOX);
        let index = fs.run(BTreeMap::new(), 4096).unwrap().index;
        let rewritten = String::from_utf8_lossy(MBOX).replace("body one", "body eno");
        fs.files
            .insert("mbox".into(), rewritten.clone().into_bytes());

        for edit in [MboxEntryUpdateEdit::Remove, flags(&[MboxFlag::Seen])] {
            let edits = BTreeMap::from([(index.entries[0].id.clone(), edit)]);
            let result = fs.run_with(edits, Some(index.clone()), 3);
            assert!(matches!(result, Err(MboxEntryUpdateError::Stale(_))));
            assert_eq!(String::from_utf8_lossy(fs.mbox()), rewritten);
            assert_eq!(fs.files.len(), 1, "no temp file left");
        }
    }

    #[test]
    fn a_long_rewrite_refreshes_its_dotlock() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody\n\n".repeat(200);
        let entries = scan(&bytes);
        let mut fs = memfs(&bytes);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: MboxLockOptions {
                skip_fcntl: true,
                ..Default::default()
            },
            chunk_size: Some(8),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);
        let (mut reads, mut refreshes) = (0, 0);
        let out = host(update, |ask| match ask {
            Ask::DotlockRefresh(path) => {
                assert_eq!(path.as_str(), "mbox.lock");
                assert_eq!(reads % REFRESH_READS, 0);
                refreshes += 1;
                Reply::Done
            }
            ask => {
                reads += matches!(ask, Ask::ReadRange { .. }) as u32;
                fs.answer(ask)
            }
        })
        .unwrap();

        assert!(reads > 10 * REFRESH_READS);
        assert_eq!(refreshes, reads / REFRESH_READS);
        assert_eq!(out.index.entries, scan(fs.mbox()));
    }

    #[test]
    fn the_temp_file_is_asked_for_the_rewritten_tail() {
        let entries = scan(MBOX);
        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([(entries[1].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);
        let mut asked = Vec::new();
        host(update, |ask| {
            if matches!(&ask, Ask::FileWrite { .. })
                || matches!(&ask, Ask::WriteRange { path, .. } if path == "mbox")
            {
                asked.push(ask.clone());
            }
            fs.answer(ask)
        })
        .unwrap();

        let tail = MBOX[entries[2].offset as usize..].to_vec();
        let created = Ask::FileWrite {
            path: TEMP.into(),
            bytes: Vec::new(),
            mode: FsFileWriteMode::CreateNew,
            private: true,
        };
        let copied_back = Ask::WriteRange {
            path: "mbox".into(),
            offset: entries[1].offset,
            bytes: tail,
        };
        assert_eq!(asked, [created, copied_back]);
    }

    #[test]
    fn captured_headers_follow_rewrites() {
        let opts = MboxScannerOptions {
            header: true,
            ..Default::default()
        };
        let mut scanner = MboxScanner::new(0, opts.clone());
        let mut entries = scanner.feed(MBOX);
        entries.extend(scanner.finish());

        let mut fs = memfs(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), flags(&[MboxFlag::Answered]))]);
        let run_opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            scanner: opts.clone(),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &run_opts);
        let out = host(update, |ask| fs.answer(ask)).unwrap();

        let mut scanner = MboxScanner::new(0, opts);
        let mut fresh = scanner.feed(fs.mbox());
        fresh.extend(scanner.finish());
        assert_eq!(out.index.entries, fresh);
        assert_eq!(fresh[0].header, b"Subject: one\nX-Status: A\n");
    }

    /// Runs an update removing the first message of [`MBOX`], `fail`
    /// answering instead of the files the reads it picks.
    fn fail_reads(
        fs: &mut Fs,
        chunk: usize,
        mut fail: impl FnMut(&str, usize) -> bool,
    ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
        let entries = scan(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            chunk_size: Some(chunk),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);
        let mut reads = 0;
        host(update, |ask| {
            if let Ask::ReadRange { path, .. } = &ask {
                reads += 1;
                if fail(path, reads) {
                    return Reply::Bytes(Vec::new());
                }
            }
            fs.answer(ask)
        })
    }

    #[test]
    fn failed_copy_back_keeps_the_temp_file() {
        let mut fs = memfs(MBOX);
        let mut temp_reads = 0;
        let result = fail_reads(&mut fs, 8, |path, _| {
            temp_reads += (path == TEMP) as u32;
            temp_reads == 2
        });

        let Err(MboxEntryUpdateError::Interrupted {
            source,
            temp,
            path,
            offset,
        }) = result
        else {
            panic!("unexpected {result:?}");
        };
        assert!(matches!(*source, MboxEntryUpdateError::Copy(_)));
        assert_eq!((temp.as_str(), path.as_str(), offset), (TEMP, "mbox", 0));
        assert!(fs.files.contains_key(TEMP), "temp file kept for recovery");
        assert_ne!(fs.mbox(), MBOX, "the copy back wrote to the mbox");
    }

    #[test]
    fn a_copy_back_failing_before_its_first_write_removes_the_temp_file() {
        let mut fs = memfs(MBOX);
        let result = fail_reads(&mut fs, 8, |path, _| path == TEMP);
        assert!(matches!(
            result,
            Err(MboxEntryUpdateError::Copy(
                MboxRangeCopyError::ShortRead { .. }
            ))
        ));
        assert_eq!(fs.files.len(), 1, "temp file removed");
        assert_eq!(fs.mbox(), MBOX);
    }

    /// The host says the mbox was replaced behind the locks with io-fs's
    /// own variant, no std error behind it: a write refused so wrote
    /// nothing, and the temporary file is not kept.
    #[test]
    fn a_copy_back_refused_as_replaced_reports_the_mbox_replaced() {
        let mut fs = memfs(MBOX);
        let entries = scan(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            chunk_size: Some(8),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);

        let result = host(update, |ask| match ask {
            Ask::WriteRange { path, .. } if path == "mbox" => Reply::Fail(FsError::Replaced),
            ask => fs.answer(ask),
        });

        assert!(
            matches!(&result, Err(MboxEntryUpdateError::Replaced(mbox)) if *mbox == path),
            "{result:?}"
        );
        assert_eq!(fs.files.len(), 1, "temp file removed");
        assert_eq!(fs.mbox(), MBOX);
    }

    /// When another program replaces the mbox during a locked rewrite.
    #[derive(Clone, Copy, Debug)]
    enum Replace {
        /// Once the temporary file is created, before it is filled.
        Fill,
        /// At the first write of the copy back.
        CopyBack,
        /// Right after the first write of the copy back.
        HalfWay,
    }

    /// Removes the first message of [`MBOX`] in 8-byte reads, the host
    /// answering each request on the mbox from `when` on as a replaced
    /// one: [`FsError::Replaced`].
    fn update_replaced(
        fs: &mut Fs,
        when: Replace,
    ) -> Result<MboxEntryUpdateOutput, MboxEntryUpdateError> {
        let entries = scan(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            chunk_size: Some(8),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);

        let mut replaced = false;
        host(update, |ask| {
            let on_mbox = match &ask {
                Ask::ReadRange { path, .. }
                | Ask::WriteRange { path, .. }
                | Ask::Truncate { path, .. }
                | Ask::Sync(path)
                | Ask::Meta(path) => path == "mbox",
                _ => false,
            };

            if on_mbox && replaced {
                return Reply::Fail(FsError::Replaced);
            }

            match (&ask, when) {
                (Ask::FileWrite { path, .. }, Replace::Fill) if path == TEMP => replaced = true,
                (Ask::WriteRange { path, .. }, Replace::CopyBack) if path == "mbox" => {
                    return Reply::Fail(FsError::Replaced);
                }
                (Ask::WriteRange { path, .. }, Replace::HalfWay) if path == "mbox" => {
                    replaced = true;
                }
                _ => {}
            }

            fs.answer(ask)
        })
    }

    /// Another program replacing the mbox during a locked rewrite (a
    /// compaction ignoring the locks): the rewrite reports the mbox
    /// replaced, keeping its temporary file exactly when the copy back
    /// wrote.
    #[test]
    fn a_replacement_during_a_locked_update_leaves_the_new_file_whole() {
        for when in [Replace::Fill, Replace::CopyBack] {
            let mut fs = memfs(MBOX);
            let result = update_replaced(&mut fs, when);
            assert!(
                matches!(&result, Err(MboxEntryUpdateError::Replaced(mbox)) if mbox.as_str() == "mbox"),
                "{when:?}: {result:?}"
            );
            assert_eq!(fs.files.len(), 1, "{when:?}: temp file removed");
            assert_eq!(fs.mbox(), MBOX, "{when:?}");
        }

        let mut fs = memfs(MBOX);
        let result = update_replaced(&mut fs, Replace::HalfWay);
        let Err(MboxEntryUpdateError::Interrupted { source, temp, .. }) = &result else {
            panic!("expected the temporary file kept, got {result:?}");
        };
        assert!(matches!(**source, MboxEntryUpdateError::Replaced(_)));
        assert_eq!(temp.as_str(), TEMP);
        assert!(fs.files.contains_key(TEMP), "temp file kept for recovery");
    }

    /// The host interrupting a rewrite once it wrote its temporary file:
    /// the rewrite asks nothing more, and its error names the file.
    #[test]
    fn an_interrupted_rewrite_names_its_temp_file() {
        let mut fs = memfs(MBOX);
        let entries = scan(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            chunk_size: Some(8),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);

        let mut temp_written = false;
        let mut interrupted = false;
        let result = host(update, |ask| {
            assert!(!interrupted, "asked {ask:?} once interrupted");
            match &ask {
                Ask::WriteRange { path, .. } if path == TEMP => temp_written = true,
                Ask::ReadRange { .. } if temp_written => {
                    interrupted = true;
                    return Reply::Fail(FsError::Interrupted);
                }
                _ => {}
            }
            fs.answer(ask)
        });

        let err = result.unwrap_err();
        let MboxEntryUpdateError::TempLeft { temp, .. } = &err else {
            panic!("expected the temporary file named, got {err:?}");
        };
        assert_eq!(temp.as_str(), TEMP);
        assert!(err.to_string().contains(TEMP));
        assert!(fs.files.contains_key(TEMP), "temp file left to the host");
        assert_eq!(fs.mbox(), MBOX);
    }

    #[test]
    fn short_reads_remove_the_temp_file() {
        let mut fs = memfs(MBOX);
        let result = fail_reads(&mut fs, CHUNK_SIZE, |_, reads| reads == 4);
        assert!(matches!(result, Err(MboxEntryUpdateError::Copy(_))));
        assert_eq!(fs.files.len(), 1, "temp file removed");
        assert_eq!(fs.mbox(), MBOX);
    }

    #[test]
    fn the_temp_file_takes_a_free_name_beside_the_mbox_or_the_fallback() {
        let entries = scan(MBOX);
        let edits = BTreeMap::from([(entries[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
        let path = MboxFsPath::new("spool/mbox");
        let now = Duration::from_nanos(7);
        let mut opts = MboxEntryUpdateOptions {
            lock: unlocked(),
            temp_fallback_dir: Some(MboxFsPath::new("/tmp")),
            ..Default::default()
        };

        let mut fs = Fs::default();
        fs.files.insert("spool/mbox".into(), MBOX.to_vec());
        fs.files.insert("spool/.io-mbox-7-0".into(), Vec::new());
        let mut created = Vec::new();
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);
        host(update, |ask| {
            if let Ask::FileWrite { path, .. } = &ask {
                created.push(path.clone());
            }
            match ask {
                Ask::Wall => Reply::Now(now),
                ask => fs.answer(ask),
            }
        })
        .unwrap();
        assert_eq!(created, ["spool/.io-mbox-7-0", "spool/.io-mbox-7-1"]);
        assert!(!fs.files.contains_key("spool/.io-mbox-7-1"));

        let mut fs = Fs::default();
        fs.files.insert("spool/mbox".into(), MBOX.to_vec());
        let mut created = Vec::new();
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);
        host(update, |ask| match ask {
            Ask::Wall => Reply::Now(now),
            Ask::FileWrite { path, .. } if path.starts_with("spool/") => {
                created.push(path);
                Reply::Fail(FsError::PermissionDenied)
            }
            ask => {
                if let Ask::FileWrite { path, .. } = &ask {
                    created.push(path.clone());
                }
                fs.answer(ask)
            }
        })
        .unwrap();
        assert_eq!(created, ["spool/.io-mbox-7-0", "/tmp/.io-mbox-7-0"]);

        opts.temp_dir = Some(MboxFsPath::new("elsewhere"));
        let mut fs = Fs::default();
        fs.files.insert("spool/mbox".into(), MBOX.to_vec());
        let update = mbox_entry_update(IO, &path, &edits, None, &opts);
        let result = host(update, |ask| match ask {
            Ask::Wall => Reply::Now(now),
            Ask::FileWrite { path, .. } => {
                assert_eq!(path, "elsewhere/.io-mbox-7-0");
                Reply::Fail(FsError::PermissionDenied)
            }
            ask => fs.answer(ask),
        });
        assert!(matches!(result, Err(MboxEntryUpdateError::Fs(_))));
    }
}

mod range {
    use alloc::vec::Vec;

    use io_mbox::{path::MboxFsPath, range::*};

    use crate::scripted::{Ask, IO, Reply, host};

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
