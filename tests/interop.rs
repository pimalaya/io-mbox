//! # Interop
//!
//! Interop with the MUAs sharing mbox files: a file io-mbox appended to,
//! flagged and pruned must read the same in formail (procmail) and in
//! GNU mailutils (`mail` and `messages`), and what they write must read
//! back in io-mbox; a dotlock procmail takes must hold io-mbox off.
//! Ignored by default, procmail and GNU mailutils must be on the PATH:
//!
//! ```sh
//! nix shell nixpkgs#procmail nixpkgs#mailutils -c cargo test --test interop -- --ignored
//! ```

mod on_disk;

use std::{collections::BTreeMap, fs, process::Command};

use io_mbox::{
    client::MboxRun,
    entry::{append::MboxEntryAppendItem, update::MboxEntryUpdateEdit},
    flag::{MboxFlag, MboxFlags},
    path::MboxFsPath,
};
use tempfile::tempdir;

use crate::on_disk::{OnDisk, now};

#[test]
#[ignore = "needs formail and GNU mail on the PATH"]
fn formail_and_mail_read_what_io_mbox_writes() {
    let tmp = tempdir().unwrap();
    let mut disk = OnDisk::new(tmp.path());
    disk.session.temp_dir = Some(MboxFsPath::from(tmp.path().to_path_buf()));
    fs::write(tmp.path().join("box"), b"").unwrap();

    // NOTE: message 4 comes with CRLF line endings, which the append must
    // turn into LF for GNU mail to see its `From_` line.
    let items = (1..=4)
        .map(|i| {
            let contents = format!("From: Alice <alice@example.org>\nTo: bob@example.org\nSubject: message {i}\nMessage-ID: <{i}@example.org>\n\nFrom the start of line {i}\n>From quoted\n");
            let contents = match i {
                4 => contents.replace('\n', "\r\n"),
                _ => contents,
            };
            MboxEntryAppendItem {
                contents: contents.into_bytes(),
                ..Default::default()
            }
        })
        .collect();
    let entries = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "box", items, now())
        .unwrap();

    let edits = BTreeMap::from([
        (entries[0].id.clone(), MboxEntryUpdateEdit::Remove),
        (
            entries[1].id.clone(),
            MboxEntryUpdateEdit::Flags(MboxFlags::from_iter([
                MboxFlag::Seen,
                MboxFlag::Old,
                MboxFlag::Flagged,
            ])),
        ),
        (
            entries[2].id.clone(),
            MboxEntryUpdateEdit::Flags(MboxFlags::from_iter([MboxFlag::Old])),
        ),
    ]);
    disk.app
        .mbox_entry_update_by_name(&disk.session, "box", edits, None, now())
        .unwrap();
    let path = tmp.path().join("box");

    let out = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "formail -s sh -c 'cat >/dev/null; echo' < {}",
            path.display()
        ))
        .output()
        .expect("formail");
    let count = String::from_utf8_lossy(&out.stdout).lines().count();
    assert_eq!(count, 3, "formail message count");

    let out = Command::new("messages")
        .arg(&path)
        .output()
        .expect("messages");
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .trim_end()
            .ends_with(": 3"),
        "messages count"
    );

    let out = Command::new("mail")
        .args(["-N", "-H", "-f"])
        .arg(&path)
        .output()
        .expect("mail");
    let summary = String::from_utf8_lossy(&out.stdout);
    println!("{summary}");
    let lines: Vec<&str> = summary.lines().collect();
    assert_eq!(lines.len(), 3, "mail message count");
    let status = |line: &str| line.chars().nth(1).unwrap_or(' ');
    assert!(
        lines[0].ends_with("message 2") && status(lines[0]) == ' ',
        "message 2 is read: {}",
        lines[0]
    );
    assert!(
        lines[1].ends_with("message 3") && status(lines[1]) == 'U',
        "message 3 is old unread: {}",
        lines[1]
    );
    assert!(
        lines[2].ends_with("message 4") && status(lines[2]) == 'N',
        "message 4 is new: {}",
        lines[2]
    );

    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("echo 'print 1' | mail -N -f {}", path.display()))
        .output()
        .expect("mail print");
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(
        printed.contains("From the start of line 2"),
        "unquoted body: {printed}"
    );
    assert!(printed.contains("\n>From quoted"), "quoted body: {printed}");
}

/// procmail's `lockfile` takes the dotlock of a spool as a delivery agent
/// does: an io-mbox write finds it busy and writes nothing, then writes
/// once the agent dropped it.
#[test]
#[ignore = "needs procmail's lockfile on the PATH"]
fn a_dotlock_taken_by_procmail_blocks_a_write() {
    let tmp = tempdir().unwrap();
    let mut disk = OnDisk::new(tmp.path());
    disk.session.lock.timeout_secs = Some(0);
    let path = tmp.path().join("box");
    fs::write(&path, b"").unwrap();
    let dotlock = tmp.path().join("box.lock");

    let status = Command::new("lockfile")
        .arg("-r0")
        .arg(&dotlock)
        .status()
        .expect("lockfile");
    assert!(status.success(), "lockfile took the dotlock");

    let item = || MboxEntryAppendItem {
        contents: b"Subject: one\n\nbody one\n".to_vec(),
        ..Default::default()
    };
    let err = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "box", vec![item()], now())
        .unwrap_err();
    assert!(err.lock_busy().is_some(), "{err:?}");
    assert_eq!(fs::read(&path).unwrap(), b"");
    assert!(dotlock.exists(), "the agent's dotlock is left alone");

    fs::remove_file(&dotlock).unwrap();
    let entries = disk
        .app
        .mbox_entry_append_by_name(&disk.session, "box", vec![item()], now())
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert!(!dotlock.exists());
}

/// GNU mail rewriting an mbox io-mbox wrote (a message deleted, its
/// `X-IMAPbase`, `X-UID` and `Status` fields added): io-mbox reads the
/// file it left, then flags its message keeping those fields.
#[test]
#[ignore = "needs GNU mail on the PATH"]
fn io_mbox_reads_what_mail_rewrites() {
    let tmp = tempdir().unwrap();
    let mut disk = OnDisk::new(tmp.path());
    disk.session.temp_dir = Some(MboxFsPath::from(tmp.path().to_path_buf()));
    let path = tmp.path().join("box");
    fs::write(&path, b"").unwrap();

    let items = (1..=2)
        .map(|i| MboxEntryAppendItem {
            contents: format!("From: alice@example.org\nSubject: message {i}\n\nbody {i}\n")
                .into_bytes(),
            ..Default::default()
        })
        .collect();
    disk.app
        .mbox_entry_append_by_name(&disk.session, "box", items, now())
        .unwrap();

    let status = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "printf 'delete 1\\nquit\\n' | mail -N -f {}",
            path.display()
        ))
        .status()
        .expect("mail");
    assert!(status.success());
    let rewritten = fs::read_to_string(&path).unwrap();
    assert!(rewritten.contains("X-UID: "), "{rewritten}");

    let index = disk
        .app
        .mbox_index_sync_by_name(&disk.session, "box", None)
        .unwrap()
        .index;
    let ids: Vec<String> = index.messages().map(|entry| entry.id.clone()).collect();
    assert_eq!(ids.len(), 1);
    let message = disk
        .app
        .mbox_entry_get_by_id(&disk.session, "box", &ids[0], Some(index))
        .unwrap();
    let contents = String::from_utf8_lossy(&message.contents);
    assert!(contents.contains("Subject: message 2"), "{contents}");
    assert!(contents.contains("body 2"), "{contents}");

    let edits = BTreeMap::from([(
        ids[0].clone(),
        MboxEntryUpdateEdit::Flags(MboxFlags::from_iter([MboxFlag::Seen, MboxFlag::Old])),
    )]);
    disk.app
        .mbox_entry_update_by_name(&disk.session, "box", edits, None, now())
        .unwrap();
    let flagged = fs::read_to_string(&path).unwrap();
    assert!(flagged.contains("X-UID: 2\n"), "{flagged}");
    assert!(flagged.contains("X-IMAPbase: "), "{flagged}");
    assert!(flagged.contains("Status: RO\n"), "{flagged}");
    assert!(!flagged.contains("message 1"), "{flagged}");
}
