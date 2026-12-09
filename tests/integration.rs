//! # Integration
//!
//! End-to-end flow of the std client against a temporary directory:
//!
//! ```text
//! LIST (empty) → CREATE inbox, archive, lists/rust → LIST
//!   → APPEND x3 → SYNC (rebuilt) → SYNC (reused) → GET
//!   → UPDATE flags → GET (flags read back) → COPY → MOVE
//!   → deliver behind the client's back → SYNC (resumed)
//!   → RENAME → DELETE → LIST
//! ```
//!
//! Then the locks against a concurrent writer: a busy dotlock, a stale
//! one, a busy fcntl lock held through another open file description.

mod on_disk;

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    time::{Duration, SystemTime},
};

use io_mbox::{
    client::{MboxRun, error::MboxClientError},
    entry::append::MboxEntryAppendError,
    entry::{append::MboxEntryAppendItem, update::MboxEntryUpdateEdit},
    flag::{MboxFlag, MboxFlags, MboxKeyword},
    index::sync::MboxIndexSyncOutcome,
    lock::{MboxLockOptions, acquire::MboxLockAcquireError},
    path::MboxFsPath,
};
use tempfile::{TempDir, tempdir};

use crate::on_disk::{OnDisk, now};

fn disk(tmp: &TempDir) -> OnDisk {
    let mut disk = OnDisk::new(tmp.path().join("mail"));
    disk.session.store.inbox = Some(tmp.path().join("spool").into());
    disk.session.temp_dir = Some(MboxFsPath::from(tmp.path().to_path_buf()));
    disk.session.lock.timeout_secs = Some(1);
    disk
}

fn item(subject: &str) -> MboxEntryAppendItem {
    let contents = format!(
        "From: Alice <alice@example.org>\nMessage-ID: <{subject}@example.org>\nSubject: {subject}\n\nFrom the start of a body line\n"
    );
    MboxEntryAppendItem {
        contents: contents.into_bytes(),
        ..Default::default()
    }
}

#[test]
fn end_to_end() {
    let _ = env_logger::try_init();
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);

    assert!(
        disk.app
            .mbox_list_readable(&disk.session)
            .unwrap()
            .is_empty()
    );

    fs::write(tmp.path().join("spool"), b"").unwrap();
    disk.app
        .mbox_create_by_name(&disk.session, "archive")
        .unwrap();
    disk.app
        .mbox_create_by_name(&disk.session, "lists/rust")
        .unwrap();
    assert!(matches!(
        disk.app.mbox_create_by_name(&disk.session, "archive"),
        Err(MboxClientError::MboxCreate(_))
    ));

    let names: Vec<String> = disk
        .app
        .mbox_list_readable(&disk.session)
        .unwrap()
        .into_iter()
        .map(|m| m.name.to_string())
        .collect();
    assert_eq!(names, ["INBOX", "archive", "lists/rust"]);

    let appended = disk
        .app
        .mbox_entry_append_by_name(
            &disk.session,
            "INBOX",
            vec![item("one"), item("two"), item("three")],
            now(),
        )
        .unwrap();
    assert_eq!(appended.len(), 3);
    assert_eq!(appended[0].sender, "alice@example.org");

    let out = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "INBOX", None)
        .unwrap();
    assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
    let index = out.index;
    assert_eq!(index.entries, appended);
    let again = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "INBOX", Some(index.clone()))
        .unwrap();
    assert_eq!(again.outcome, MboxIndexSyncOutcome::Reused);

    let one = disk
        .app
        .mbox_entry_get_by_id(&disk.session, "INBOX", &appended[0].id, Some(index.clone()))
        .unwrap();
    assert!(
        one.contents
            .ends_with(b"\n\nFrom the start of a body line\n")
    );
    assert!(one.parsed().unwrap().subject() == Some("one"));
    let spool = fs::read(tmp.path().join("spool")).unwrap();
    assert!(spool.windows(9).any(|w| w == b"\n>From th"));

    let flags = MboxFlags::from_iter([MboxFlag::Seen, MboxFlag::Flagged]);
    let edits = BTreeMap::from([(
        appended[1].id.clone(),
        MboxEntryUpdateEdit::Flags(flags.clone()),
    )]);
    let out = disk
        .app
        .mbox_entry_update_by_name(&disk.session, "INBOX", edits, Some(index), now())
        .unwrap();
    assert_eq!(out.updated, 1);
    let two = disk
        .app
        .mbox_entry_get_by_name(&disk.session, "INBOX", out.index.entries[1].clone())
        .unwrap();
    assert_eq!(two.entry.flags, flags);
    assert!(String::from_utf8_lossy(&two.contents).contains("Status: R\nX-Status: F\n"));

    let copied = disk
        .app
        .mbox_entry_copy_by_name(
            &disk.session,
            "INBOX",
            "archive",
            vec![out.index.entries[1].clone()],
            now(),
        )
        .unwrap();
    assert_eq!(copied[0].id, appended[1].id);
    assert_eq!(copied[0].flags, flags);

    let moved = disk
        .app
        .mbox_entry_move_by_name(
            &disk.session,
            "INBOX",
            "lists/rust",
            vec![out.index.entries[0].clone()],
            Some(out.index.clone()),
            now(),
        )
        .unwrap();
    assert_eq!(moved.entries[0].id, appended[0].id);
    assert_eq!(moved.index.entries.len(), 2);

    let mut spool = OpenOptions::new()
        .append(true)
        .open(tmp.path().join("spool"))
        .unwrap();
    spool
        .write_all(b"From mta@example.org Mon Jan  1 00:00:00 2024\nSubject: delivered\n\nhi\n\n")
        .unwrap();
    drop(spool);
    let out = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "INBOX", Some(moved.index))
        .unwrap();
    assert_eq!(out.outcome, MboxIndexSyncOutcome::Resumed);
    assert_eq!(out.index.entries.len(), 3);
    assert_eq!(
        out.index,
        disk.app
            .mbox_index_sync_by_name(&disk.session, "INBOX", None)
            .unwrap()
            .index
    );

    disk.app
        .mbox_rename_by_name(&disk.session, "lists/rust", "lists/rustlang")
        .unwrap();
    assert!(matches!(
        disk.app.mbox_rename_by_name(&disk.session, "nope", "x"),
        Err(MboxClientError::MboxRename(_))
    ));
    disk.app
        .mbox_delete_by_name(&disk.session, "archive", now())
        .unwrap();
    assert!(matches!(
        disk.app
            .mbox_delete_by_name(&disk.session, "archive", now()),
        Err(MboxClientError::MboxDelete(_))
    ));

    let names: Vec<String> = disk
        .app
        .mbox_list_readable(&disk.session)
        .unwrap()
        .into_iter()
        .map(|m| m.name.to_string())
        .collect();
    assert_eq!(names, ["INBOX", "lists/rustlang"]);

    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("io-mbox-"))
        .collect();
    assert!(leftovers.is_empty(), "temporary files left behind");
    assert!(!tmp.path().join("spool.lock").exists());
}

#[test]
fn a_move_keeps_a_message_whose_sender_no_from_line_can_carry() {
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.app
        .mbox_create_by_name(&disk.session, "target")
        .unwrap();

    let source = format!(
        "From {} Mon Jan 1 0:00 24\nSubject: long\n\nbody\n",
        "a".repeat(4070)
    );
    fs::write(tmp.path().join("mail/source"), source).unwrap();
    let index = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "source", None)
        .unwrap()
        .index;
    assert_eq!(index.entries.len(), 1);

    let entries = index.entries.clone();
    let moved = disk
        .app
        .mbox_entry_move_by_name(
            &disk.session,
            "source",
            "target",
            entries,
            Some(index),
            now(),
        )
        .unwrap();
    assert_eq!(moved.entries.len(), 1);
    assert!(moved.index.entries.is_empty());

    let target = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "target", None)
        .unwrap()
        .index;
    assert_eq!(target.entries, moved.entries);
    assert_eq!(target.entries[0].sender, "MAILER-DAEMON");
    let message = disk
        .app
        .mbox_entry_get_by_name(&disk.session, "target", target.entries[0].clone())
        .unwrap();
    assert_eq!(message.contents, b"Subject: long\n\nbody\n");
}

#[test]
fn a_name_leaving_the_root_is_refused() {
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.app
        .mbox_create_by_name(&disk.session, "inside")
        .unwrap();
    let inside = tmp.path().join("mail/inside");
    let outside = tmp.path().join("notes");
    let notes = b"From a@b Mon Jan  1 00:00:00 2024\n\nx\n";
    fs::write(&outside, notes).unwrap();

    fn refused<T>(result: Result<T, MboxClientError>) -> bool {
        matches!(result, Err(MboxClientError::InvalidName(_)))
    }

    for name in [
        "../notes",
        "inside/../../notes",
        "./inside",
        "inside/.",
        "..",
        ".",
        "",
        "in\0side",
    ] {
        assert!(
            refused(disk.app.mbox_delete_by_name(&disk.session, name, now())),
            "{name:?}"
        );
        assert!(
            refused(disk.app.mbox_rename_by_name(&disk.session, name, "renamed")),
            "{name:?}"
        );
        assert!(
            refused(disk.app.mbox_rename_by_name(&disk.session, "inside", name)),
            "{name:?}"
        );
        assert!(
            refused(disk.app.mbox_create_by_name(&disk.session, name)),
            "{name:?}"
        );
        assert!(
            refused(disk.app.mbox_entry_append_by_name(
                &disk.session,
                name,
                vec![item("x")],
                now()
            )),
            "{name:?}"
        );
        assert!(
            refused(disk.app.mbox_entry_update_by_name(
                &disk.session,
                name,
                BTreeMap::new(),
                None,
                now()
            )),
            "{name:?}"
        );
        assert!(
            refused(disk.app.mbox_entry_copy_by_name(
                &disk.session,
                "inside",
                name,
                Vec::new(),
                now()
            )),
            "{name:?}"
        );
        assert!(
            refused(disk.app.mbox_index_sync_by_name(&disk.session, name, None)),
            "{name:?}"
        );
    }

    assert!(inside.exists());
    assert_eq!(fs::read(&outside).unwrap(), notes);
    let left: Vec<_> = fs::read_dir(tmp.path()).unwrap().collect();
    assert_eq!(left.len(), 2, "nothing created beside the root");
}

#[cfg(unix)]
#[test]
fn a_listing_walks_each_directory_once() {
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    let root = tmp.path().join("mail");
    disk.app.mbox_create_by_name(&disk.session, "a").unwrap();
    disk.app
        .mbox_create_by_name(&disk.session, "sub/b")
        .unwrap();
    fs::create_dir(tmp.path().join("far")).unwrap();
    fs::write(tmp.path().join("far/c"), b"").unwrap();

    std::os::unix::fs::symlink(&root, root.join("sub/up")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("again")).unwrap();
    std::os::unix::fs::symlink(root.join("sub"), root.join("twin")).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("far"), root.join("far")).unwrap();
    std::os::unix::fs::symlink(root.join("a"), root.join("alias")).unwrap();

    let names: Vec<String> = disk
        .app
        .mbox_list_readable(&disk.session)
        .unwrap()
        .into_iter()
        .map(|m| m.name.to_string())
        .collect();
    assert_eq!(names, ["a", "alias", "far/c", "sub/b"]);
}

#[test]
fn a_mailbox_cannot_be_named_after_a_side_file() {
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.app.mbox_create_by_name(&disk.session, "x").unwrap();

    for name in ["x.lock", "x.msf", "x.lock/y", "y/x.msf"] {
        let created = disk.app.mbox_create_by_name(&disk.session, name);
        assert!(
            matches!(created, Err(MboxClientError::InvalidName(_))),
            "{name}"
        );
        let appended =
            disk.app
                .mbox_entry_append_by_name(&disk.session, name, vec![item("x")], now());
        assert!(
            matches!(appended, Err(MboxClientError::InvalidName(_))),
            "{name}"
        );
    }

    fs::create_dir(tmp.path().join("mail/dir.lock")).unwrap();
    fs::write(tmp.path().join("mail/dir.lock/hidden"), b"").unwrap();
    let names: Vec<String> = disk
        .app
        .mbox_list_readable(&disk.session)
        .unwrap()
        .into_iter()
        .map(|m| m.name.to_string())
        .collect();
    assert_eq!(names, ["x"]);
}

#[test]
fn a_rewrite_leaves_no_temp_file_beside_the_mbox() {
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.session.temp_dir = None;
    disk.app.mbox_create_by_name(&disk.session, "box").unwrap();
    let appended = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "box", vec![item("one"), item("two")], now())
        .unwrap();

    let edits = BTreeMap::from([(appended[0].id.clone(), MboxEntryUpdateEdit::Remove)]);
    let out = disk
        .app
        .mbox_entry_update_by_name(&disk.session, "box", edits, None, now())
        .unwrap();
    assert_eq!(out.removed, 1);

    let left: Vec<String> = fs::read_dir(tmp.path().join("mail"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["box"]);
}

#[test]
fn busy_dotlock_blocks_writers() {
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.session.lock.timeout_secs = Some(0);
    fs::write(tmp.path().join("spool"), b"").unwrap();
    fs::write(tmp.path().join("spool.lock"), b"").unwrap();

    let err = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")], now())
        .unwrap_err();
    assert!(matches!(
        err,
        MboxClientError::EntryAppend(MboxEntryAppendError::Lock(
            MboxLockAcquireError::DotlockBusy(_)
        ))
    ));
    assert!(
        tmp.path().join("spool.lock").exists(),
        "another process's dotlock is left alone"
    );
    assert_eq!(fs::read(tmp.path().join("spool")).unwrap(), b"");

    let old = SystemTime::now() - Duration::from_secs(3600);
    let lock = OpenOptions::new()
        .write(true)
        .open(tmp.path().join("spool.lock"))
        .unwrap();
    lock.set_modified(old).unwrap();
    drop(lock);
    disk.app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")], now())
        .unwrap();
    assert!(!tmp.path().join("spool.lock").exists());
}

/// A dotlock that is a symbolic link to nothing is never created nor
/// found: it counts as busy, and the timeout ends the wait.
#[cfg(unix)]
#[test]
fn a_dangling_dotlock_link_ends_at_the_timeout() {
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.session.lock.timeout_secs = Some(0);
    fs::write(tmp.path().join("spool"), b"").unwrap();
    let nowhere = tmp.path().join("nowhere");
    std::os::unix::fs::symlink(&nowhere, tmp.path().join("spool.lock")).unwrap();

    let (done, wait) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let appended =
            disk.app
                .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")], now());
        let _ = done.send(appended);
    });

    let appended = wait.recv_timeout(Duration::from_secs(5));
    let err = appended.expect("the lock still spins").unwrap_err();
    assert!(matches!(
        err,
        MboxClientError::EntryAppend(MboxEntryAppendError::Lock(
            MboxLockAcquireError::DotlockBusy(_)
        ))
    ));
    assert_eq!(fs::read(tmp.path().join("spool")).unwrap(), b"");
    drop(tmp);
}

#[cfg(unix)]
#[test]
fn busy_fcntl_lock_blocks_writers() {
    use std::os::fd::AsRawFd;

    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.session.lock = MboxLockOptions {
        skip_dotlock: true,
        timeout_secs: Some(0),
        ..Default::default()
    };
    fs::write(tmp.path().join("spool"), b"").unwrap();

    // NOTE: a classic POSIX lock, as an MTA takes it. Linux makes it
    // conflict with the client's OFD lock.
    let holder = OpenOptions::new()
        .read(true)
        .write(true)
        .open(tmp.path().join("spool"))
        .unwrap();
    let mut flock: libc::flock = unsafe { std::mem::zeroed() };
    flock.l_type = libc::F_WRLCK as _;
    flock.l_whence = libc::SEEK_SET as _;
    let ret = unsafe { libc::fcntl(holder.as_raw_fd(), libc::F_SETLK, &mut flock) };
    assert_eq!(ret, 0);

    let err = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")], now())
        .unwrap_err();
    assert!(matches!(
        err,
        MboxClientError::EntryAppend(MboxEntryAppendError::Lock(MboxLockAcquireError::FcntlBusy(
            _
        )))
    ));

    drop(holder);
    disk.app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")], now())
        .unwrap();
}

#[cfg(unix)]
#[test]
fn unwritable_spool_directory_names_the_option() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let disk = disk(&tmp);
    let spool_dir = tmp.path().join("var-mail");
    fs::create_dir(&spool_dir).unwrap();
    fs::write(spool_dir.join("me"), b"").unwrap();
    fs::set_permissions(&spool_dir, fs::Permissions::from_mode(0o555)).unwrap();

    let mut disk = disk;
    disk.session.store.inbox = Some(spool_dir.join("me").into());

    let result = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")], now());
    fs::set_permissions(&spool_dir, fs::Permissions::from_mode(0o755)).unwrap();

    // NOTE: root ignores directory permissions.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let err = result.unwrap_err();
    assert!(err.dotlock_denied().is_some());
    assert!(err.to_string().contains("skip dotlocking"));

    disk.session.lock.skip_dotlock = true;
    disk.app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")], now())
        .unwrap();
}

/// A foreign MTA delivers while the client rewrites and removes: no
/// delivery is lost, no removed message comes back.
#[cfg(unix)]
#[test]
fn concurrent_delivery_is_never_lost() {
    use std::{os::fd::AsRawFd, thread};

    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.session.lock.timeout_secs = Some(30);
    let spool = tmp.path().join("spool");
    fs::write(&spool, b"").unwrap();
    disk.app
        .mbox_entry_append_by_name(
            &disk.session,
            "INBOX",
            (0..20).map(|i| item(&format!("seed{i}"))).collect(),
            now(),
        )
        .unwrap();

    let deliveries = 200;
    let mta = {
        let spool = spool.clone();
        thread::spawn(move || {
            let dotlock = spool.with_extension("lock");
            for i in 0..deliveries {
                // NOTE: procmail-style delivery: dotlock, then a classic
                // POSIX lock, then a plain append.
                while OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dotlock)
                    .is_err()
                {
                    thread::sleep(Duration::from_millis(1));
                }
                let mut file = OpenOptions::new().append(true).open(&spool).unwrap();
                let mut flock: libc::flock = unsafe { std::mem::zeroed() };
                flock.l_type = libc::F_WRLCK as _;
                flock.l_whence = libc::SEEK_SET as _;
                assert_eq!(
                    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLKW, &mut flock) },
                    0
                );
                let message = format!(
                    "From mta@example.org Mon Jan  1 00:00:00 2024\nMessage-ID: <mta{i}@example.org>\nSubject: delivery {i}\n\nbody {i}\n\n"
                );
                file.write_all(message.as_bytes()).unwrap();
                file.sync_all().unwrap();
                drop(file);
                fs::remove_file(&dotlock).unwrap();
                thread::sleep(Duration::from_millis(1));
            }
        })
    };

    let mut removed = 0;
    let mut index = None;
    let mut racing = 0;
    let mut round = 0;
    while round < 10 || !mta.is_finished() {
        round += 1;
        if !mta.is_finished() {
            racing += 1;
        }
        let current = disk
            .app
            .mbox_index_sync_by_name(&disk.session, "INBOX", index.take())
            .unwrap()
            .index;
        let mut edits = BTreeMap::new();
        for (i, entry) in current.entries.iter().enumerate() {
            if entry.sender == "alice@example.org" && i % 7 == round % 7 && removed < 10 {
                edits.insert(entry.id.clone(), MboxEntryUpdateEdit::Remove);
                removed += 1;
            } else if i % 3 == round % 3 {
                let mut flags = entry.flags.clone();
                let keyword = MboxKeyword::new(format!("r{round}")).unwrap();
                flags.insert(MboxFlag::Keyword(keyword));
                edits.insert(entry.id.clone(), MboxEntryUpdateEdit::Flags(flags));
            }
        }
        index = Some(
            disk.app
                .mbox_entry_update_by_name(&disk.session, "INBOX", edits, Some(current), now())
                .unwrap()
                .index,
        );
    }
    mta.join().unwrap();
    assert!(racing >= 3, "the rewrites did not race the deliveries");

    let index = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "INBOX", index)
        .unwrap()
        .index;
    assert_eq!(
        index,
        disk.app
            .mbox_index_sync_by_name(&disk.session, "INBOX", None)
            .unwrap()
            .index
    );
    assert_eq!(index.entries.len(), 20 - removed + deliveries);

    let bytes = fs::read(&spool).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    for i in 0..deliveries {
        assert_eq!(
            text.matches(&format!("<mta{i}@example.org>")).count(),
            1,
            "delivery {i}"
        );
    }
}
