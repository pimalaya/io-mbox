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
use mail_parser::MessageParser;
use tempfile::{TempDir, tempdir};

use crate::on_disk::OnDisk;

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
    let parsed = MessageParser::new().parse(&one.contents);
    assert!(parsed.unwrap().subject() == Some("one"));
    let spool = fs::read(tmp.path().join("spool")).unwrap();
    assert!(spool.windows(9).any(|w| w == b"\n>From th"));

    let flags = MboxFlags::from_iter([MboxFlag::Seen, MboxFlag::Flagged]);
    let edits = BTreeMap::from([(
        appended[1].id.clone(),
        MboxEntryUpdateEdit::Flags(flags.clone()),
    )]);
    let out = disk
        .app
        .mbox_entry_update_by_name(&disk.session, "INBOX", edits, Some(index))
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
        .mbox_delete_by_name(&disk.session, "archive")
        .unwrap();
    assert!(matches!(
        disk.app.mbox_delete_by_name(&disk.session, "archive"),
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
        .mbox_entry_move_by_name(&disk.session, "source", "target", entries, Some(index))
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

#[cfg(unix)]
#[test]
fn a_listing_walks_each_directory_once() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    let root = tmp.path().join("mail");
    disk.app.mbox_create_by_name(&disk.session, "a").unwrap();
    disk.app
        .mbox_create_by_name(&disk.session, "sub/b")
        .unwrap();
    fs::create_dir(tmp.path().join("far")).unwrap();
    fs::write(tmp.path().join("far/c"), b"").unwrap();

    symlink(&root, root.join("sub/up")).unwrap();
    symlink(&root, root.join("again")).unwrap();
    symlink(root.join("sub"), root.join("twin")).unwrap();
    symlink(tmp.path().join("far"), root.join("far")).unwrap();
    symlink(root.join("a"), root.join("alias")).unwrap();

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
fn busy_dotlock_blocks_writers() {
    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.session.lock.timeout_secs = Some(0);
    fs::write(tmp.path().join("spool"), b"").unwrap();
    fs::write(tmp.path().join("spool.lock"), b"").unwrap();

    let err = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")])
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
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")])
        .unwrap();
    assert!(!tmp.path().join("spool.lock").exists());
}

/// A dotlock that is a symbolic link to nothing is never created nor
/// found: it counts as busy, and the timeout ends the wait.
#[cfg(unix)]
#[test]
fn a_dangling_dotlock_link_ends_at_the_timeout() {
    use std::{os::unix::fs::symlink, sync::mpsc, thread};

    let tmp = tempdir().unwrap();
    let mut disk = disk(&tmp);
    disk.session.lock.timeout_secs = Some(0);
    fs::write(tmp.path().join("spool"), b"").unwrap();
    let nowhere = tmp.path().join("nowhere");
    symlink(&nowhere, tmp.path().join("spool.lock")).unwrap();

    let (done, wait) = mpsc::channel();

    thread::spawn(move || {
        let appended = disk
            .app
            .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")]);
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
    use std::{mem, os::fd::AsRawFd};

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
    let mut flock: libc::flock = unsafe { mem::zeroed() };
    flock.l_type = libc::F_WRLCK as _;
    flock.l_whence = libc::SEEK_SET as _;
    let ret = unsafe { libc::fcntl(holder.as_raw_fd(), libc::F_SETLK, &mut flock) };
    assert_eq!(ret, 0);

    let err = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")])
        .unwrap_err();
    assert!(matches!(
        err,
        MboxClientError::EntryAppend(MboxEntryAppendError::Lock(MboxLockAcquireError::FcntlBusy(
            _
        )))
    ));

    drop(holder);
    disk.app
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")])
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
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")]);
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
        .mbox_entry_append_by_name(&disk.session, "INBOX", vec![item("x")])
        .unwrap();
}

/// A foreign MTA delivers while the client rewrites and removes: no
/// delivery is lost, no removed message comes back.
///
/// The MTA goes on until three whole rewrites raced it: each lock it holds
/// when the client asks costs that one 100 ms, against 1 ms a rewrite.
#[cfg(unix)]
#[test]
fn concurrent_delivery_is_never_lost() {
    use std::{
        mem,
        os::fd::AsRawFd,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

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
        )
        .unwrap();

    let rounds = Arc::new(AtomicUsize::new(0));
    let mta = {
        let spool = spool.clone();
        let rounds = rounds.clone();
        thread::spawn(move || {
            let dotlock = spool.with_extension("lock");
            let mut i = 0;
            while i < 200 || rounds.load(Ordering::Relaxed) <= 3 {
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
                let mut flock: libc::flock = unsafe { mem::zeroed() };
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
                i += 1;
            }
            i
        })
    };

    let mut removed = 0;
    let mut index = None;
    let mut round = 0;
    while round < 10 || !mta.is_finished() {
        round += 1;
        rounds.store(round, Ordering::Relaxed);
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
                .mbox_entry_update_by_name(&disk.session, "INBOX", edits, Some(current))
                .unwrap()
                .index,
        );
    }
    let deliveries = mta.join().unwrap();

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
