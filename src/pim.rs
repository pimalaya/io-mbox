//! # PIM
//!
//! mbox as a backend of io-pim's contract: [`MboxPimConfig`] lists the
//! mbox files of a store and the envelopes of one, searches them, reads a
//! message and appends one to a file, copies, moves and removes its
//! messages and writes their flags, over the filesystem, time and lock
//! requests of the library, its index synced at each call. Its session is
//! `()`: it opens and closes nothing, each call reading the store anew. A
//! store marks no trash.
//!
//! It declares what it serves, each capability with its level and its
//! note (io-pim's `PimCapabilities`), the others answered `Unsupported`.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    vec::Vec,
};

use io_free::io::Io;
use io_fs::{FsAsk, FsError, FsIo, path::FsKind};
use io_pim::{
    capability::{
        PimCapabilities, PimCapability as C, PimSearchOption as O,
        PimSupport::{self, Full, None as Not, Partial},
    },
    error::{PimError, PimErrorCode, Result},
    mail::{
        envelope::{
            PimEnvelope, PimEnvelopeList, PimEnvelopeListParams, PimEnvelopes, pim_envelope,
            pim_envelopes_page,
        },
        flag::{
            PimFlag, PimFlagIana, PimFlagOp, PimFlagWrite, PimFlagWriteParams, PimFlagged,
            pim_flag_spellings, pim_flags,
        },
        mailbox::{
            PimMailbox, PimMailboxCreate, PimMailboxCreateParams, PimMailboxCreated,
            PimMailboxDelete, PimMailboxDeleteParams, PimMailboxDeleted, PimMailboxList,
            PimMailboxListParams, PimMailboxRename, PimMailboxRenameParams, PimMailboxRenamed,
            PimMailboxRole, PimMailboxes, pim_mailbox_duplicate, pim_mailbox_holds,
            pim_mailbox_level,
        },
        message::{
            PimDeletion, PimMessage, PimMessageAdd, PimMessageAddParams, PimMessageAdded,
            PimMessageCopy, PimMessageCopyParams, PimMessageGet, PimMessageGetParams,
            PimMessageMove, PimMessageTrash, PimMessagesDeleted, PimMessagesDone, PimSubmit,
            pim_message_missing,
        },
        search::{
            PimEnvelopeSearch, PimEnvelopeSearchParams, PimSearchFilter, PimSearchSort,
            pim_envelopes_sort,
        },
        vacation::{PimVacationGet, PimVacationSet},
    },
    session::{PimBackend, PimSessionOpen},
};
use io_pimdir::{
    pim::{pim_search_flags, pim_search_hit},
    search::mail::PimdirMail,
};
use log::warn;
use secrecy::SecretString;

use crate::{
    client::{MboxClientIo, MboxSession, abort_failed, error::MboxClientError, mbox_list_readable},
    entry::{
        MboxEntry,
        append::{MboxEntryAppendItem, MboxEntryAppendOptions, mbox_entry_append},
        copy::{MboxEntryCopyOptions, mbox_entry_copy},
        get::{MboxEntryGetError, mbox_entry_get},
        r#move::{MboxEntryMoveOptions, mbox_entry_move},
        update::{
            MboxEntryUpdateEdit, MboxEntryUpdateError, MboxEntryUpdateOptions, mbox_entry_update,
        },
    },
    flag::{MboxFlag, MboxFlags, MboxKeyword},
    from_line::{HEAD_LEN, MboxFromLine},
    index::{MboxIndex, sync::mbox_index_sync},
    mbox::{
        create::{MboxCreateError, mbox_create},
        delete::mbox_delete,
        rename::mbox_rename,
    },
    path::MboxFsPath,
    store::{INBOX, SBD},
};

/// What a keyword flag is.
const KEYWORD: &str = "a keyword in `X-Keywords`, unseen by others";

/// The suffixes of the side files other tools keep beside an mbox.
const SIDE_FILES: [&str; 3] = [".lock", ".lck", ".msf"];
/// The header fields the store keeps its flags in, which a read leaves
/// out.
const STORE_FIELDS: [&str; 6] = [
    "Status",
    "X-Status",
    "X-Keywords",
    "X-Mozilla-Status",
    "X-Mozilla-Status2",
    "X-Mozilla-Keys",
];

/// The result of a command, its failure as the library gives it.
type Read<T> = core::result::Result<T, MboxClientError>;

/// The error of each message a write leaves out, by id.
type Errors = Vec<(Option<String>, PimError)>;

/// The edits a rewrite makes, by entry id, and the error of each id it
/// leaves out.
type Plan = (BTreeMap<String, MboxEntryUpdateEdit>, Errors);

/// The mbox backend: a store and the options of its operations, and
/// whether a mailbox may be an absolute path, opened as is.
pub struct MboxPimConfig {
    /// The store and the options of its operations.
    pub session: MboxSession,
    /// Whether a mailbox may be an absolute path.
    pub absolute: bool,
}

impl MboxPimConfig {
    /// The file a mailbox argument names: an absolute path as is when
    /// allowed, else a name of the store, `INBOX` the spool, refused when a
    /// directory and `mailbox-not-found` when unset and no file answers.
    async fn resolve<V: FsIo>(&self, io: Io<V>, mailbox: &str) -> Result<MboxFsPath> {
        let path = match is_absolute(mailbox) {
            true if !self.absolute => {
                return Err(backend(format!(
                    "Invalid mailbox `{mailbox}`: a tool takes a mailbox of `mbox.root` by name, \
                    not a path"
                )));
            }
            true => MboxFsPath::new(mailbox),
            false => self.session.mbox_resolve(mailbox).map_err(backend)?,
        };

        if mailbox.eq_ignore_ascii_case(INBOX) {
            match &self.session.store.inbox {
                Some(spool) if is_dir(io, spool).await => {
                    return Err(backend(format!(
                        "Mbox spool `{spool}` is a directory: set `mbox.inbox` to the spool file"
                    )));
                }
                None if io.path_meta(path.as_str()).await.is_err() => {
                    return Err(PimError::new(
                        PimErrorCode::MailboxNotFound,
                        format!(
                            "No `mbox.inbox` spool is set, so there is no `{mailbox}`: pass \
                            another mailbox, or set `mbox.inbox`"
                        ),
                    ));
                }
                _ => {}
            }
        }

        Ok(path)
    }

    /// The file a mailbox argument names, for a message command: a missing
    /// file is `mailbox-not-found`; a directory or a file not opening on a
    /// `From_` line is refused; an unreadable file goes through.
    pub async fn open<V: FsIo>(&self, io: Io<V>, mailbox: &str) -> Result<MboxFsPath> {
        let path = self.resolve(io, mailbox).await?;

        match io.path_meta(path.as_str()).await {
            Ok(meta) if meta.kind == FsKind::Dir => Err(backend(format!(
                "Cannot open `{mailbox}`: it is a directory holding mailboxes, not an mbox"
            ))),
            Err(FsError::NotFound) => Err(PimError::new(
                PimErrorCode::MailboxNotFound,
                format!("Mbox mailbox `{mailbox}` not found"),
            )),
            Err(_) => Ok(path),
            Ok(_) => match io
                .file_read_range(path.as_str(), 0, HEAD_LEN as usize)
                .await
            {
                Ok(head) if !MboxFromLine::opens_mbox(&head) => Err(backend(format!(
                    "Cannot open `{mailbox}`: {path} is not an mbox, it does not open on a \
                    From_ line"
                ))),
                _ => Ok(path),
            },
        }
    }

    /// Refuses to `verb` the mailbox `name` at `path` when it is the spool
    /// `mbox.inbox` names, which the mail system delivers to.
    async fn refuse_spool<V: FsIo>(
        &self,
        io: Io<V>,
        path: &MboxFsPath,
        verb: &str,
        name: &str,
    ) -> Result<()> {
        let Some(spool) = &self.session.store.inbox else {
            return Ok(());
        };

        if same(io, spool, path).await {
            return Err(backend(format!(
                "Cannot {verb} `{name}`: it is the spool `mbox.inbox` names, which the mail \
                system delivers to"
            )));
        }

        Ok(())
    }

    /// Renames the mbox to the full name `to`, its Thunderbird `.sbd`
    /// following so its children keep their parent; the spool, a directory
    /// and an existing target are refused.
    pub async fn rename<V: FsIo>(&self, io: Io<V>, mailbox: &str, to: &str) -> Result<()> {
        let thunderbird = self.session.store.thunderbird;
        refuse_name(mailbox, thunderbird)?;
        refuse_name(to, thunderbird)?;

        let from_path = self.resolve(io, mailbox).await?;
        let to_path = self.session.mbox_resolve(to).map_err(failed)?;
        self.refuse_spool(io, &from_path, "rename", mailbox).await?;
        self.refuse_spool(io, &to_path, "rename a mailbox to", to)
            .await?;
        if is_dir(io, &from_path).await {
            return Err(backend(format!(
                "Cannot rename `{mailbox}`: it is a directory holding mailboxes, not an mbox"
            )));
        }

        let (from_sbd, to_sbd) = (from_path.with_suffix(SBD), to_path.with_suffix(SBD));
        let subtree = thunderbird && is_dir(io, &from_sbd).await;
        if subtree && io.path_meta(to_sbd.as_str()).await.is_ok() {
            return Err(backend(format!(
                "Cannot rename mbox `{mailbox}` to `{to}`: {to_sbd} already exists"
            )));
        }

        let renamed = mbox_rename(io, &from_path, &to_path).await;
        renamed.map_err(|err| failed(err.into()))?;

        if subtree && let Err(err) = io.path_rename(from_sbd.as_str(), to_sbd.as_str()).await {
            if let Err(back) = mbox_rename(io, &to_path, &from_path).await {
                let back = MboxClientError::from(back);
                let text = "Cannot move the renamed mbox back";
                return Err(PimError::wrapped(PimErrorCode::Backend, text, &back));
            }
            let text = format!("Cannot rename {from_sbd} to {to_sbd}");
            return Err(PimError::wrapped(PimErrorCode::Backend, text, &err));
        }

        Ok(())
    }

    /// The index of the file at `path`, scanned whole.
    async fn index<V: FsIo>(&self, io: Io<V>, path: &MboxFsPath) -> Read<MboxIndex> {
        let opts = self.session.index_sync_options();
        Ok(mbox_index_sync(io, path, None, &opts).await?.index)
    }

    /// The ids the synced index of the file at `path` gives the messages
    /// `appended` to it.
    async fn appended<V: FsIo>(
        &self,
        io: Io<V>,
        path: &MboxFsPath,
        appended: &[MboxEntry],
    ) -> Result<Vec<String>> {
        let index = self.index(io, path).await.map_err(failed)?;
        let id = |appended: &MboxEntry| {
            let entry = index.entries.iter().find(|e| e.offset == appended.offset);
            let text = format!("Cannot find the message appended to {path}");
            entry
                .map(|entry| entry.id.clone())
                .ok_or_else(|| backend(text))
        };
        appended.iter().map(id).collect()
    }

    /// Applies the edits `plan` makes of the index of the file at `path` in
    /// one rewrite under lock, none when it makes none: how many it edited,
    /// and the error of each id it left out. A rewrite finding the index
    /// stale starts over once, the file scanned under the lock.
    async fn update<V: MboxClientIo>(
        &self,
        io: Io<V>,
        path: &MboxFsPath,
        plan: impl Fn(&MboxIndex) -> Plan,
    ) -> Result<(usize, Errors)> {
        let (temp_dir, temp_fallback_dir) = self.session.temp_dirs();
        let opts = MboxEntryUpdateOptions {
            lock: self.session.lock.clone(),
            scanner: self.session.scanner.clone(),
            chunk_size: self.session.chunk_size,
            temp_dir,
            temp_fallback_dir,
        };

        for rescan in [false, true] {
            let index = self.index(io, path).await.map_err(failed)?;
            let (edits, errors) = plan(&index);
            let count = edits.len();
            if count == 0 {
                return Ok((count, errors));
            }

            let index = (!rescan).then_some(index);
            let updated = mbox_entry_update(io, path, &edits, index, &opts).await;
            match abort_failed(io, updated).await {
                Err(MboxClientError::EntryUpdate(MboxEntryUpdateError::Stale(_))) if !rescan => {}
                updated => {
                    updated.map_err(failed)?;
                    return Ok((count, errors));
                }
            }
        }

        Err(backend("The mbox rewrite found its index stale twice"))
    }

    /// The envelope of every message of the file at `path` in file order
    /// `filter` keeps, every one without, pseudo message aside, its flags
    /// from the index, and the ids of the messages holding no header field.
    async fn envelopes<V: FsIo>(
        &self,
        io: Io<V>,
        path: &MboxFsPath,
        filter: Option<&PimSearchFilter>,
    ) -> Read<(Vec<PimEnvelope>, Vec<String>)> {
        let index = self.index(io, path).await?;
        let opts = self.session.entry_get_options();
        let (mut envelopes, mut headerless) = (Vec::new(), Vec::new());

        for entry in index.messages() {
            let message = mbox_entry_get(io, path, entry, &opts).await?;
            let Some(envelope) = pim_envelope(&message.contents) else {
                headerless.push(entry.id.clone());
                continue;
            };
            let flags = pim_flags(entry.flags.iter().filter_map(flag));
            if hit(filter, &message.contents, &flags) {
                envelopes.push(PimEnvelope {
                    id: entry.id.clone(),
                    flags,
                    ..envelope
                });
            }
        }

        Ok((envelopes, headerless))
    }

    /// The envelopes of the mbox file `mailbox` names `filter` keeps,
    /// sorted in the order `sort` gives, else most recent first, and page
    /// `page` of them; the count of messages read; an item error for each
    /// holding no header field, on the first page only. A read finding the
    /// index stale starts over once.
    async fn envelopes_page<V: FsIo>(
        &self,
        io: Io<V>,
        mailbox: &str,
        sort: Option<&PimSearchSort>,
        filter: Option<&PimSearchFilter>,
        page: u32,
        size: Option<u32>,
    ) -> Result<(PimEnvelopes, u64)> {
        let path = self.open(io, mailbox).await?;
        let read = match self.envelopes(io, &path, filter).await {
            Err(MboxClientError::EntryGet(MboxEntryGetError::Stale(_))) => {
                self.envelopes(io, &path, filter).await
            }
            read => read,
        };
        let (mut envelopes, headerless) = read.map_err(failed)?;
        let count = (envelopes.len() + headerless.len()) as u64;
        pim_envelopes_sort(&mut envelopes, sort);
        let (envelopes, more) = pim_envelopes_page(envelopes, page, size);
        let errors = headerless.into_iter().filter(|_| page <= 1).map(|id| {
            let text = "Cannot parse the message: it holds no header field";
            (
                Some(id),
                PimError::new(PimErrorCode::MessageUnreadable, text),
            )
        });

        let envelopes = PimEnvelopes {
            envelopes,
            more,
            total: None,
            errors: errors.collect(),
        };
        Ok((envelopes, count))
    }
}

/// mbox, the query evaluated by the host.
impl PimCapabilities for MboxPimConfig {
    const CAPABILITIES: &'static [(C, PimSupport)] = &[
        (C::MailboxList, Full),
        (C::EnvelopeList, Full),
        (C::MessageRead, Full),
        (C::AttachmentList, Full),
        (C::MessageMove, Full),
        (C::FlagsSeen, Full),
        (C::FlagsFlagged, Full),
        (C::Search(O::Text), Full),
        (C::Search(O::Title), Full),
        (C::Search(O::Body), Full),
        (C::Search(O::From), Full),
        (C::Search(O::To), Full),
        (C::Search(O::Cc), Full),
        (C::Search(O::Bcc), Full),
        (C::Search(O::With), Full),
        (C::Search(O::IsRead), Full),
        (C::Search(O::IsFlagged), Full),
        (C::Search(O::IsAnswered), Full),
        (C::Search(O::IsDraft), Full),
        (C::Search(O::Tag), Full),
        (C::Search(O::HasAttachment), Full),
        (C::Search(O::Date), Full),
        (C::Search(O::DateInstant), Full),
        (C::Search(O::Mid), Full),
        (C::Search(O::SortNewestFirst), Full),
        (C::Search(O::SortOldestFirst), Full),
        (C::Search(O::SortTitle), Full),
        (C::Search(O::SortSender), Full),
        (
            C::Search(O::SortRelevance),
            Not("no ranking without a local index"),
        ),
        (C::EnvelopeSearch, Full),
        (C::MessageAdd, Full),
        (C::MessageCopy, Full),
        (C::MessageRemove, Full),
        (
            C::MessageTrash,
            Partial("trash found by `mailbox.alias.trash` alone"),
        ),
        (C::FlagsAnswered, Full),
        (C::FlagsDraft, Full),
        (
            C::MailboxCreate,
            Partial("nesting needs `mbox.thunderbird`"),
        ),
        (C::MailboxRename, Full),
        (C::MailboxDelete, Full),
        (C::FlagsImportant, Partial(KEYWORD)),
        (C::FlagsJunk, Partial(KEYWORD)),
        (C::Vacation, Not("the auto-reply lives on the provider")),
    ];
}

/// No session: each call reads the store anew.
impl PimBackend for MboxPimConfig {
    type Session = ();
}

/// Opens and closes nothing.
impl<V> PimSessionOpen<V> for MboxPimConfig {
    async fn session_open(&self, _io: Io<V>, _secret: Option<SecretString>) -> Result<()> {
        Ok(())
    }

    async fn session_close(&self, _io: Io<V>, _session: ()) -> Result<()> {
        Ok(())
    }
}

impl<V> PimSubmit<V> for MboxPimConfig {}

impl<V> PimVacationGet<V> for MboxPimConfig {}

impl<V> PimVacationSet<V> for MboxPimConfig {}

impl<V: FsIo> PimMailboxList<V> for MboxPimConfig {
    /// Every mbox file a read opens, the spool as `INBOX` with the inbox
    /// role; with `counts`, each file's index synced, one failing an item
    /// error, the file listed without counts. A root that is no directory
    /// fails the listing.
    async fn mailbox_list(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimMailboxListParams<'_>,
    ) -> Result<PimMailboxes> {
        let counts = params.counts;
        let session = &self.session;
        let root = &session.store.root;
        if !is_dir(io, root).await {
            let text = format!("Mbox root `{root}` does not exist or is not a directory");
            return Err(backend(text));
        }

        let listed = mbox_list_readable(io, session).await.map_err(failed)?;
        let (mut mailboxes, mut errors) = (Vec::new(), Vec::new());

        for mbox in listed {
            let name = mbox.name.to_string();
            let inbox = session.store.inbox.is_some() && name == INBOX;
            let (total, unread) = match counts {
                false => (None, None),
                true => match self.index(io, &mbox.path).await.map_err(failed) {
                    Ok(index) => {
                        let unread = index
                            .messages()
                            .filter(|entry| !entry.flags.contains(&MboxFlag::Seen));
                        let total = index.messages().count() as u64;
                        (Some(total), Some(unread.count() as u64))
                    }
                    Err(err) => {
                        let text = "Cannot count the messages of the mailbox";
                        let item = err.wrap(PimErrorCode::MailboxUnreadable, text);
                        errors.push((Some(name.clone()), item));
                        (None, None)
                    }
                },
            };

            mailboxes.push(PimMailbox {
                id: name.clone(),
                name,
                role: inbox.then_some(PimMailboxRole::Inbox),
                total,
                unread,
            });
        }

        Ok(PimMailboxes {
            mailboxes,
            errors,
            aliases: Vec::new(),
        })
    }
}

impl<V: FsIo> PimMailboxCreate<V> for MboxPimConfig {
    /// Creates the empty mbox `name` at the top of the store or under
    /// `parent`, with its parent directories: under an mbox file only on
    /// the Thunderbird layout, which creates a missing parent. An existing
    /// mbox is `mailbox-duplicate`.
    async fn mailbox_create(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimMailboxCreateParams<'_>,
    ) -> Result<PimMailboxCreated> {
        let PimMailboxCreateParams { name, parent } = *params;
        pim_mailbox_level(name, '/')?;
        let name = match parent {
            Some(parent) => format!("{parent}/{name}"),
            None => name.to_string(),
        };
        let thunderbird = self.session.store.thunderbird;
        refuse_name(&name, thunderbird)?;

        let levels = Vec::from_iter(name.split('/'));
        for depth in 1..levels.len() {
            let parent = levels[..depth].join("/");
            let path = self.session.mbox_resolve(parent.as_str()).map_err(failed)?;
            let meta = io.path_meta(path.as_str()).await;

            if thunderbird && meta.is_err() {
                let created = mbox_create(io, &path).await;
                created.map_err(|err| failed(err.into()))?;
            } else if !thunderbird && meta.is_ok_and(|meta| meta.kind == FsKind::File) {
                return Err(backend(format!(
                    "Cannot create mbox `{name}`: `{parent}` is an mbox file, which holds no \
                    mailbox unless `mbox.thunderbird` is set"
                )));
            }
        }

        let path = self.session.mbox_resolve(name.as_str()).map_err(failed)?;
        let err = match mbox_create(io, &path).await {
            Ok(()) => {
                return Ok(PimMailboxCreated {
                    id: Some(name.clone()),
                    name,
                });
            }
            Err(err) => MboxClientError::from(err),
        };

        let meta = io.path_meta(path.as_str()).await;
        let file = meta.is_ok_and(|meta| meta.kind == FsKind::File);
        if file && let MboxClientError::MboxCreate(MboxCreateError::AlreadyExists(_)) = err {
            return Err(pim_mailbox_duplicate(&name, Some(&err)));
        }

        Err(failed(err))
    }
}

impl<V: FsIo> PimMailboxRename<V> for MboxPimConfig {
    /// Renames the last level of the mbox to `name`, its Thunderbird `.sbd`
    /// following so its children keep their parent; the spool, a directory
    /// and an existing target are refused.
    async fn mailbox_rename(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimMailboxRenameParams<'_>,
    ) -> Result<PimMailboxRenamed> {
        let PimMailboxRenameParams { mailbox, name } = *params;
        pim_mailbox_level(name, '/')?;
        let to = match mailbox.rsplit_once('/') {
            Some((parent, _)) => format!("{parent}/{name}"),
            None => name.to_string(),
        };

        self.rename(io, mailbox, &to).await?;
        Ok(PimMailboxRenamed {
            id: Some(to.clone()),
            name: to,
        })
    }
}

impl<V: MboxClientIo> PimMailboxDelete<V> for MboxPimConfig {
    /// Deletes the mbox and its messages under lock, so no delivery lands
    /// meanwhile; the spool and a directory are refused, and on the
    /// Thunderbird layout one holding others, naming them, its emptied
    /// `.sbd` removed.
    async fn mailbox_delete(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimMailboxDeleteParams<'_>,
    ) -> Result<PimMailboxDeleted> {
        let mailbox = params.mailbox;
        let thunderbird = self.session.store.thunderbird;
        refuse_name(mailbox, thunderbird)?;
        let path = self.resolve(io, mailbox).await?;
        self.refuse_spool(io, &path, "delete", mailbox).await?;
        if is_dir(io, &path).await {
            return Err(backend(format!(
                "Cannot delete `{mailbox}`: it is a directory holding mailboxes, not an mbox"
            )));
        }

        if thunderbird {
            let prefix = format!("{mailbox}/");
            let listed = mbox_list_readable(io, &self.session)
                .await
                .map_err(failed)?;
            let names = listed.into_iter().map(|mbox| mbox.name.to_string());
            let children = Vec::from_iter(names.filter(|child| child.starts_with(&prefix)));
            if !children.is_empty() {
                return Err(pim_mailbox_holds("mbox", mailbox, &children));
            }
        }

        let deleted = mbox_delete(io, &path, &self.session.lock).await;
        abort_failed(io, deleted).await.map_err(failed)?;

        let sbd = path.with_suffix(SBD);
        if thunderbird
            && let Err(err) = io.dir_remove(sbd.as_str(), false).await
            && !matches!(err, FsError::NotFound)
        {
            warn!("cannot remove {sbd}, left in place: {err}");
        }

        Ok(PimMailboxDeleted {
            id: mailbox.to_string(),
        })
    }
}

/// Whether a message, its raw bytes and its flags, is a hit of `filter`,
/// every message without one, read as io-pimdir's mail matcher reads it.
fn hit(filter: Option<&PimSearchFilter>, raw: &[u8], flags: &[PimFlag]) -> bool {
    filter.is_none_or(|filter| {
        let mail = PimdirMail::read(raw, pim_search_flags(flags));
        pim_search_hit(filter, &mail)
    })
}

impl<V: FsIo> PimEnvelopeList<V> for MboxPimConfig {
    /// Every message read, sorted by `Date:` most recent first (undated
    /// last, ties in file order), paged in memory, the total counting every
    /// message. A message holding no header field is an item error of the
    /// first page. A read finding the index stale, another program having
    /// rewritten the file meanwhile, starts over once. Every envelope tells
    /// whether its message holds an attachment.
    async fn envelope_list(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimEnvelopeListParams<'_>,
    ) -> Result<PimEnvelopes> {
        let (mailbox, page, size) = (params.mailbox, params.page, params.size);
        let read = self.envelopes_page(io, mailbox, None, None, page, size);
        let (envelopes, count) = read.await?;
        Ok(PimEnvelopes {
            total: Some(count),
            ..envelopes
        })
    }
}

impl<V: FsIo> PimEnvelopeSearch<V> for MboxPimConfig {
    /// The envelopes [`PimEnvelopeList`] reads, those of the messages the
    /// search's filter keeps, evaluated by io-pimdir's mail matcher
    /// ([`pim_search_hit`]), sorted in the search's order, paged in memory,
    /// no total.
    async fn envelope_search(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimEnvelopeSearchParams<'_>,
    ) -> Result<PimEnvelopes> {
        let PimEnvelopeSearchParams {
            mailbox,
            search,
            page,
            size,
            ..
        } = *params;
        let (sort, filter) = (search.sort, search.filter);
        let page = self.envelopes_page(io, mailbox, sort, filter, page, size);
        Ok(page.await?.0)
    }
}

impl<V: MboxClientIo> PimMessageGet<V> for MboxPimConfig {
    /// Reads the message of the file the mailbox names, unquoted and
    /// without the [`STORE_FIELDS`] nor, on mboxcl, `Content-Length`; its
    /// flags from the index. A read finding the index stale starts over
    /// once. With `seen`, the seen flag added as [`PimFlagWrite`] adds it.
    async fn message_get(
        &self,
        io: Io<V>,
        session: &mut (),
        params: &PimMessageGetParams<'_>,
    ) -> Result<PimMessage> {
        let PimMessageGetParams { mailbox, id, seen } = *params;
        let path = self.open(io, mailbox).await?;
        let opts = self.session.entry_get_options();
        let mut stale = false;

        let (contents, mut flags) = loop {
            let index = self.index(io, &path).await.map_err(failed)?;
            let Some(entry) = index.get(id).filter(|entry| !entry.pseudo) else {
                let text = format!("Message `{id}` not found in mbox {path}");
                return Err(PimError::new(PimErrorCode::MessageNotFound, text));
            };
            match mbox_entry_get(io, &path, entry, &opts).await {
                Err(MboxEntryGetError::Stale(_)) if !stale => stale = true,
                read => {
                    let read = read.map_err(|err| failed(err.into()))?;
                    let flags = Vec::from_iter(entry.flags.iter().filter_map(flag));
                    break (read.contents, flags);
                }
            }
        };

        if seen {
            let seen = [PimFlag::from_iana(PimFlagIana::Seen)];
            let write = PimFlagWriteParams {
                mailbox,
                ids: &[id],
                flags: &seen,
                op: PimFlagOp::Add,
            };
            self.flag_write(io, session, &write).await?;
            flags.extend(seen);
        }

        let length = self.session.format.has_content_length();
        let raw = strip(&contents, length);
        let flags = pim_flags(flags);
        Ok(PimMessage { raw, flags })
    }
}

impl<V: MboxClientIo> PimMessageAdd<V> for MboxPimConfig {
    /// Appends the message to the file the mailbox names under lock, its
    /// flags in its flag fields, a seen one marked old too as mutt does; a
    /// keyword the file would not give back is refused. Its id the one the
    /// synced index gives it.
    async fn message_add(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimMessageAddParams<'_>,
    ) -> Result<PimMessageAdded> {
        let path = self.open(io, params.mailbox).await?;
        let mut flags = mbox_flags(params.flags)?;
        if flags.contains(&MboxFlag::Seen) {
            flags.insert(MboxFlag::Old);
        }

        let session = &self.session;
        let item = MboxEntryAppendItem {
            contents: params.message.to_vec(),
            flags,
            ..Default::default()
        };
        let opts = MboxEntryAppendOptions {
            format: session.format,
            lock: session.lock.clone(),
            scanner: session.scanner.clone(),
        };
        let appended = mbox_entry_append(io, &path, &[item], &opts).await;
        let appended = abort_failed(io, appended).await.map_err(failed)?;

        let ids = self.appended(io, &path, &appended).await?;
        let text = format!("Cannot find the message appended to {path}");
        let id = Some(ids.into_iter().next().ok_or_else(|| backend(text))?);
        Ok(PimMessageAdded { id })
    }
}

impl<V: MboxClientIo> PimMessageCopy<V> for MboxPimConfig {
    /// Appends the messages of `ids` the file `from` names holds, each once,
    /// to the file `to` names under lock, none when it holds none of them.
    async fn message_copy(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimMessageCopyParams<'_>,
    ) -> Result<PimMessagesDone> {
        let PimMessageCopyParams { from, to, ids } = *params;
        let source = self.open(io, from).await?;
        let target = self.open(io, to).await?;
        let index = self.index(io, &source).await.map_err(failed)?;
        let (entries, errors) = found(&index, ids);
        if entries.is_empty() {
            return Ok(PimMessagesDone { count: 0, errors });
        }

        let opts = MboxEntryCopyOptions {
            format: self.session.format,
            lock: self.session.lock.clone(),
            scanner: self.session.scanner.clone(),
            chunk_size: self.session.chunk_size,
        };
        let copied = mbox_entry_copy(io, &source, &target, &entries, &opts).await;
        let copied = abort_failed(io, copied).await.map_err(failed)?;
        let count = self.appended(io, &target, &copied).await?.len();
        Ok(PimMessagesDone { count, errors })
    }
}

impl<V: MboxClientIo> PimMessageMove<V> for MboxPimConfig {
    /// Appends the messages of `ids` the file `from` names holds, each once,
    /// to the file `to` names, then removes them from `from`, under lock;
    /// none when it holds none of them, nothing written when both name one
    /// file, however spelled.
    async fn message_move(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimMessageCopyParams<'_>,
    ) -> Result<PimMessagesDone> {
        let PimMessageCopyParams { from, to, ids } = *params;
        let source = self.open(io, from).await?;
        let target = self.open(io, to).await?;
        let index = self.index(io, &source).await.map_err(failed)?;
        let (entries, errors) = found(&index, ids);
        if entries.is_empty() || same(io, &source, &target).await {
            let count = entries.len();
            return Ok(PimMessagesDone { count, errors });
        }

        let (temp_dir, temp_fallback_dir) = self.session.temp_dirs();
        let opts = MboxEntryMoveOptions {
            format: self.session.format,
            lock: self.session.lock.clone(),
            scanner: self.session.scanner.clone(),
            chunk_size: self.session.chunk_size,
            temp_dir,
            temp_fallback_dir,
        };
        let index = Some(index);
        let moved = mbox_entry_move(io, &source, &target, &entries, index, &opts).await;
        let moved = abort_failed(io, moved).await.map_err(failed)?;
        let count = self.appended(io, &target, &moved.entries).await?.len();
        Ok(PimMessagesDone { count, errors })
    }
}

impl<V: MboxClientIo> PimMessageTrash<V> for MboxPimConfig {
    /// None: a store marks no trash.
    async fn mailbox_trash(&self, _io: Io<V>, _session: &mut ()) -> Result<Option<String>> {
        Ok(None)
    }

    /// The name as is.
    async fn mailbox_resolve(
        &self,
        _io: Io<V>,
        _session: &mut (),
        mailbox: &str,
    ) -> Result<String> {
        Ok(mailbox.to_string())
    }

    /// Removes the messages of `ids` the file the mailbox names holds, in
    /// one rewrite under lock, none when it holds none of them.
    async fn message_expunge(
        &self,
        io: Io<V>,
        _session: &mut (),
        mailbox: &str,
        ids: &[&str],
    ) -> Result<PimMessagesDeleted> {
        let path = self.open(io, mailbox).await?;
        let plan = |index: &MboxIndex| -> Plan {
            let (entries, errors) = found(index, ids);
            let edits = entries
                .into_iter()
                .map(|entry| (entry.id, MboxEntryUpdateEdit::Remove));
            (edits.collect(), errors)
        };
        let (count, errors) = self.update(io, &path, plan).await?;

        Ok(PimMessagesDeleted {
            deletion: PimDeletion::Removed,
            count,
            errors,
        })
    }
}

impl<V: MboxClientIo> PimFlagWrite<V> for MboxPimConfig {
    /// Adds, removes or sets `flags` on the messages of `ids` the file the
    /// mailbox names holds, in one rewrite under lock, none when it holds
    /// none of them; a keyword the file would not give back is refused. A
    /// set keeps `O` (old), so a read message never turns new again, and a
    /// seen one is marked old too, as mutt does. A rewrite finding the
    /// index stale starts over once, the file scanned under the lock. Each
    /// flag is spelled as given.
    async fn flag_write(
        &self,
        io: Io<V>,
        _session: &mut (),
        params: &PimFlagWriteParams<'_>,
    ) -> Result<PimFlagged> {
        let PimFlagWriteParams {
            mailbox,
            ids,
            flags,
            op,
        } = *params;
        let path = self.open(io, mailbox).await?;
        let spellings = pim_flag_spellings(flags);
        let flags = mbox_flags(flags)?;
        let plan = |index: &MboxIndex| {
            let (mut edits, mut errors) = (BTreeMap::new(), Vec::new());

            for id in ids {
                let Some(entry) = index.get(id).filter(|entry| !entry.pseudo) else {
                    errors.push(pim_message_missing(id));
                    continue;
                };
                let mut next = entry.flags.clone();
                match op {
                    PimFlagOp::Add => next.extend(flags.iter().cloned()),
                    PimFlagOp::Remove => flags.iter().for_each(|flag| _ = next.remove(flag)),
                    PimFlagOp::Set => {
                        next = flags.clone();
                        if entry.flags.contains(&MboxFlag::Old) {
                            next.insert(MboxFlag::Old);
                        }
                    }
                }
                if next.contains(&MboxFlag::Seen) {
                    next.insert(MboxFlag::Old);
                }
                edits.insert(entry.id.clone(), MboxEntryUpdateEdit::Flags(next));
            }

            (edits, errors)
        };

        let (count, errors) = self.update(io, &path, plan).await?;
        Ok(PimFlagged {
            count,
            errors,
            spellings,
        })
    }
}

/// The mbox flags of `flags`, a keyword the file would not give back
/// refused.
fn mbox_flags(flags: &[PimFlag]) -> Result<MboxFlags> {
    let flags = flags.iter().map(|flag| match flag.iana {
        Some(PimFlagIana::Seen) => Ok(MboxFlag::Seen),
        Some(PimFlagIana::Answered) => Ok(MboxFlag::Answered),
        Some(PimFlagIana::Flagged) => Ok(MboxFlag::Flagged),
        Some(PimFlagIana::Draft) => Ok(MboxFlag::Draft),
        Some(PimFlagIana::Deleted) => Ok(MboxFlag::Deleted),
        _ => MboxKeyword::new(flag.raw.clone()).map(MboxFlag::Keyword),
    });
    flags
        .collect::<core::result::Result<_, _>>()
        .map_err(backend)
}

/// The flag of an mbox flag, `None` for `O` (old), which no keyword names.
fn flag(flag: &MboxFlag) -> Option<PimFlag> {
    let iana = match flag {
        MboxFlag::Seen => PimFlagIana::Seen,
        MboxFlag::Answered => PimFlagIana::Answered,
        MboxFlag::Flagged => PimFlagIana::Flagged,
        MboxFlag::Draft => PimFlagIana::Draft,
        MboxFlag::Deleted => PimFlagIana::Deleted,
        MboxFlag::Keyword(keyword) => return Some(PimFlag::from_raw(keyword.as_str())),
        MboxFlag::Old => return None,
    };
    Some(PimFlag::from_iana(iana))
}

/// The message `contents` without the header fields of [`STORE_FIELDS`],
/// nor `Content-Length` when `length`, their folded lines included.
fn strip(contents: &[u8], length: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(contents.len());
    let mut dropping = false;
    let mut lines = contents.split_inclusive(|b| *b == b'\n');

    for line in lines.by_ref() {
        if line == b"\n" || line == b"\r\n" {
            out.extend_from_slice(line);
            break;
        }

        if !matches!(line.first(), Some(b' ' | b'\t')) {
            let name = line.split(|b| *b == b':').next().unwrap_or_default();
            let store = STORE_FIELDS.iter();
            dropping = store
                .chain(length.then_some(&"Content-Length"))
                .any(|field| name.eq_ignore_ascii_case(field.as_bytes()));
        }

        if !dropping {
            out.extend_from_slice(line);
        }
    }

    lines.for_each(|line| out.extend_from_slice(line));
    out
}

/// Refuses an mbox name empty, absolute or holding `..`, or one holding a
/// level no listing shows: a hidden or side file, or on the Thunderbird
/// layout a folder of children.
fn refuse_name(name: &str, thunderbird: bool) -> Result<()> {
    if name.is_empty() {
        return Err(backend("Mbox name must not be empty"));
    }

    if is_absolute(name) || has_parent(name) {
        return Err(backend(format!(
            "Invalid mbox name `{name}`: it must be relative and must not contain `..`"
        )));
    }

    for level in name.split('/') {
        if thunderbird && level.ends_with(SBD) {
            return Err(backend(format!(
                "Invalid mbox name `{name}`: `{level}` ends in `{SBD}`, the folder suffix of the \
                Thunderbird layout, which holds the children of a mailbox"
            )));
        }

        let side = SIDE_FILES.iter().any(|suffix| level.ends_with(suffix));
        if level.starts_with('.') || side {
            return Err(backend(format!(
                "Invalid mbox name `{name}`: `{level}` names a hidden file or the side file of \
                another tool, which no listing shows"
            )));
        }
    }

    Ok(())
}

/// The entries of `index` among `ids`, each once in the order given, and
/// the error of each id it does not hold.
fn found(index: &MboxIndex, ids: &[&str]) -> (Vec<MboxEntry>, Errors) {
    let (mut seen, mut entries, mut errors) = (BTreeSet::new(), Vec::new(), Vec::new());

    for id in ids {
        match index.get(id).filter(|entry| !entry.pseudo) {
            Some(entry) if seen.insert(entry.id.as_str()) => entries.push(entry.clone()),
            Some(_) => {}
            None => errors.push(pim_message_missing(id)),
        }
    }

    (entries, errors)
}

/// Whether `a` and `b` name one file, however spelled (a name, an absolute
/// path, a link).
async fn same<V: FsIo>(io: Io<V>, a: &MboxFsPath, b: &MboxFsPath) -> bool {
    if a == b {
        return true;
    }

    let canonical = (
        io.path_canonicalize(a.as_str()).await,
        io.path_canonicalize(b.as_str()).await,
    );
    matches!(canonical, (Ok(a), Ok(b)) if a == b)
}

/// Whether `path` is absolute, as std's paths of the target tell: rooted on
/// Unix; on Windows, a drive and a root (`C:\`), or a UNC, device or
/// verbatim prefix (`\\server\share`, `\\.\`, `\\?\`), either separator
/// leading it.
#[cfg(windows)]
fn is_absolute(path: &str) -> bool {
    match path.as_bytes() {
        [a, b, ..] if is_separator(*a) && is_separator(*b) => true,
        [drive, b':', root, ..] => drive.is_ascii_alphabetic() && is_separator(*root),
        _ => false,
    }
}

/// Whether `path` is absolute, as std's paths of the target tell: rooted on
/// Unix; on Windows, a drive and a root (`C:\`), or a UNC, device or
/// verbatim prefix (`\\server\share`, `\\.\`, `\\?\`), either separator
/// leading it.
#[cfg(not(windows))]
fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

/// Whether a level of the relative `path` is `..`, as std's path
/// components tell: on Windows, after a drive (`C:..`) and between either
/// separator.
#[cfg(windows)]
fn has_parent(path: &str) -> bool {
    let path = match path.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => &path[2..],
        _ => path,
    };

    path.split(|c| c == '/' || c == '\\')
        .any(|level| level == "..")
}

/// Whether a level of the relative `path` is `..`, as std's path
/// components tell: on Windows, after a drive (`C:..`) and between either
/// separator.
#[cfg(not(windows))]
fn has_parent(path: &str) -> bool {
    path.split('/').any(|level| level == "..")
}

/// Whether `byte` separates two levels of a Windows path.
#[cfg(windows)]
fn is_separator(byte: u8) -> bool {
    byte == b'/' || byte == b'\\'
}

/// Whether `path` is a directory, a link to one included.
async fn is_dir<V: FsIo>(io: Io<V>, path: &MboxFsPath) -> bool {
    let meta = io.path_meta(path.as_str()).await;
    meta.is_ok_and(|meta| meta.kind == FsKind::Dir)
}

/// A command failure: under `busy` a lock another process holds, said
/// worth a retry, a file replaced behind it, said worth a retry, or
/// changing on every pass; under `backend` a dotlock the user may not
/// create, naming the key that skips it, any other with its causes.
fn failed(err: MboxClientError) -> PimError {
    let busy = |text| PimError::new(PimErrorCode::Busy, text);
    if err.lock_busy().is_some() {
        return busy(format!("{err}; retry once it is released"));
    }

    if err.mbox_replaced().is_some() {
        return busy(format!("{err}; retry"));
    }

    if err.mbox_changing().is_some() {
        return busy(err.to_string());
    }

    if let Some(path) = err.dotlock_denied() {
        return backend(format!(
            "Cannot create dotlock {path}: permission denied; set `mbox.lock.dotlock = false` \
            to rely on fcntl locks alone"
        ));
    }

    PimError::caused(PimErrorCode::Backend, &err)
}

/// A failure the library gave no cause for, under `backend`.
fn backend(err: impl ToString) -> PimError {
    PimError::new(PimErrorCode::Backend, err)
}

#[cfg(test)]
mod tests {
    use alloc::{string::String, vec::Vec};

    use io_pim::mail::flag::PimFlag;

    use crate::flag::{MboxFlag, MboxKeyword};

    use super::{flag, hit, mbox_flags, refuse_name, strip};

    #[test]
    fn a_read_strips_the_store_fields_folded_lines_included_header_only() {
        let message = b"Status: RO\r\nSubject: hi\r\nX-Keywords: a,\r\n b\r\n\
            Content-Length: 3\r\n\r\nStatus: kept\r\n";
        let stripped = strip(message, false);
        let kept = b"Subject: hi\r\nContent-Length: 3\r\n\r\nStatus: kept\r\n";
        assert_eq!(
            String::from_utf8_lossy(kept),
            String::from_utf8_lossy(&stripped)
        );
        let stripped = strip(message, true);
        let kept = b"Subject: hi\r\n\r\nStatus: kept\r\n";
        assert_eq!(
            String::from_utf8_lossy(kept),
            String::from_utf8_lossy(&stripped)
        );
    }

    #[test]
    fn a_name_no_listing_would_show_is_refused() {
        let refused = |name, thunderbird| match refuse_name(name, thunderbird) {
            Ok(()) => None,
            Err(err) => Some(err.text),
        };
        let empty = String::from("Mbox name must not be empty");
        assert_eq!(Some(empty), refused("", false));
        let escaping = "Invalid mbox name `a/../b`: it must be relative and must not contain `..`";
        assert_eq!(Some(String::from(escaping)), refused("a/../b", false));
        let side = "Invalid mbox name `a/b.lock`: `b.lock` names a hidden file or the side \
            file of another tool, which no listing shows";
        assert_eq!(Some(String::from(side)), refused("a/b.lock", false));
        assert!(refused(".hidden", false).is_some());
        assert_eq!(None, refused("a.sbd/b", false));
        assert!(
            refused("a.sbd/b", true)
                .unwrap()
                .contains("`a.sbd` ends in `.sbd`")
        );
    }

    /// `O` gives no flag, and a keyword holding a comma or a blank is
    /// refused, the file not giving it back.
    #[test]
    fn flags_map_to_status_letters_else_checked_keywords() {
        let flags = ["\\Seen", "\\Deleted", "$Junk"].map(PimFlag::from_raw);
        let Ok(mapped) = mbox_flags(&flags) else {
            panic!("the flags were refused");
        };
        let mapped = Vec::from_iter(mapped.iter().filter_map(flag).map(|flag| flag.raw));
        assert_eq!(vec!["\\Seen", "\\Deleted", "$Junk"], mapped);
        assert!(flag(&MboxFlag::Old).is_none());
        assert!(mbox_flags(&[PimFlag::from_raw("a b")]).is_err());
        assert!(mbox_flags(&[PimFlag::from_raw("a,b")]).is_err());
    }

    /// A search keeps every message without a filter, else the hits of
    /// io-pimdir's matcher, a keyword IANA registers read in its canonical
    /// spelling.
    #[test]
    fn a_search_keeps_the_hits_of_its_filter() {
        use io_pim::mail::search::{PimSearchFilter as Q, PimSearchText};

        let raw = b"From: alice@example.org\r\nSubject: Weekly report\r\n\r\ndesk\r\n";
        let junk = MboxFlag::Keyword(MboxKeyword::new("junk").unwrap());
        let flags = [MboxFlag::Seen, junk];
        let flags = Vec::from_iter(flags.iter().filter_map(flag));
        let word = |text: &str| PimSearchText {
            text: text.into(),
            phrase: false,
            prefix: false,
        };

        assert!(hit(None, raw, &[]));
        assert!(hit(Some(&Q::Body(word("desk"))), raw, &[]));
        assert!(!hit(Some(&Q::Body(word("weekly"))), raw, &[]));
        let read = Q::Flag(PimFlag::from_raw("\\Seen"));
        assert!(hit(Some(&read), raw, &flags));
        assert!(!hit(Some(&read), raw, &[]));
        assert!(hit(Some(&Q::Flag(PimFlag::from_raw("$Junk"))), raw, &flags));
        assert!(!hit(Some(&Q::Flag(PimFlag::from_raw("junk"))), raw, &flags));
    }
}
