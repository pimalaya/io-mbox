//! # Flags
//!
//! Message flags and the headers carrying them inside an mbox.
//!
//! mbox has no out-of-band metadata, so flags live in the message
//! headers. [`MboxFlags`] reads and writes the c-client convention shared
//! by UW-IMAP, Dovecot, mutt and meli: `Status` holds `R` (seen) and `O`
//! (old, no longer recent), `X-Status` holds `A` (answered), `F`
//! (flagged), `T` (draft) and `D` (deleted), and `X-Keywords` holds the
//! custom keywords. A message carrying none of those falls back to
//! Thunderbird's `X-Mozilla-Status` bitfield and `X-Mozilla-Keys`. Neither
//! is added, but a flag write sets the read, replied, marked and expunged
//! bits of an `X-Mozilla-Status` the message carries, so Thunderbird
//! reads the flags Himalaya wrote.
//!
//! [`crate::scan`] records where the three written fields sit in each
//! message, so [`crate::entry::update`] can swap them without parsing the
//! message again.
//!
//! Refs: <https://doc.dovecot.org/admin_manual/mailbox_formats/mbox/>

use core::{error::Error, fmt};

use alloc::{collections::BTreeSet, string::String, vec::Vec};

use crate::header;

/// Header fields [`MboxFlags::to_header`] writes, lowercase.
pub(crate) const FLAG_FIELDS: [&str; 3] = ["status", "x-status", "x-keywords"];

/// The `X-Mozilla-Status` bits standing for flags: read, replied, marked
/// and expunged.
pub(crate) const MOZILLA_FLAGS: [(u16, MboxFlag); 4] = [
    (0x0001, MboxFlag::Seen),
    (0x0002, MboxFlag::Answered),
    (0x0004, MboxFlag::Flagged),
    (0x0008, MboxFlag::Deleted),
];

/// Longest [`MboxKeyword`], in bytes.
///
/// Refs: <https://datatracker.ietf.org/doc/html/rfc8621#section-4.1.1>
const KEYWORD_CAP: usize = 255;

/// Why a string is no [`MboxKeyword`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MboxKeywordError {
    /// The keyword is empty.
    Empty,
    /// The keyword is longer than 255 bytes, its length given.
    TooLong(usize),
    /// The keyword holds a whitespace, a comma or a control character,
    /// which an `X-Keywords` field would not give back.
    Unwritable(String),
}

impl fmt::Display for MboxKeywordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("Mbox keyword is empty"),
            Self::TooLong(n) => write!(f, "Mbox keyword of {n} bytes is longer than 255 bytes"),
            Self::Unwritable(keyword) => write!(
                f,
                "Mbox keyword {keyword:?} holds a whitespace, a comma or a control character"
            ),
        }
    }
}

impl Error for MboxKeywordError {}

/// One flag of an mbox message.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MboxFlag {
    /// `Status: R`, the message was read.
    Seen,
    /// `Status: O`, a client saw the message arrive, so it is no longer
    /// recent.
    Old,
    /// `X-Status: A`, the message was replied to.
    Answered,
    /// `X-Status: F`, the message is flagged for attention.
    Flagged,
    /// `X-Status: T`, the message is a draft.
    Draft,
    /// `X-Status: D`, the message is marked for deletion.
    Deleted,
    /// A custom keyword from `X-Keywords`.
    Keyword(MboxKeyword),
}

impl fmt::Display for MboxFlag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Seen => f.write_str("seen"),
            Self::Old => f.write_str("old"),
            Self::Answered => f.write_str("answered"),
            Self::Flagged => f.write_str("flagged"),
            Self::Draft => f.write_str("draft"),
            Self::Deleted => f.write_str("deleted"),
            Self::Keyword(keyword) => f.write_str(keyword.as_str()),
        }
    }
}

/// A custom keyword, checked to read back as written from `X-Keywords`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct MboxKeyword(String);

impl MboxKeyword {
    /// Checks `keyword`: not empty, 255 bytes at most, no whitespace at
    /// either end, and no ASCII whitespace, comma or control character.
    pub fn new(keyword: impl Into<String>) -> Result<Self, MboxKeywordError> {
        let keyword = keyword.into();

        if keyword.is_empty() {
            return Err(MboxKeywordError::Empty);
        }

        if keyword.len() > KEYWORD_CAP {
            return Err(MboxKeywordError::TooLong(keyword.len()));
        }

        let splits = |c: char| c == ',' || c.is_ascii_whitespace() || c.is_control();
        if keyword.trim() != keyword || keyword.contains(splits) {
            return Err(MboxKeywordError::Unwritable(keyword));
        }

        Ok(Self(keyword))
    }

    /// Returns the keyword as a `&str`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for MboxKeyword {
    type Error = MboxKeywordError;

    fn try_from(keyword: String) -> Result<Self, Self::Error> {
        Self::new(keyword)
    }
}

impl fmt::Display for MboxKeyword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The flag set of an mbox message.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MboxFlags(pub BTreeSet<MboxFlag>);

impl MboxFlags {
    /// Returns `true` when `flag` is set.
    pub fn contains(&self, flag: &MboxFlag) -> bool {
        self.0.contains(flag)
    }

    /// Sets `flag`, returning `true` when it was not set.
    pub fn insert(&mut self, flag: MboxFlag) -> bool {
        self.0.insert(flag)
    }

    /// Clears `flag`, returning `true` when it was set.
    pub fn remove(&mut self, flag: &MboxFlag) -> bool {
        self.0.remove(flag)
    }

    /// Returns `true` when no flag is set.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterates over the flags, sorted.
    pub fn iter(&self) -> impl Iterator<Item = &MboxFlag> {
        self.0.iter()
    }

    /// Reads the flags carried by a header block.
    ///
    /// The c-client fields win when any of them is present. Otherwise the
    /// Thunderbird fields are read, so a mailbox Thunderbird wrote shows
    /// its read and flagged states.
    pub fn from_header(block: &[u8]) -> Self {
        let mut flags = Self::default();
        let mut c_client = false;
        let mut mozilla = None;
        let mut mozilla_keys = None;

        for (name, value) in header::fields(block) {
            let name = String::from_utf8_lossy(name).to_ascii_lowercase();
            match name.as_str() {
                "status" => {
                    c_client = true;
                    for b in value {
                        match b {
                            b'R' => flags.insert(MboxFlag::Seen),
                            b'O' => flags.insert(MboxFlag::Old),
                            _ => false,
                        };
                    }
                }
                "x-status" => {
                    c_client = true;
                    for b in value {
                        match b {
                            b'A' => flags.insert(MboxFlag::Answered),
                            b'F' => flags.insert(MboxFlag::Flagged),
                            b'T' => flags.insert(MboxFlag::Draft),
                            b'D' => flags.insert(MboxFlag::Deleted),
                            _ => false,
                        };
                    }
                }
                "x-keywords" => {
                    c_client = true;
                    flags.insert_keywords(&value);
                }
                "x-mozilla-status" => {
                    let hex = String::from_utf8_lossy(&value);
                    mozilla = u16::from_str_radix(hex.trim(), 16).ok();
                }
                "x-mozilla-keys" => mozilla_keys = Some(value),
                _ => {}
            }
        }

        if c_client {
            return flags;
        }

        if let Some(bits) = mozilla {
            for (bit, flag) in MOZILLA_FLAGS {
                if bits & bit != 0 {
                    flags.insert(flag);
                }
            }
        }

        if let Some(keys) = mozilla_keys {
            flags.insert_keywords(&keys);
        }

        flags
    }

    /// Renders the flag fields to insert into a header block, each line
    /// ended with CRLF when `crlf` is set. An empty set renders nothing.
    pub fn to_header(&self, crlf: bool) -> Vec<u8> {
        let eol: &[u8] = if crlf { b"\r\n" } else { b"\n" };
        let mut out = Vec::new();

        let mut status = String::new();
        let mut x_status = String::new();
        let mut keywords = Vec::new();
        for flag in self.iter() {
            match flag {
                MboxFlag::Seen => status.push('R'),
                MboxFlag::Old => status.push('O'),
                MboxFlag::Answered => x_status.push('A'),
                MboxFlag::Flagged => x_status.push('F'),
                MboxFlag::Draft => x_status.push('T'),
                MboxFlag::Deleted => x_status.push('D'),
                MboxFlag::Keyword(keyword) => keywords.push(keyword.as_str()),
            }
        }

        for (name, value) in [
            ("Status", status),
            ("X-Status", x_status),
            ("X-Keywords", keywords.join(" ")),
        ] {
            if !value.is_empty() {
                out.extend_from_slice(name.as_bytes());
                out.extend_from_slice(b": ");
                out.extend_from_slice(value.as_bytes());
                out.extend_from_slice(eol);
            }
        }

        out
    }

    /// Renders Thunderbird's `X-Mozilla-Keys` field from the keywords of
    /// this set, as a flag write keeps it in step with `X-Keywords`.
    pub fn to_mozilla_keys(&self, crlf: bool) -> Vec<u8> {
        let mut out = b"X-Mozilla-Keys:".to_vec();
        for flag in self.iter() {
            if let MboxFlag::Keyword(keyword) = flag {
                out.push(b' ');
                out.extend_from_slice(keyword.as_str().as_bytes());
            }
        }
        out.extend_from_slice(if crlf { b"\r\n" } else { b"\n" });
        out
    }

    /// The `X-Mozilla-Status` bits of `bits` with the flag ones set from
    /// this set, the others kept.
    pub fn to_mozilla(&self, bits: u16) -> u16 {
        MOZILLA_FLAGS.iter().fold(bits, |bits, (bit, flag)| {
            if self.contains(flag) {
                bits | bit
            } else {
                bits & !bit
            }
        })
    }

    fn insert_keywords(&mut self, value: &[u8]) {
        let value = String::from_utf8_lossy(value);
        for keyword in value.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
            if let Ok(keyword) = MboxKeyword::new(keyword) {
                self.insert(MboxFlag::Keyword(keyword));
            }
        }
    }
}

impl FromIterator<MboxFlag> for MboxFlags {
    fn from_iter<T: IntoIterator<Item = MboxFlag>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl Extend<MboxFlag> for MboxFlags {
    fn extend<T: IntoIterator<Item = MboxFlag>>(&mut self, iter: T) {
        self.0.extend(iter)
    }
}

impl From<MboxKeyword> for String {
    fn from(keyword: MboxKeyword) -> Self {
        keyword.0
    }
}
