//! # PIM
//!
//! The io-pim binding, its capabilities driven by hand over files held in
//! memory.

#![cfg(feature = "pim")]

extern crate alloc;

mod scripted;

use alloc::{string::String, vec::Vec};

use io_mbox::{client::MboxSession, pim::MboxPimConfig};
use io_pim::{
    error::PimError,
    mail::{
        envelope::{PimEnvelopeList, PimEnvelopeListParams},
        flag::{PimFlag, PimFlagOp, PimFlagWrite, PimFlagWriteParams},
        mailbox::{PimMailboxCreate, PimMailboxCreateParams},
        message::{PimMessageCopyParams, PimMessageGet, PimMessageGetParams, PimMessageMove},
    },
};

use crate::scripted::{Ask, IO, MemFs, host};

/// An mbox of a seen message holding the keyword `Work` and of a new one.
const BOX: &[u8] = b"From a@x Tue Nov 24 10:00:00 2026\n\
    Subject: one\n\
    Date: Tue, 24 Nov 2026 10:00:00 +0000\n\
    Status: RO\n\
    X-Keywords: Work\n\
    \n\
    hi\n\
    \n\
    From b@x Mon Nov 23 10:00:00 2026\n\
    Subject: two\n\
    Date: Mon, 23 Nov 2026 10:00:00 +0000\n\
    \n\
    hey\n";

fn backend() -> MboxPimConfig {
    MboxPimConfig {
        session: MboxSession::new("root"),
        absolute: false,
    }
}

fn store() -> MemFs {
    let mut fs = MemFs::default();
    fs.files.insert("root/Box".into(), BOX.to_vec());
    fs.files.insert(
        "root/Text".into(),
        b"Subject: no From_ line\n\nhi\n".to_vec(),
    );
    fs
}

/// Runs `coroutine` over `fs`, telling every request.
fn run<F: Future>(fs: &mut MemFs, coroutine: F) -> (F::Output, Vec<Ask>) {
    let mut asks = Vec::new();
    let output = host(coroutine, |ask| {
        asks.push(ask.clone());
        fs.answer(ask)
    });
    (output, asks)
}

fn refused<T>(result: Result<T, PimError>) -> (&'static str, String) {
    match result {
        Ok(_) => panic!("expected a refusal"),
        Err(err) => (err.code.name(), err.text),
    }
}

/// The ids of the messages of `Box`, the most recent first.
fn ids(fs: &mut MemFs) -> Vec<String> {
    let backend = backend();
    let params = PimEnvelopeListParams {
        mailbox: "Box",
        page: 1,
        size: None,
        attachment: false,
    };
    let (listed, _) = run(fs, backend.envelope_list(IO, &mut (), &params));
    let Ok(listed) = listed else {
        panic!("the envelopes were not listed");
    };
    Vec::from_iter(listed.envelopes.into_iter().map(|envelope| envelope.id))
}

fn wrote(asks: &[Ask]) -> bool {
    asks.iter().any(|ask| {
        matches!(
            ask,
            Ask::FileWrite { .. }
                | Ask::WriteRange { .. }
                | Ask::Truncate { .. }
                | Ask::Rename { .. }
        )
    })
}

/// The reading of the message `id` of `mailbox`, left unseen.
fn get<'a>(mailbox: &'a str, id: &'a str) -> PimMessageGetParams<'a> {
    PimMessageGetParams {
        mailbox,
        id,
        seen: false,
    }
}

#[test]
fn a_mailbox_missing_a_path_or_no_mbox_is_refused() {
    let backend = backend();
    let mut fs = store();
    let (got, _) = run(&mut fs, backend.message_get(IO, &mut (), &get("Nope", "1")));
    let text = String::from("Mbox mailbox `Nope` not found");
    assert_eq!(("mailbox-not-found", text), refused(got));

    let (got, _) = run(
        &mut fs,
        backend.message_get(IO, &mut (), &get("/root/Box", "1")),
    );
    let text = "Invalid mailbox `/root/Box`: a tool takes a mailbox of `mbox.root` by name, \
        not a path";
    assert_eq!(("backend", String::from(text)), refused(got));

    let (got, _) = run(&mut fs, backend.message_get(IO, &mut (), &get("Text", "1")));
    let text = "Cannot open `Text`: root/Text is not an mbox, it does not open on a From_ line";
    assert_eq!(("backend", String::from(text)), refused(got));

    let (got, _) = run(
        &mut fs,
        backend.message_get(IO, &mut (), &get("inbox", "1")),
    );
    let text = "No `mbox.inbox` spool is set, so there is no `inbox`: pass another mailbox, or \
        set `mbox.inbox`";
    assert_eq!(("mailbox-not-found", String::from(text)), refused(got));
}

/// The store fields are left out and `O` gives no flag.
#[test]
fn a_message_reads_without_its_store_fields_its_flags_from_them() {
    let mut fs = store();
    let ids = ids(&mut fs);
    let backend = backend();
    let (got, asks) = run(
        &mut fs,
        backend.message_get(IO, &mut (), &get("Box", &ids[0])),
    );
    let Ok(got) = got else {
        panic!("the message was not read");
    };
    let raw = b"Subject: one\nDate: Tue, 24 Nov 2026 10:00:00 +0000\n\nhi\n";
    assert_eq!(
        String::from_utf8_lossy(raw),
        String::from_utf8_lossy(&got.raw)
    );
    let flags = Vec::from_iter(got.flags.iter().map(|flag| flag.raw.as_str()));
    assert_eq!(vec!["\\Seen", "Work"], flags);
    assert!(!wrote(&asks));
}

/// v3 bug kept: the path is left unquoted.
#[test]
fn a_message_the_mbox_does_not_hold_is_not_found_in_its_path() {
    let backend = backend();
    let (got, _) = run(
        &mut store(),
        backend.message_get(IO, &mut (), &get("Box", "nope")),
    );
    let text = String::from("Message `nope` not found in mbox root/Box");
    assert_eq!(("message-not-found", text), refused(got));
}

#[test]
fn a_flag_write_rewrites_the_messages_held_and_misses_the_others() {
    let mut fs = store();
    let ids = ids(&mut fs);
    let backend = backend();
    let targets = [ids[1].as_str(), "nope", ids[1].as_str()];
    let flags = [PimFlag::from_raw("\\Seen"), PimFlag::from_raw("$Junk")];
    let mut session = ();
    let params = PimFlagWriteParams {
        mailbox: "Box",
        ids: &targets,
        flags: &flags,
        op: PimFlagOp::Add,
    };
    let run_ = backend.flag_write(IO, &mut session, &params);
    let (written, _) = run(&mut fs, run_);
    let Ok(written) = written else {
        panic!("the flags were not written");
    };
    assert_eq!(1, written.count);
    let errors = Vec::from_iter(
        written
            .errors
            .iter()
            .map(|(id, err)| (id.clone().unwrap_or_default(), err.code.name())),
    );
    assert_eq!(vec![(String::from("nope"), "message-not-found")], errors);

    let file = String::from_utf8_lossy(&fs.files["root/Box"]).into_owned();
    let two = file.split("From b@x").nth(1).unwrap();
    assert!(two.contains("Status: RO\n"), "{file}");
    assert!(two.contains("X-Keywords: $Junk\n"), "{file}");
}

#[test]
fn a_keyword_the_file_would_not_give_back_is_refused_before_any_write() {
    let mut fs = store();
    let backend = backend();
    let flags = [PimFlag::from_raw("a,b")];
    let params = PimFlagWriteParams {
        mailbox: "Box",
        ids: &["1"],
        flags: &flags,
        op: PimFlagOp::Add,
    };
    let (written, asks) = run(&mut fs, backend.flag_write(IO, &mut (), &params));
    assert_eq!("backend", refused(written).0);
    assert!(!wrote(&asks));
}

#[test]
fn a_move_within_one_mbox_writes_nothing() {
    let mut fs = store();
    let ids = ids(&mut fs);
    let backend = backend();
    let params = PimMessageCopyParams {
        from: "Box",
        to: "Box",
        ids: &[&ids[0], "x"],
    };
    let (moved, asks) = run(&mut fs, backend.message_move(IO, &mut (), &params));
    let Ok(moved) = moved else {
        panic!("the move failed");
    };
    assert_eq!((1, 1), (moved.count, moved.errors.len()));
    assert!(!wrote(&asks));
}

#[test]
fn a_creation_onto_an_mbox_is_a_duplicate() {
    let backend = backend();
    let params = PimMailboxCreateParams {
        name: "Box",
        parent: None,
    };
    let (created, _) = run(&mut store(), backend.mailbox_create(IO, &mut (), &params));
    assert_eq!("mailbox-duplicate", refused(created).0);
}

/// v3 bug kept: a missing parent is created with its child, where
/// Maildir refuses it.
#[test]
fn a_creation_under_a_missing_parent_creates_both() {
    let mut fs = store();
    let backend = backend();
    let params = PimMailboxCreateParams {
        name: "Sub",
        parent: Some("Nope"),
    };
    let (created, asks) = run(&mut fs, backend.mailbox_create(IO, &mut (), &params));
    let Ok(created) = created else {
        panic!("the mailbox was not created");
    };
    let name = String::from("Nope/Sub");
    assert_eq!((Some(name.clone()), name), (created.id, created.name));
    assert!(
        asks.contains(&Ask::DirCreate(String::from("root/Nope"))),
        "{asks:?}"
    );
    assert!(fs.files.contains_key("root/Nope/Sub"));
}
