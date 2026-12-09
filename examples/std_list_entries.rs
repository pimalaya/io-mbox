//! # List entries
//!
//! Lists the messages of an mbox file, blocking, on a catalogue over
//! io-mbox's lock host and io-free-hosts' std time module.
//!
//! ```sh
//! cargo run --example std_list_entries -- /var/mail/$USER
//! ```

use std::{env, path::Path};

use io_mbox::client::{MboxRun, MboxSession};

io_free::app! {
    fs: io_mbox::lock::host;
    time: io_free_hosts::time::std;
}

fn main() {
    let _ = env_logger::try_init();

    let path = env::args().nth(1).expect("usage: std_list_entries <mbox>");
    let path = Path::new(&path);
    let root = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().expect("mbox file name").to_string_lossy();

    let mut app = App::new(&());
    let session = MboxSession::new(root);
    let index = app
        .mbox_index_sync_by_name(&session, name.as_ref(), None)
        .unwrap()
        .index;

    for entry in index.messages() {
        let message = app
            .mbox_entry_get_by_name(&session, name.as_ref(), entry.clone())
            .unwrap();
        let subject = message
            .parsed()
            .and_then(|m| m.subject().map(String::from))
            .unwrap_or_default();
        let flags: Vec<String> = entry.flags.iter().map(|f| f.to_string()).collect();
        println!("{} [{}] {subject}", entry.id, flags.join(","));
    }
}
