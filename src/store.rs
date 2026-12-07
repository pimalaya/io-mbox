//! # Store
//!
//! Layout-aware view of a tree of mbox files. Wraps the filesystem root,
//! the optional spool standing for `INBOX`, and the layout convention
//! mapping a logical [`MboxPath`] to its on-disk [`MboxFsPath`].
//! [`crate::mbox::list`] walks the same layout the other way round.

use alloc::string::String;

use crate::path::{MboxFsPath, MboxPath};

/// Logical name of the spool mailbox, when [`MboxStore::inbox`] is set.
pub const INBOX: &str = "INBOX";

/// Suffix of the directory holding the children of a Thunderbird mbox.
pub const SBD: &str = ".sbd";

/// Suffix of the summary Thunderbird keeps beside an mbox, which it
/// rebuilds when missing.
pub const MSF: &str = ".msf";

/// Suffix of the dotlock of an mbox.
pub const LOCK: &str = ".lock";

/// Directory holding mbox files, plus the spool and the layout used to
/// translate logical mailbox names to on-disk paths.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MboxStore {
    /// Directory holding the mbox files, walked recursively.
    pub root: MboxFsPath,
    /// Spool file surfaced as [`INBOX`] (typically `$MAIL`, for example
    /// /var/mail/user), wherever it lives.
    pub inbox: Option<MboxFsPath>,
    /// Thunderbird layout: the children of mailbox `a` live in the
    /// directory `a.sbd`. Default off: children live in the plain
    /// directory `a`, as mutt and most MUAs lay them out.
    pub thunderbird: bool,
}

impl MboxStore {
    /// Resolves a logical mailbox name to its on-disk path, `None` for a
    /// name [`MboxPath::names_mbox`] rejects, which would leave the root.
    ///
    /// `INBOX` (any case) resolves to [`Self::inbox`] when set. Otherwise
    /// `a/b` resolves to `<root>/a/b`, or `<root>/a.sbd/b` in the
    /// Thunderbird layout. A segment ending in `.lock` or `.msf` does not
    /// resolve either: it is the dotlock or the summary of the mbox
    /// beside it, which a write to that mbox removes.
    pub fn resolve(&self, name: &MboxPath) -> Option<MboxFsPath> {
        if let Some(inbox) = &self.inbox
            && name.as_str().eq_ignore_ascii_case(INBOX)
        {
            return Some(inbox.clone());
        }

        let side = |c: &str| c.ends_with(LOCK) || c.ends_with(MSF);
        if !name.names_mbox() || name.components().any(side) {
            return None;
        }

        let mut rel = String::new();
        let mut components = name.components().peekable();
        while let Some(component) = components.next() {
            if !rel.is_empty() {
                rel.push('/');
            }
            rel.push_str(component);
            if self.thunderbird && components.peek().is_some() {
                rel.push_str(SBD);
            }
        }

        Some(self.root.join(&rel))
    }

    /// Reverse of [`Self::resolve`]: the logical name of an on-disk path,
    /// or `None` when it lies outside the store.
    pub fn relative(&self, path: &MboxFsPath) -> Option<MboxPath> {
        if self.inbox.as_ref() == Some(path) {
            return Some(MboxPath::from(INBOX));
        }

        let rel = path.strip_prefix(&self.root)?;
        if rel.is_empty() {
            return None;
        }

        let mut name = String::with_capacity(rel.len());
        let mut components = rel.split('/').filter(|c| !c.is_empty()).peekable();
        while let Some(component) = components.next() {
            if !name.is_empty() {
                name.push('/');
            }
            let component = match components.peek() {
                Some(_) if self.thunderbird => component.strip_suffix(SBD).unwrap_or(component),
                _ => component,
            };
            name.push_str(component);
        }

        Some(MboxPath::from(name))
    }
}
