//! # Format
//!
//! The four mbox variants and their `From ` quoting rules.
//!
//! Every variant separates messages with a `From_` line (see
//! [`crate::from_line`]). They differ in how a body line starting with
//! `From ` is protected. mboxo and mboxcl prefix it with one `>`, which
//! cannot be undone reliably since `>From ` itself is left alone. mboxrd
//! also quotes every already-quoted `>*From ` line, so unquoting is exact.
//! mboxcl and mboxcl2 add a `Content-Length` header, and mboxcl2 quotes
//! nothing, relying on that header alone.
//!
//! Refs: <https://web.archive.org/web/20160812091518/https://jdebp.eu./FGA/mail-mbox-formats.html>

use core::{error::Error, fmt, str::FromStr};

use alloc::{string::String, vec::Vec};

/// Error returned when parsing an unknown [`MboxFormat`] name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MboxFormatParseError(pub String);

impl fmt::Display for MboxFormatParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let format = &self.0;
        write!(
            f,
            "Unknown mbox format {format}, expected mboxo, mboxrd, mboxcl or mboxcl2"
        )
    }
}

impl Error for MboxFormatParseError {}

/// One of the four mbox variants.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum MboxFormat {
    /// Original format: `From ` lines quoted with one `>`, lossy.
    MboxO,
    /// Reversible quoting of `>*From ` lines, the default for new
    /// messages.
    #[default]
    MboxRd,
    /// mboxo quoting plus a `Content-Length` header.
    MboxCl,
    /// No quoting, a `Content-Length` header delimits the body.
    MboxCl2,
}

impl MboxFormat {
    /// Returns `true` when the variant carries a `Content-Length` header.
    pub fn has_content_length(self) -> bool {
        matches!(self, Self::MboxCl | Self::MboxCl2)
    }

    /// Quotes the lines of `message` that a reader would take for a
    /// `From_` line.
    pub fn escape(self, message: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(message.len() + 16);
        for line in message.split_inclusive(|b| *b == b'\n') {
            if self.needs_quote(line) {
                out.push(b'>');
            }
            out.extend_from_slice(line);
        }
        out
    }

    /// Reverses [`Self::escape`] on a message read from a file.
    pub fn unescape(self, message: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(message.len());
        for line in message.split_inclusive(|b| *b == b'\n') {
            if self.is_quoted(line) {
                out.extend_from_slice(&line[1..]);
            } else {
                out.extend_from_slice(line);
            }
        }
        out
    }

    fn needs_quote(self, line: &[u8]) -> bool {
        match self {
            Self::MboxO | Self::MboxCl => line.starts_with(b"From "),
            Self::MboxRd => strip_quotes(line).starts_with(b"From "),
            Self::MboxCl2 => false,
        }
    }

    fn is_quoted(self, line: &[u8]) -> bool {
        match self {
            Self::MboxO | Self::MboxCl => line.starts_with(b">From "),
            Self::MboxRd => line.starts_with(b">") && strip_quotes(line).starts_with(b"From "),
            Self::MboxCl2 => false,
        }
    }
}

impl fmt::Display for MboxFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MboxO => "mboxo",
            Self::MboxRd => "mboxrd",
            Self::MboxCl => "mboxcl",
            Self::MboxCl2 => "mboxcl2",
        })
    }
}

impl FromStr for MboxFormat {
    type Err = MboxFormatParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "mboxo" => Ok(Self::MboxO),
            "mboxrd" => Ok(Self::MboxRd),
            "mboxcl" => Ok(Self::MboxCl),
            "mboxcl2" => Ok(Self::MboxCl2),
            _ => Err(MboxFormatParseError(s.into())),
        }
    }
}

fn strip_quotes(line: &[u8]) -> &[u8] {
    let quotes = line.iter().take_while(|b| **b == b'>').count();
    &line[quotes..]
}
