//! # The pure parts
//!
//! Flags, format variants, `From_` lines, paths, the store and the
//! scanner: no I/O, no coroutine.

extern crate alloc;

mod flag {
    use alloc::string::ToString;

    use io_mbox::flag::{MboxFlag, MboxFlags, MboxKeyword, MboxKeywordError};

    fn flags(list: &[MboxFlag]) -> MboxFlags {
        list.iter().cloned().collect()
    }

    fn keyword(keyword: &str) -> MboxFlag {
        MboxFlag::Keyword(MboxKeyword::new(keyword).unwrap())
    }

    #[test]
    fn a_keyword_that_would_not_read_back_is_refused() {
        let forged = "x\n\nFrom z@z Mon Jan  1 00:00:00 2024\nSubject: forged";
        for bad in [
            "a b", "a,b", "a\tb", "a\r", forged, "a\0", "\u{7f}", "\u{85}a",
        ] {
            let err = MboxKeyword::new(bad).unwrap_err();
            assert_eq!(err, MboxKeywordError::Unwritable(bad.into()), "{bad:?}");
        }
        for bad in ["\u{a0}a", "a\u{2003}"] {
            assert!(MboxKeyword::new(bad).is_err(), "{bad:?}");
        }
        assert_eq!(MboxKeyword::new(""), Err(MboxKeywordError::Empty));
        let long = "a".repeat(256);
        assert_eq!(MboxKeyword::new(long), Err(MboxKeywordError::TooLong(256)));

        let longest = "a".repeat(255);
        for good in [
            "$Label1",
            "\\Custom",
            "caf\u{e9}",
            "a\u{a0}b",
            longest.as_str(),
        ] {
            let set = flags(&[keyword(good), MboxFlag::Seen]);
            assert_eq!(MboxFlags::from_header(&set.to_header(true)), set);
            let keys = set.to_mozilla_keys(false);
            assert_eq!(MboxFlags::from_header(&keys), flags(&[keyword(good)]));
        }
    }

    #[test]
    fn a_field_token_that_is_no_keyword_is_left_out() {
        let block = b"X-Keywords: ok \x01bad also,\xc2\x85nel\n";
        let expected = flags(&[keyword("ok"), keyword("also")]);
        assert_eq!(MboxFlags::from_header(block), expected);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn a_keyword_is_checked_when_deserialized() {
        use serde::{
            Deserialize,
            de::{IntoDeserializer, value::Error},
        };

        let good: Result<MboxKeyword, Error> = MboxKeyword::deserialize("a".into_deserializer());
        assert_eq!(good.unwrap().as_str(), "a");
        let bad: Result<MboxKeyword, Error> = MboxKeyword::deserialize("a b".into_deserializer());
        assert!(bad.is_err());
    }

    #[test]
    fn c_client_fields_parse() {
        let block = b"Subject: x\nStatus: RO\nX-Status: AFTD\nX-Keywords: $Label1, work\n  junk\n";
        let expected = flags(&[
            MboxFlag::Seen,
            MboxFlag::Old,
            MboxFlag::Answered,
            MboxFlag::Flagged,
            MboxFlag::Draft,
            MboxFlag::Deleted,
            keyword("$Label1"),
            keyword("work"),
            keyword("junk"),
        ]);
        assert_eq!(MboxFlags::from_header(block), expected);
    }

    #[test]
    fn mozilla_fields_are_a_fallback() {
        let block = b"X-Mozilla-Status: 0005\nX-Mozilla-Keys: todo\n";
        let expected = flags(&[MboxFlag::Seen, MboxFlag::Flagged, keyword("todo")]);
        assert_eq!(MboxFlags::from_header(block), expected);

        let block = b"X-Mozilla-Status: 000a\nStatus: O\n";
        assert_eq!(MboxFlags::from_header(block), flags(&[MboxFlag::Old]));

        let block = b"X-Mozilla-Status: zz\n";
        assert!(MboxFlags::from_header(block).is_empty());

        let block = b"Status: RXO\nX-Status: ZF\n";
        let expected = flags(&[MboxFlag::Seen, MboxFlag::Old, MboxFlag::Flagged]);
        assert_eq!(MboxFlags::from_header(block), expected);
    }

    #[test]
    fn header_round_trips() {
        let all = flags(&[
            MboxFlag::Seen,
            MboxFlag::Old,
            MboxFlag::Answered,
            MboxFlag::Flagged,
            MboxFlag::Draft,
            MboxFlag::Deleted,
            keyword("a"),
            keyword("b"),
        ]);
        let header = all.to_header(false);
        assert_eq!(
            header,
            b"Status: RO\nX-Status: AFTD\nX-Keywords: a b\n".as_slice()
        );
        assert_eq!(MboxFlags::from_header(&header), all);

        let header = flags(&[MboxFlag::Flagged]).to_header(true);
        assert_eq!(header, b"X-Status: F\r\n".as_slice());
        assert!(MboxFlags::default().to_header(false).is_empty());
    }

    #[test]
    fn set_operations() {
        let mut set = MboxFlags::default();
        assert!(set.insert(MboxFlag::Seen));
        assert!(!set.insert(MboxFlag::Seen));
        assert!(set.contains(&MboxFlag::Seen));
        set.extend([MboxFlag::Draft]);
        assert_eq!(set.iter().count(), 2);
        assert!(set.remove(&MboxFlag::Seen));
        assert!(!set.remove(&MboxFlag::Seen));
        assert_eq!(keyword("k").to_string(), "k");
        assert_eq!(MboxFlag::Deleted.to_string(), "deleted");
        for (flag, name) in [
            (MboxFlag::Seen, "seen"),
            (MboxFlag::Old, "old"),
            (MboxFlag::Answered, "answered"),
            (MboxFlag::Flagged, "flagged"),
            (MboxFlag::Draft, "draft"),
        ] {
            assert_eq!(flag.to_string(), name);
        }
    }
}

mod format {
    use alloc::string::ToString;

    use io_mbox::format::MboxFormat;

    const BODY: &[u8] = b"From a\n>From b\n>>From c\nFromage\n From d\n";

    #[test]
    fn mboxrd_round_trips() {
        let escaped = MboxFormat::MboxRd.escape(BODY);
        assert_eq!(
            escaped,
            b">From a\n>>From b\n>>>From c\nFromage\n From d\n".as_slice()
        );
        assert_eq!(MboxFormat::MboxRd.unescape(&escaped), BODY);
    }

    #[test]
    fn mboxo_quotes_bare_from_lines_only() {
        let escaped = MboxFormat::MboxO.escape(BODY);
        assert_eq!(
            escaped,
            b">From a\n>From b\n>>From c\nFromage\n From d\n".as_slice()
        );
        let unescaped = MboxFormat::MboxO.unescape(&escaped);
        assert_eq!(
            unescaped,
            b"From a\nFrom b\n>>From c\nFromage\n From d\n".as_slice()
        );
    }

    #[test]
    fn mboxcl2_is_verbatim() {
        assert_eq!(MboxFormat::MboxCl2.escape(BODY), BODY);
        assert_eq!(MboxFormat::MboxCl2.unescape(BODY), BODY);
        assert!(MboxFormat::MboxCl2.has_content_length());
        assert!(MboxFormat::MboxCl.has_content_length());
        assert!(!MboxFormat::MboxRd.has_content_length());
    }

    #[test]
    fn crlf_and_missing_final_newline() {
        let body = b"From a\r\nx\r\nFrom b";
        let escaped = MboxFormat::MboxRd.escape(body);
        assert_eq!(escaped, b">From a\r\nx\r\n>From b".as_slice());
        assert_eq!(MboxFormat::MboxRd.unescape(&escaped), body);
    }

    #[test]
    fn names_round_trip() {
        for format in [
            MboxFormat::MboxO,
            MboxFormat::MboxRd,
            MboxFormat::MboxCl,
            MboxFormat::MboxCl2,
        ] {
            assert_eq!(format.to_string().parse::<MboxFormat>(), Ok(format));
        }
        assert_eq!("MBOXRD".parse::<MboxFormat>(), Ok(MboxFormat::MboxRd));
        assert!("maildir".parse::<MboxFormat>().is_err());
    }
}

mod from_line {
    use io_mbox::from_line::MboxFromLine;

    /// The longest line the scanner holds, as the spec says.
    const LINE_CAP: usize = 4096;

    fn parse(line: &str) -> Option<MboxFromLine> {
        MboxFromLine::parse(line.as_bytes())
    }

    #[test]
    fn only_a_from_line_opens_an_mbox() {
        assert!(MboxFromLine::opens_mbox(b""));
        assert!(MboxFromLine::opens_mbox(b"\n\r\n"));
        assert!(MboxFromLine::opens_mbox(
            b"From a@b Mon Jan  1 00:00:00 2024\n"
        ));
        assert!(MboxFromLine::opens_mbox(
            b"\nFrom - Mon Jan  1 00:00:00 2024\n"
        ));
        assert!(!MboxFromLine::opens_mbox(
            b"root:x:0:0:root:/root:/bin/sh\n"
        ));
        assert!(!MboxFromLine::opens_mbox(b"Subject: hi\n\nFrom a@b\n"));
        assert!(!MboxFromLine::opens_mbox(b"\x00\xff"));
    }

    #[test]
    fn real_world_lines_parse() {
        let cases = [
            (
                "From MAILER-DAEMON Thu Jan 18 21:41:44 2024\n",
                "MAILER-DAEMON",
                1_705_614_104,
            ),
            (
                "From dev-return-98476@httpd.apache.org  Tue Jan  2 13:47:51 2024\n",
                "dev-return-98476@httpd.apache.org",
                1_704_203_271,
            ),
            ("From mboxrd@z Thu Jan  1 00:00:00 1970\n", "mboxrd@z", 0),
            ("From - Mon Jan 01 00:00:00 2024\r\n", "-", 1_704_067_200),
            (
                "From 1780@xxx Mon Jan 01 01:00:00 +0100 2024\n",
                "1780@xxx",
                1_704_067_200,
            ),
            ("From a@b Mon Jan 1 00:00 CET 2024", "a@b", 1_704_067_200),
            ("From a@b Fri Jun 23 02:56:55 00", "a@b", 961_729_015),
            (
                "From a@b Mon Jan  1 00:00:00 -0100 2024",
                "a@b",
                1_704_070_800,
            ),
            (
                "From a@b Mon Jan  1 00:00:00 2024 remote from uunet",
                "a@b",
                1_704_067_200,
            ),
            (
                "From \"john doe\"@x Mon Jan  1 00:00:00 2024",
                "\"john doe\"@x",
                1_704_067_200,
            ),
            ("From  Mon Jan  1 00:00:00 2024", "", 1_704_067_200),
        ];

        for (line, sender, timestamp) in cases {
            let parsed = parse(line).unwrap_or_else(|| panic!("{line:?} should parse"));
            assert_eq!(parsed.sender, sender, "{line:?}");
            assert_eq!(parsed.timestamp, timestamp, "{line:?}");
        }
    }

    #[test]
    fn body_lines_do_not_parse() {
        for line in [
            "From the man page:\n",
            "From: someone@example.org\n",
            "From Monday on we meet at 10:00 in 2024\n",
            "From a@b Mon Jan 32 00:00:00 2024\n",
            "From a@b Mon Jan 1 25:00:00 2024\n",
            "From a@b Mon Jan 1 00:00:00\n",
            ">From a@b Mon Jan  1 00:00:00 2024\n",
            "From a@b Mon Foo  1 00:00:00 2024\n",
        ] {
            assert_eq!(parse(line), None, "{line:?}");
        }
    }

    #[test]
    fn format_round_trips() {
        for secs in [0, 1_704_067_200, 951_782_400, 4_102_444_799, -86_400] {
            let line = MboxFromLine::format("a@b", secs);
            let parsed = MboxFromLine::parse(&line).unwrap();
            assert_eq!(parsed.sender, "a@b");
            assert_eq!(parsed.timestamp, secs);
        }
        assert_eq!(
            MboxFromLine::format("a@b", 0),
            b"From a@b Thu Jan  1 00:00:00 1970\n".as_slice()
        );
    }

    #[test]
    fn format_replaces_unusable_senders() {
        let line = MboxFromLine::format("", 0);
        assert!(line.starts_with(b"From MAILER-DAEMON "));
        let line = MboxFromLine::format("a b", 0);
        assert!(line.starts_with(b"From MAILER-DAEMON "));
    }

    #[test]
    fn format_replaces_a_sender_too_long_for_a_line() {
        let longest = "a".repeat(4065);
        let line = MboxFromLine::format(&longest, 0);
        assert_eq!(line.len(), LINE_CAP);
        assert_eq!(MboxFromLine::parse(&line).unwrap().sender, longest);

        let line = MboxFromLine::format(&"a".repeat(4066), 0);
        assert!(line.starts_with(b"From MAILER-DAEMON "));
    }

    #[test]
    fn format_keeps_the_year_to_four_digits() {
        const FIRST: i64 = -62_167_219_200;
        const LAST: i64 = 253_402_300_799;

        for (secs, kept) in [
            (i64::MIN, FIRST),
            (FIRST - 1, FIRST),
            (FIRST, FIRST),
            (-62_000_000_000, -62_000_000_000),
            (-31_000_000_000, -31_000_000_000),
            (LAST, LAST),
            (LAST + 1, LAST),
            (i64::MAX, LAST),
        ] {
            let line = MboxFromLine::format("a@b", secs);
            let parsed = MboxFromLine::parse(&line);
            assert_eq!(parsed.map(|from| from.timestamp), Some(kept), "{secs}");
        }
    }
}

mod path {
    use alloc::vec::Vec;

    use io_mbox::path::{MboxFsPath, MboxPath};

    #[test]
    fn join_inserts_one_separator() {
        assert_eq!(MboxFsPath::new("a").join("b").as_str(), "a/b");
        assert_eq!(MboxFsPath::new("a/").join("b").as_str(), "a/b");
        assert_eq!(MboxFsPath::default().join("b").as_str(), "b");
    }

    #[test]
    fn file_name_and_parent() {
        let path = MboxFsPath::new("/var/mail/root");
        assert_eq!(path.file_name(), Some("root"));
        assert_eq!(path.parent(), Some(MboxFsPath::new("/var/mail")));
        assert_eq!(
            MboxFsPath::new("/root").parent(),
            Some(MboxFsPath::new("/"))
        );
        assert_eq!(MboxFsPath::new("root").parent(), None);
        assert_eq!(MboxFsPath::new("a/").file_name(), None);
        assert_eq!(MboxFsPath::new("a").file_name(), Some("a"));
    }

    #[test]
    fn with_suffix_appends_to_the_final_component() {
        let path = MboxFsPath::new("/var/mail/root").with_suffix(".lock");
        assert_eq!(path.as_str(), "/var/mail/root.lock");
    }

    #[test]
    fn strip_prefix_drops_the_separator() {
        let root = MboxFsPath::new("/mail");
        assert_eq!(
            MboxFsPath::new("/mail/a/b").strip_prefix(&root),
            Some("a/b")
        );
        assert_eq!(MboxFsPath::new("/mail").strip_prefix(&root), Some(""));
        assert_eq!(MboxFsPath::new("/mailx").strip_prefix(&root), None);
        let root = MboxFsPath::new("/mail/");
        assert_eq!(MboxFsPath::new("/mail/a").strip_prefix(&root), Some("a"));
    }

    #[test]
    fn mbox_path_components_skip_empties() {
        let path = MboxPath::from("/lists//rust/");
        let parts: Vec<&str> = path.components().collect();
        assert_eq!(parts, ["lists", "rust"]);
        assert!(MboxPath::from("//").is_empty());
    }

    #[test]
    fn only_a_name_below_the_root_names_an_mbox() {
        for name in ["a", "/lists//rust/", "...", "a..b", ".hidden"] {
            assert!(MboxPath::from(name).names_mbox(), "{name}");
        }
        for name in ["", "/", ".", "..", "a/./b", "a/../b", "../a", "a\0b"] {
            assert!(!MboxPath::from(name).names_mbox(), "{name:?}");
        }
    }
}

mod store {
    use io_mbox::{
        path::{MboxFsPath, MboxPath},
        store::MboxStore,
    };

    fn store(thunderbird: bool) -> MboxStore {
        MboxStore {
            root: MboxFsPath::new("/mail"),
            inbox: Some(MboxFsPath::new("/var/mail/me")),
            thunderbird,
        }
    }

    #[test]
    fn inbox_resolves_to_the_spool() {
        let store = store(false);
        let spool = MboxFsPath::new("/var/mail/me");
        assert_eq!(store.resolve(&MboxPath::from("inbox")), Some(spool.clone()));
        assert_eq!(store.relative(&spool), Some(MboxPath::from("INBOX")));
    }

    #[test]
    fn a_name_of_a_side_file_does_not_resolve() {
        let store = store(false);
        for name in ["x.lock", "x.msf", ".lock", "a.lock/b", "a/b.msf"] {
            assert_eq!(store.resolve(&MboxPath::from(name)), None, "{name}");
        }
        for name in ["x.locked", "lock", "x.lock.old", "msf/a"] {
            assert!(store.resolve(&MboxPath::from(name)).is_some(), "{name}");
        }
    }

    #[test]
    fn a_name_leaving_the_root_does_not_resolve() {
        for store in [store(false), store(true)] {
            for name in ["", ".", "..", "../x", "a/../../x", "a/./b", "a\0"] {
                assert_eq!(store.resolve(&MboxPath::from(name)), None, "{name:?}");
            }
        }
    }

    #[test]
    fn inbox_without_spool_is_a_plain_file() {
        let store = MboxStore {
            inbox: None,
            ..store(false)
        };
        let path = store.resolve(&MboxPath::from("INBOX")).unwrap();
        assert_eq!(path.as_str(), "/mail/INBOX");
    }

    #[test]
    fn plain_layout_round_trips() {
        let store = store(false);
        let path = store.resolve(&MboxPath::from("lists/rust")).unwrap();
        assert_eq!(path.as_str(), "/mail/lists/rust");
        assert_eq!(store.relative(&path), Some(MboxPath::from("lists/rust")));
    }

    #[test]
    fn thunderbird_layout_round_trips() {
        let store = store(true);
        let path = store.resolve(&MboxPath::from("a/b/c")).unwrap();
        assert_eq!(path.as_str(), "/mail/a.sbd/b.sbd/c");
        assert_eq!(store.relative(&path), Some(MboxPath::from("a/b/c")));
    }

    #[test]
    fn outside_paths_have_no_name() {
        let store = store(false);
        assert_eq!(store.relative(&MboxFsPath::new("/elsewhere/x")), None);
        assert_eq!(store.relative(&MboxFsPath::new("/mail")), None);
    }
}

mod scan {
    use alloc::vec::Vec;

    use io_mbox::{
        entry::{MboxEntry, MboxSpan},
        flag::MboxFlag,
        scan::{MboxScanner, MboxScannerOptions},
    };

    /// Unchecked `Content-Length` ranges a scan nests at most, the spec's
    /// five scans less the outer one.
    const DEPTH_CAP: u8 = 4;

    fn scan(bytes: &[u8], chunk: usize, opts: MboxScannerOptions) -> Vec<MboxEntry> {
        let mut scanner = MboxScanner::new(0, opts);
        let mut entries = Vec::new();
        for piece in bytes.chunks(chunk.max(1)) {
            entries.extend(scanner.feed(piece));
        }
        entries.extend(scanner.finish());
        entries
    }

    fn scan_all_chunk_sizes(bytes: &[u8], opts: MboxScannerOptions) -> Vec<MboxEntry> {
        let reference = scan(bytes, bytes.len().max(1), opts.clone());
        for chunk in [1, 2, 3, 7, 64, 4095, 4096, 4097] {
            assert_eq!(scan(bytes, chunk, opts.clone()), reference, "chunk {chunk}");
        }
        reference
    }

    fn message<'a>(bytes: &'a [u8], entry: &MboxEntry) -> &'a [u8] {
        &bytes[entry.message_offset as usize..entry.end() as usize]
    }

    const MBOX: &[u8] = b"\
From a@b Mon Jan  1 00:00:00 2024
Subject: one
Status: RO

body one
From the man page
>From quoted

From c@d Tue Jan  2 00:00:00 2024
Subject: two
X-Status: F

body two

";

    #[test]
    fn splits_on_from_lines_after_blank_lines() {
        let entries = scan_all_chunk_sizes(MBOX, Default::default());
        assert_eq!(entries.len(), 2);

        assert_eq!(entries[0].offset, 0);
        assert_eq!(entries[0].sender, "a@b");
        assert_eq!(
            message(MBOX, &entries[0]),
            b"Subject: one\nStatus: RO\n\nbody one\nFrom the man page\n>From quoted\n".as_slice()
        );
        assert_eq!(entries[0].header_len, 24);
        assert!(entries[0].flags.contains(&MboxFlag::Seen));
        assert_eq!(
            entries[0].flag_spans,
            [MboxSpan {
                offset: 13,
                len: 11
            }]
        );

        assert_eq!(
            message(MBOX, &entries[1]),
            b"Subject: two\nX-Status: F\n\nbody two\n".as_slice()
        );
        assert_eq!(entries[1].timestamp, 1_704_153_600);
        assert!(entries[1].flags.contains(&MboxFlag::Flagged));
    }

    #[test]
    fn ids_ignore_volatile_fields() {
        let a = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody\n";
        let b = b"From z@z Tue Jan  2 00:00:00 2024\nStatus: RO\nSubject: x\nX-UID: 4\nX-Keywords: a,\n b\n\nbody\n";
        let c = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: y\n\nbody\n";
        let a = scan(a, 4096, Default::default());
        let b = scan(b, 4096, Default::default());
        let c = scan(c, 4096, Default::default());
        assert_eq!(a[0].id, b[0].id);
        assert_ne!(a[0].id, c[0].id);
        assert_eq!(a[0].id.len(), 16);
        assert_eq!(b[0].flag_spans.len(), 2);
    }

    #[test]
    fn duplicates_are_numbered() {
        let one = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody\n\n";
        let mut bytes = Vec::new();
        for _ in 0..3 {
            bytes.extend_from_slice(one);
        }
        let entries = scan_all_chunk_sizes(&bytes, Default::default());
        let hash = entries[0].id.clone();
        assert_eq!(entries[1].id, alloc::format!("{hash}-2"));
        assert_eq!(entries[2].id, alloc::format!("{hash}-3"));

        let mut scanner = MboxScanner::new(0, Default::default());
        scanner.seed([hash.as_str(), entries[1].id.as_str()]);
        let mut resumed = scanner.feed(one);
        resumed.extend(scanner.finish());
        assert_eq!(resumed[0].id, entries[2].id);
    }

    #[test]
    fn from_lines_need_a_blank_line_before() {
        let bytes =
            b"From a@b Mon Jan  1 00:00:00 2024\n\nline\nFrom c@d Mon Jan  1 00:00:00 2024\n";
        let entries = scan_all_chunk_sizes(bytes, Default::default());
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn preamble_and_crlf() {
        let bytes = b"garbage\r\nFrom a@b Mon Jan  1 00:00:00 2024\r\nSubject: x\r\n\r\nbody\r\n\r\nFrom c@d Mon Jan  1 00:00:00 2024\r\n\r\n";
        let entries = scan_all_chunk_sizes(bytes, Default::default());
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].offset, 9);
        assert!(entries[0].crlf);
        assert_eq!(
            message(bytes, &entries[0]),
            b"Subject: x\r\n\r\nbody\r\n".as_slice()
        );
        assert_eq!(entries[0].header_len, 12);
        assert_eq!(entries[1].len, 0);
        assert_eq!(entries[1].header_len, 0);
    }

    #[test]
    fn missing_final_newline_and_empty_input() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody";
        let entries = scan_all_chunk_sizes(bytes, Default::default());
        assert_eq!(
            message(bytes, &entries[0]),
            b"Subject: x\n\nbody".as_slice()
        );
        assert!(scan(b"", 1, Default::default()).is_empty());
        assert!(scan(b"not an mbox\n\n", 1, Default::default()).is_empty());

        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: x";
        let entries = scan_all_chunk_sizes(bytes, Default::default());
        assert_eq!(entries[0].header_len, entries[0].len);
    }

    #[test]
    fn content_length_protects_the_body() {
        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nContent-Length: 39\n\nx\n\nFrom c@d Mon Jan  1 00:00:00 2024\nz\n\nFrom e@f Mon Jan  1 00:00:00 2024\n\n";
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };
        assert_eq!(scan_all_chunk_sizes(bytes, opts).len(), 2);
        assert_eq!(scan_all_chunk_sizes(bytes, Default::default()).len(), 3);

        let bytes = b"From a@b Mon Jan  1 00:00:00 2024\nContent-Length: 34\n\nFrom c@d Mon Jan  1 00:00:00 2024\n\nFrom e@f Mon Jan  1 00:00:00 2024\nContent-Length: 0\n\nFrom g@h Mon Jan  1 00:00:00 2024\n";
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };
        assert_eq!(scan_all_chunk_sizes(bytes, opts).len(), 3);
    }

    #[test]
    fn a_content_length_off_the_message_boundary_is_ignored() {
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };
        let one = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: 1\nContent-Length: 2\n\nx\n\n";
        let three = b"From c@d Mon Jan  1 00:00:00 2024\nSubject: 3\n\nz\n\n";
        let four = b"From e@f Mon Jan  1 00:00:00 2024\nSubject: 4\n\nw\n\n";

        for length in ["9999", "40", "9"] {
            let mut bytes = one.to_vec();
            bytes.extend_from_slice(b"From g@h Mon Jan  1 00:00:00 2024\nSubject: 2\n");
            bytes.extend_from_slice(alloc::format!("Content-Length: {length}\n").as_bytes());
            bytes.extend_from_slice(b"\nbody two\n\n");
            bytes.extend_from_slice(three);
            bytes.extend_from_slice(four);

            let entries = scan_all_chunk_sizes(&bytes, opts.clone());
            let senders: Vec<&str> = entries.iter().map(|e| e.sender.as_str()).collect();
            assert_eq!(senders, ["a@b", "g@h", "c@d", "e@f"], "length {length}");
            assert_eq!(
                message(&bytes, &entries[1]),
                alloc::format!("Subject: 2\nContent-Length: {length}\n\nbody two\n").as_bytes()
            );
            assert_eq!(entries, scan(&bytes, bytes.len(), Default::default()));
            check_invariants(&bytes, opts.clone());
        }
    }

    #[test]
    fn a_content_length_on_the_message_boundary_protects() {
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };
        let body = b"x\n\nFrom c@d Mon Jan  1 00:00:00 2024\nz\n";
        let mut bytes = b"From a@b Mon Jan  1 00:00:00 2024\n".to_vec();
        bytes.extend_from_slice(alloc::format!("Content-Length: {}\n\n", body.len()).as_bytes());
        bytes.extend_from_slice(body);
        let alone = bytes.clone();
        bytes.extend_from_slice(b"\nFrom e@f Mon Jan  1 00:00:00 2024\n\n");

        assert_eq!(scan_all_chunk_sizes(&bytes, opts.clone()).len(), 2);
        assert_eq!(scan_all_chunk_sizes(&alone, opts.clone()).len(), 1);
        check_invariants(&bytes, opts);
    }

    /// Builds `count` messages, each one the body of the one before and
    /// declaring it whole.
    fn nested(count: usize) -> Vec<u8> {
        let mut units = Vec::new();
        let mut len = b"body\n".len();
        for _ in 0..count {
            let unit = format!("From a@b Mon Jan  1 00:00:00 2024\nContent-Length: {len}\n\n");
            len += unit.len();
            units.push(unit);
        }

        let mut bytes: Vec<u8> = units.iter().rev().flat_map(|unit| unit.bytes()).collect();
        bytes.extend_from_slice(b"body\n");
        bytes
    }

    #[test]
    fn nested_content_lengths_fit_a_small_stack() {
        let run = || {
            let opts = MboxScannerOptions {
                content_length: true,
                ..Default::default()
            };
            scan(&nested(4000), usize::MAX, opts).len()
        };

        let thread = std::thread::Builder::new().stack_size(256 * 1024);
        assert_eq!(thread.spawn(run).unwrap().join().unwrap(), 1);
    }

    #[test]
    fn nested_content_lengths_wrong_at_the_same_line_are_all_ignored() {
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };
        let bytes = b"\
From a@b Mon Jan  1 00:00:00 2024
Content-Length: 90

From c@d Mon Jan  1 00:00:00 2024
Content-Length: 36


From e@f Mon Jan  1 00:00:00 2024

From g@h Mon Jan  1 00:00:00 2024
Content-Length: 34

x

From i@j Mon Jan  1 00:00:00 2024
y
";

        let entries = scan_all_chunk_sizes(bytes, opts.clone());
        let senders: Vec<&str> = entries.iter().map(|e| e.sender.as_str()).collect();
        assert_eq!(senders, ["a@b", "c@d", "e@f", "g@h", "i@j"]);
        assert_eq!(entries, scan(bytes, bytes.len(), Default::default()));
        check_invariants(bytes, opts);
    }

    #[test]
    fn a_content_length_inside_four_unchecked_ranges_is_ignored() {
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };
        let outer = "From o@o Mon Jan  1 00:00:00 2024\nContent-Length: 9999\n\n";
        let body = "x\n\nFrom q@q Mon Jan  1 00:00:00 2024\ny\n";
        let inner = format!(
            "From i@i Mon Jan  1 00:00:00 2024\nContent-Length: {}\n\n{body}",
            body.len()
        );

        for ranges in 0..=DEPTH_CAP as usize {
            let bytes = [outer.repeat(ranges), inner.clone()].concat();
            let entries = scan_all_chunk_sizes(bytes.as_bytes(), opts.clone());
            let senders: Vec<&str> = entries.iter().map(|e| e.sender.as_str()).collect();

            let mut expected = vec!["o@o"; ranges];
            expected.push("i@i");
            if ranges == DEPTH_CAP as usize {
                expected.push("q@q");
            }
            assert_eq!(senders, expected);
            check_invariants(bytes.as_bytes(), opts.clone());
        }
    }

    #[test]
    fn a_content_length_proved_wrong_frees_its_nesting_level() {
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };
        let wrong = "From w@w Mon Jan  1 00:00:00 2024\nContent-Length: 40\n\nx\n\n";
        let body = "x\n\nFrom q@q Mon Jan  1 00:00:00 2024\ny\n";
        let right = format!(
            "From r@r Mon Jan  1 00:00:00 2024\nContent-Length: {}\n\n{body}\n",
            body.len()
        );
        let last = "From z@z Mon Jan  1 00:00:00 2024\n";
        let bytes = [&wrong.repeat(6), right.as_str(), last].concat();

        let entries = scan_all_chunk_sizes(bytes.as_bytes(), opts.clone());
        let senders: Vec<&str> = entries.iter().map(|e| e.sender.as_str()).collect();
        assert_eq!(
            senders,
            ["w@w", "w@w", "w@w", "w@w", "w@w", "w@w", "r@r", "z@z"]
        );
        check_invariants(bytes.as_bytes(), opts);
    }

    #[test]
    fn duplicates_are_numbered_through_an_ignored_content_length() {
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };
        let one = "From a@b Mon Jan  1 00:00:00 2024\nSubject: x\n\nbody\n\n";
        let wrong =
            "From a@b Mon Jan  1 00:00:00 2024\nSubject: x\nContent-Length: 9999\n\nbody\n\n";
        let bytes = [one, wrong, one, one].concat();

        let entries = scan_all_chunk_sizes(bytes.as_bytes(), opts);
        let hash = entries[0].id.clone();
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                hash.clone(),
                format!("{hash}-2"),
                format!("{hash}-3"),
                format!("{hash}-4")
            ]
        );
    }

    #[test]
    fn a_content_length_past_the_last_offset_is_ignored() {
        let opts = MboxScannerOptions {
            content_length: true,
            ..Default::default()
        };

        for body in ["x\n\n", ""] {
            let mut bytes = b"From a@b Mon Jan  1 00:00:00 2024\n".to_vec();
            bytes.extend_from_slice(b"Content-Length: 18446744073709551615\n\n");
            bytes.extend_from_slice(body.as_bytes());
            bytes.extend_from_slice(b"From c@d Mon Jan  1 00:00:00 2024\n\ny\n");

            let entries = scan_all_chunk_sizes(&bytes, opts.clone());
            assert_eq!(entries.len(), 2, "body {body:?}");
            assert_eq!(entries, scan(&bytes, bytes.len(), Default::default()));
            check_invariants(&bytes, opts.clone());
        }
    }

    #[test]
    fn long_lines_stream() {
        let mut bytes = b"From a@b Mon Jan  1 00:00:00 2024\nX-Long: ".to_vec();
        bytes.extend(core::iter::repeat_n(b'x', 10_000));
        bytes.extend_from_slice(b"\nStatus: R\n\n");
        bytes.extend(core::iter::repeat_n(b'y', 10_000));
        bytes.extend_from_slice(b"\n\nFrom c@d Mon Jan  1 00:00:00 2024\n\n");
        let mut preamble = core::iter::repeat_n(b'z', 5000).collect::<Vec<u8>>();
        preamble.push(b'\n');
        preamble.extend_from_slice(&bytes);

        let opts = MboxScannerOptions {
            header: true,
            ..Default::default()
        };
        let entries = scan_all_chunk_sizes(&preamble, opts);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].flags.contains(&MboxFlag::Seen));
        assert_eq!(entries[0].header.len() as u64, entries[0].header_len);
        assert_eq!(entries[0].len, 10_009 + 10 + 1 + 10_001);
    }

    #[test]
    fn pseudo_message_is_marked() {
        let bytes = b"From MAILER_DAEMON Mon Jan  1 00:00:00 2024\nSubject: DON'T DELETE THIS MESSAGE -- FOLDER INTERNAL DATA\nX-IMAP: 1 2\n\nx\n\nFrom a@b Mon Jan  1 00:00:00 2024\nX-IMAPbase: 1 2\n\n";
        let entries = scan(bytes, 4096, Default::default());
        assert!(entries[0].pseudo);
        assert!(!entries[1].pseudo);
    }

    /// Checks what must hold whatever the input: chunking does not matter,
    /// entries lie in order inside the input, and each one scans back to
    /// itself when its own range is scanned alone, which is what a read
    /// relies on.
    fn check_invariants(bytes: &[u8], opts: MboxScannerOptions) {
        let entries = scan(bytes, bytes.len().max(1), opts.clone());
        for chunk in [1, 3, 64] {
            assert_eq!(scan(bytes, chunk, opts.clone()), entries, "chunk {chunk}");
        }

        let mut previous_end = 0;
        for entry in &entries {
            assert!(entry.offset >= previous_end);
            assert!(entry.offset < entry.message_offset);
            assert!(entry.end() <= bytes.len() as u64);
            assert!(entry.header_len <= entry.len);
            for span in &entry.flag_spans {
                assert!(span.offset + span.len <= entry.header_len);
            }
            previous_end = entry.end();

            let range = &bytes[entry.offset as usize..entry.end() as usize];
            let mut scanner = MboxScanner::new(entry.offset, opts.clone());
            let mut alone = scanner.feed(range);
            if range.ends_with(b"\n") {
                alone.extend(scanner.feed(b"\n"));
            }
            alone.extend(scanner.finish());
            assert_eq!(alone.len(), 1);
            assert_eq!(alone[0].id, entry.id.split('-').next().unwrap());
            assert_eq!(alone[0].len, entry.len);
        }
    }

    #[test]
    fn random_inputs_hold_invariants() {
        const TOKENS: [&[u8]; 16] = [
            b"From ",
            b"a@b",
            b" Mon Jan  1 00:00:00 2024",
            b"\n",
            b"\n",
            b"\r\n",
            b">",
            b"Status: RO",
            b"X-Status: F",
            b"Content-Length: 3",
            b"X-Keywords: a",
            b"Subject: s",
            b" ",
            b"x",
            b"\n\nFrom a@b Mon Jan  1 00:00:00 2024\n",
            b"X-IMAP: 1",
        ];
        const NESTED: [&[u8]; 12] = [
            b"From a@b Mon Jan  1 00:00:00 2024\n",
            b"\nFrom c@d Mon Jan  1 00:00:00 2024\n",
            b"\n",
            b"\n",
            b"x\n",
            b"Subject: s\n",
            b"Content-Length: 3\n",
            b"Content-Length: 36\n",
            b"Content-Length: 37\n",
            b"Content-Length: 90\n",
            b"Content-Length: 9999\n\n",
            b"Content-Length: 18446744073709551615\n",
        ];

        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        for tokens in [TOKENS.as_slice(), NESTED.as_slice()] {
            for _ in 0..3000 {
                let len = next() % 60;
                let mut bytes = Vec::new();
                for _ in 0..len {
                    bytes.extend_from_slice(tokens[(next() % tokens.len() as u64) as usize]);
                }
                let content_length = next() % 2 == 0;
                let opts = MboxScannerOptions {
                    content_length,
                    header: true,
                };
                check_invariants(&bytes, opts);
            }
        }
    }
}
