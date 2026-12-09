//! # On-disk catalogue
//!
//! [`OnDisk`]: a catalogue over io-mbox's lock host and io-free-hosts'
//! std time module, and the session of a store rooted in a temporary
//! directory.

#![allow(dead_code)]

use std::{
    env,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use io_mbox::{client::MboxSession, path::MboxFsPath};

io_free::app! {
    fs: io_mbox::lock::host;
    time: io_free_hosts::time::std;
}

/// The catalogue the commands run on, and the session they are lent.
pub struct OnDisk {
    /// The catalogue.
    pub app: App<'static>,
    /// The session of the store.
    pub session: MboxSession,
}

impl OnDisk {
    /// Builds the catalogue, and the session of the store rooted at
    /// `root`, the system's temporary directory as the fallback of
    /// rewrites.
    pub fn new(root: impl Into<MboxFsPath>) -> Self {
        let mut session = MboxSession::new(root);
        session.temp_fallback_dir = Some(MboxFsPath::from(env::temp_dir()));

        Self {
            app: App::new(&()),
            session,
        }
    }
}

/// The wall clock, the time since the Unix epoch.
pub fn now() -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default()
}
