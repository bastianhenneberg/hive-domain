//! Where a task came from: a reference the app can follow back, e.g. to a mail.

use std::fmt::Write as _;

use hive_record::text::{TextProblem, check_line};

/// Longest Message-ID in bytes: a header line cannot be longer (RFC 5322, 2.1.1).
const MESSAGE_ID_MAX: usize = 998;
/// Longest URI in bytes: the longest Message-ID with every byte encoded, after `mid:`.
const URI_MAX: usize = 4 + 3 * MESSAGE_ID_MAX;

const FINGERPRINT_SCHEME: &str = "mail-sha256";
const UNLINKED: &str = "mail-unlinked:unknown";
/// Stands for a mail whatever comes after it, also what this version does not write.
pub(crate) const UNLINKED_SCHEME: &str = "mail-unlinked";

/// Why a text is no origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OriginError {
    /// Nothing in it.
    #[error("empty")]
    Empty,
    /// Longer than any real one.
    #[error("too long")]
    TooLong,
    /// Spaces, control or format characters, angle brackets, or broken percent-encoding.
    #[error("contains characters that are not allowed")]
    Characters,
    /// Not of the form `scheme:rest`.
    #[error("not a URI")]
    NotAUri,
    /// Not 64 lower-case hexadecimal digits.
    #[error("not a SHA-256 fingerprint")]
    Fingerprint,
}

/// Where a task came from. Stored as a URI in the field `origin`.
///
/// It may have been written by another device, by a newer app or by an import, so its form and
/// length are checked on reading too. Only a mail may be opened, by looking it up.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Origin {
    /// A mail, stored as `mid:<Message-ID>` (RFC 2392). Look it up among the person's mails.
    Mail(MessageId),
    /// A mail without a Message-ID, stored as `mail-sha256:<fingerprint>`.
    MailFingerprint(MailFingerprint),
    /// A mail nobody can look up again, stored as `mail-unlinked:unknown`: it has no Message-ID
    /// and its source was not at hand.
    MailUnlinked,
    /// A kind this version does not know. Keep it, but **never open it**: see [`OriginUri`].
    Other(OriginUri),
}

impl Origin {
    /// Read the stored form.
    ///
    /// # Errors
    /// [`OriginError`] when it is no URI, too long, or a `mid:` without a valid Message-ID.
    pub fn from_uri(uri: &str) -> Result<Self, OriginError> {
        if uri.len() > URI_MAX {
            return Err(OriginError::TooLong);
        }
        let (scheme, rest) = uri.split_once(':').ok_or(OriginError::NotAUri)?;
        // `mid:<Message-ID>/<Content-ID>` names a part of a mail, not the mail.
        if scheme.eq_ignore_ascii_case("mid") && !rest.contains('/') {
            return Ok(Self::Mail(MessageId::new(&decode(rest)?)?));
        }
        if scheme.eq_ignore_ascii_case(FINGERPRINT_SCHEME) {
            return MailFingerprint::new(rest).map(Self::MailFingerprint);
        }
        if uri.eq_ignore_ascii_case(UNLINKED) {
            return Ok(Self::MailUnlinked);
        }
        OriginUri::new(uri).map(Self::Other)
    }

    /// The stored form: a URI.
    #[must_use]
    pub fn uri(&self) -> String {
        match self {
            Self::Mail(id) => format!("mid:{}", encode(id.as_str())),
            Self::MailFingerprint(print) => format!("{FINGERPRINT_SCHEME}:{}", print.as_str()),
            Self::MailUnlinked => UNLINKED.to_owned(),
            Self::Other(uri) => uri.0.clone(),
        }
    }
}

/// The Message-ID of a mail, without angle brackets.
///
/// Its sender chose it: it is foreign text, like the subject. An `@` is not required, because
/// mails without one exist and must be linkable as well.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MessageId(String);

impl MessageId {
    /// From the header's value, with or without angle brackets and spaces around them.
    ///
    /// # Errors
    /// [`OriginError`] when it is empty, longer than 998 bytes, or contains spaces, control or
    /// format characters or angle brackets.
    pub fn new(id: &str) -> Result<Self, OriginError> {
        let id = id.trim();
        let id = id
            .strip_prefix('<')
            .and_then(|id| id.strip_suffix('>'))
            .unwrap_or(id);
        if id.is_empty() {
            return Err(OriginError::Empty);
        }
        if id.len() > MESSAGE_ID_MAX {
            return Err(OriginError::TooLong);
        }
        check_line(id, MESSAGE_ID_MAX).map_err(|p| match p {
            TextProblem::Control => OriginError::Characters,
            TextProblem::TooLong => OriginError::TooLong,
        })?;
        if id.contains(|c: char| c.is_whitespace() || matches!(c, '<' | '>')) {
            return Err(OriginError::Characters);
        }
        Ok(Self(id.to_owned()))
    }

    /// The Message-ID without angle brackets.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The SHA-256 of a mail's source as it was received, as 64 lower-case hexadecimal digits: names
/// a mail that has no Message-ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MailFingerprint(String);

impl MailFingerprint {
    /// Check a fingerprint.
    ///
    /// # Errors
    /// [`OriginError::Fingerprint`].
    pub fn new(hex: &str) -> Result<Self, OriginError> {
        if hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(Self(hex.to_owned()))
        } else {
            Err(OriginError::Fingerprint)
        }
    }

    /// The digits.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The URI of an origin this version does not know.
///
/// **Never open it or make it a link.** Another device or an imported file may have written it,
/// and it can be anything: `javascript:…`, `file:///…`. It is kept only so that nothing is
/// lost. There is no way to make one but [`Origin::from_uri`], and nothing in this crate
/// follows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OriginUri(String);

impl OriginUri {
    /// The length was checked before.
    fn new(uri: &str) -> Result<Self, OriginError> {
        let (scheme, rest) = uri.split_once(':').ok_or(OriginError::NotAUri)?;
        let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        if !valid || rest.is_empty() {
            return Err(OriginError::NotAUri);
        }
        if !rest.bytes().all(|b| b.is_ascii_graphic()) || rest.contains(['<', '>', '"']) {
            return Err(OriginError::Characters);
        }
        Ok(Self(uri.to_owned()))
    }

    /// The URI, to show or compare it, not to open it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Percent-encode all but the characters that mean nothing special in a URI or in iCalendar.
fn encode(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for b in id.bytes() {
        match b {
            b'a'..=b'z'
            | b'A'..=b'Z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'@'
            | b'+'
            | b'='
            | b'$' => out.push(char::from(b)),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn decode(text: &str) -> Result<String, OriginError> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let mut digit = || {
            bytes
                .next()
                .and_then(|b| char::from(b).to_digit(16))
                .and_then(|d| u8::try_from(d).ok())
                .ok_or(OriginError::Characters)
        };
        out.push(digit()? * 16 + digit()?);
    }
    String::from_utf8(out).map_err(|_| OriginError::Characters)
}
