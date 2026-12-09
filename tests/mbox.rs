//! # Mailboxes
//!
//! Creating, deleting, listing and renaming whole mailboxes on the
//! scripted host.

extern crate alloc;

mod scripted;

mod create {
    use alloc::vec::Vec;

    use io_free::fs::{FsError, file::FsFileWriteMode};

    use io_mbox::{mbox::create::*, path::MboxFsPath};

    use crate::scripted::{Ask, IO, Reply, script};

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

mod delete {
    use core::time::Duration;

    use io_free::fs::FsError;

    use io_mbox::{lock::MboxLockOptions, mbox::delete::*, path::MboxFsPath};

    use crate::scripted::{Ask, IO, Reply, script};

    fn delete(steps: &[(Ask, Reply)]) -> Result<(), MboxDeleteError> {
        let lock = MboxLockOptions {
            skip_dotlock: true,
            ..Default::default()
        };
        let path = MboxFsPath::new("a");
        script(mbox_delete(IO, &path, &lock, Duration::ZERO), steps)
    }

    #[test]
    fn removes_under_lock() {
        let steps = [
            (Ask::meta("a"), Reply::meta(0)),
            (Ask::FcntlLock("a".into()), Reply::Bool(true)),
            (Ask::meta("a"), Reply::meta(0)),
            (Ask::Remove("a".into()), Reply::Done),
            (Ask::Remove("a.msf".into()), Reply::not_found()),
            (Ask::FcntlUnlock("a".into()), Reply::Done),
        ];
        delete(&steps).unwrap();
    }

    #[test]
    fn missing_and_bad_replies_unlock() {
        let steps = [(Ask::meta("a"), Reply::not_found())];
        assert!(matches!(delete(&steps), Err(MboxDeleteError::NotFound(_))));

        let steps = [
            (Ask::meta("a"), Reply::meta(0)),
            (Ask::FcntlLock("a".into()), Reply::Bool(true)),
            (Ask::meta("a"), Reply::not_found()),
            (Ask::FcntlUnlock("a".into()), Reply::Done),
        ];
        assert!(matches!(delete(&steps), Err(MboxDeleteError::NotFound(_))));

        let steps = [
            (Ask::meta("a"), Reply::meta(0)),
            (Ask::FcntlLock("a".into()), Reply::Bool(true)),
            (Ask::meta("a"), Reply::meta(0)),
            (
                Ask::Remove("a".into()),
                Reply::Fail(FsError::PermissionDenied),
            ),
            (Ask::FcntlUnlock("a".into()), Reply::Done),
        ];
        assert!(matches!(delete(&steps), Err(MboxDeleteError::Fs(_))));

        let steps = [
            (Ask::meta("a"), Reply::meta(0)),
            (
                Ask::FcntlLock("a".into()),
                Reply::Fail(FsError::PermissionDenied),
            ),
        ];
        assert!(matches!(delete(&steps), Err(MboxDeleteError::Lock(_))));
    }
}

mod list {
    use alloc::{collections::BTreeMap, string::ToString, vec::Vec};

    use io_free::fs::{dir::FsDirEntry, path::FsKind};

    use io_mbox::{mbox::list::*, path::MboxFsPath, store::MboxStore};

    use crate::scripted::{Ask, IO, Reply, host, script};

    const FILE: (FsKind, bool) = (FsKind::File, false);
    const DIR: (FsKind, bool) = (FsKind::Dir, false);
    const DIR_LINK: (FsKind, bool) = (FsKind::Dir, true);
    const OTHER: (FsKind, bool) = (FsKind::Other, false);

    fn dir(entries: &[(&str, (FsKind, bool))]) -> Reply {
        let entries = entries.iter().map(|(name, (kind, link))| FsDirEntry {
            name: name.to_string(),
            kind: *kind,
            link: *link,
        });
        Reply::Dir(entries.collect())
    }

    #[test]
    fn walks_the_tree() {
        let store = MboxStore {
            root: MboxFsPath::new("/m"),
            inbox: Some(MboxFsPath::new("/var/mail/me")),
            thunderbird: true,
        };
        let root = dir(&[
            ("a", FILE),
            ("a.msf", FILE),
            ("a.sbd", DIR),
            (".hidden", FILE),
            ("b.lock", FILE),
            ("sock", OTHER),
        ]);
        let steps = [
            (Ask::Canonicalize("/m".into()), Reply::not_found()),
            (Ask::DirRead("/m".into()), root),
            (Ask::DirRead("/m/a.sbd".into()), dir(&[("c", FILE)])),
            (Ask::meta("/var/mail/me"), Reply::meta(0)),
        ];
        let mboxes = script(mbox_list(IO, &store), &steps).unwrap();
        let names: Vec<&str> = mboxes.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["INBOX", "a", "a/c"]);
    }

    #[test]
    fn walks_each_directory_once_whatever_links_lead_to_it() {
        let dirs = BTreeMap::from([
            (
                "/m",
                dir(&[
                    ("a", FILE),
                    ("back", DIR_LINK),
                    ("far", DIR_LINK),
                    ("gone", DIR_LINK),
                    ("sub", DIR),
                    ("twin", DIR_LINK),
                ]),
            ),
            ("/m/sub", dir(&[("b", FILE), ("up", DIR_LINK)])),
            (
                "/m/far",
                dir(&[("c", FILE), ("deep", DIR), ("self", DIR_LINK)]),
            ),
            ("/m/far/deep", dir(&[("d", FILE)])),
        ]);
        let canonical = BTreeMap::from([
            ("/m", "/real/m"),
            ("/m/back", "/real/m"),
            ("/m/far", "/far"),
            ("/m/twin", "/real/m/sub"),
            ("/m/sub/up", "/real/m"),
            ("/m/far/self", "/far"),
        ]);

        let store = MboxStore {
            root: MboxFsPath::new("/m"),
            ..Default::default()
        };
        let mut read = Vec::new();
        let mboxes = host(mbox_list(IO, &store), |ask| match ask {
            Ask::Canonicalize(path) => match canonical.get(path.as_str()) {
                Some(canonical) => Reply::Path(canonical.to_string()),
                None => Reply::not_found(),
            },
            Ask::DirRead(path) => {
                let reply = dirs[path.as_str()].clone();
                read.push(path);
                reply
            }
            ask => panic!("unexpected {ask:?}"),
        })
        .unwrap();

        let read: Vec<&str> = read.iter().map(|path| path.as_str()).collect();
        assert_eq!(read, ["/m", "/m/sub", "/m/far", "/m/far/deep"]);
        let names: Vec<&str> = mboxes.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["a", "far/c", "far/deep/d", "sub/b"]);
    }

    #[test]
    fn missing_inbox_and_bad_replies() {
        let store = MboxStore {
            root: MboxFsPath::new("/m"),
            inbox: Some(MboxFsPath::new("/m/in")),
            thunderbird: false,
        };
        let steps = [
            (Ask::Canonicalize("/m".into()), Reply::not_found()),
            (Ask::DirRead("/m".into()), dir(&[("in", FILE)])),
            (Ask::meta("/m/in"), Reply::not_found()),
        ];
        let mboxes = script(mbox_list(IO, &store), &steps).unwrap();
        assert!(mboxes.is_empty());

        let store = MboxStore::default();
        let steps = [
            (Ask::Canonicalize("".into()), Reply::not_found()),
            (Ask::DirRead("".into()), Reply::not_found()),
            (Ask::meta(""), Reply::not_found()),
        ];
        assert!(script(mbox_list(IO, &store), &steps).unwrap().is_empty());

        let steps = [
            (Ask::Canonicalize("".into()), Reply::not_found()),
            (
                Ask::DirRead("".into()),
                Reply::Fail(io_free::fs::FsError::PermissionDenied),
            ),
        ];
        let result = script(mbox_list(IO, &store), &steps);
        assert!(matches!(result, Err(MboxListError::Fs(_))));
    }

    #[test]
    fn a_root_that_is_a_file_fails() {
        let store = MboxStore {
            root: MboxFsPath::new("/m"),
            ..Default::default()
        };
        let steps = [
            (Ask::Canonicalize("/m".into()), Reply::Path("/m".into())),
            (Ask::DirRead("/m".into()), Reply::not_found()),
            (Ask::meta("/m"), Reply::meta(42)),
        ];
        let result = script(mbox_list(IO, &store), &steps);
        assert!(matches!(&result, Err(MboxListError::NotDir(root)) if root.as_str() == "/m"));
    }
}

mod rename {
    use io_mbox::{mbox::rename::*, path::MboxFsPath};

    use crate::scripted::{Ask, IO, Reply, script};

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
