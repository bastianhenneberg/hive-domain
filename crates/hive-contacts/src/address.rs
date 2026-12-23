//! Mail addresses: one rule for every way an address comes in (mail header, address book,
//! vCard, typed by hand).
//!
//! The canonical form is the key of an address entry and the input of its id. It lowercases
//! (Unicode) and decodes Punycode labels of the domain, nothing else: `+tag` and dots stay,
//! because a wrong merge harms and a missed one only costs a second entry.

use hive_record::text::is_format;

/// Longest local part in bytes (RFC 5321).
const MAX_LOCAL: usize = 64;
/// Longest address in bytes (RFC 5321 path minus the brackets).
const MAX_ADDRESS: usize = 254;
/// Longest domain label in bytes.
const MAX_LABEL: usize = 63;

/// What is wrong with an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    /// Empty after trimming.
    #[error("the address is empty")]
    Empty,
    /// No `@`.
    #[error("the address has no @")]
    NoAt,
    /// More than one `@` (quoted local parts are not supported).
    #[error("the address has more than one @")]
    SeveralAt,
    /// Space or other white space inside.
    #[error("the address contains white space")]
    WhiteSpace,
    /// A control (Cc) or format (Cf) character, e.g. U+202E.
    #[error("the address contains control or format characters")]
    ControlCharacters,
    /// A quoted local part (`"a b"@x`).
    #[error("quoted local parts are not supported")]
    Quoted,
    /// A domain literal (`a@[192.0.2.1]`).
    #[error("domain literals are not supported")]
    DomainLiteral,
    /// Empty local part.
    #[error("the part before @ is empty")]
    EmptyLocal,
    /// Local part longer than 64 bytes (checked after lowercasing).
    #[error("the part before @ is too long")]
    LocalTooLong,
    /// Empty domain or empty label (`a@x..y`).
    #[error("the domain is empty or has an empty label")]
    EmptyLabel,
    /// A domain label longer than 63 bytes.
    #[error("a domain label is too long")]
    LabelTooLong,
    /// An `xn--` label that is not valid Punycode.
    #[error("a domain label is not valid Punycode")]
    BadPunycode,
    /// Longer than 254 bytes (checked after normalizing).
    #[error("the address is too long")]
    TooLong,
}

/// A checked mail address.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address {
    canonical: String,
    display: String,
}

impl Address {
    /// Check and normalize an address as typed or found in a header (without the name and the
    /// angle brackets).
    ///
    /// # Errors
    /// [`AddressError`] for the first rule the address breaks.
    pub fn parse(raw: &str) -> Result<Self, AddressError> {
        let display = raw.trim();
        if display.is_empty() {
            return Err(AddressError::Empty);
        }
        if display.chars().any(|c| c.is_control() || is_format(c)) {
            return Err(AddressError::ControlCharacters);
        }
        if display.chars().any(char::is_whitespace) {
            return Err(AddressError::WhiteSpace);
        }
        if display.starts_with('"') {
            return Err(AddressError::Quoted);
        }
        let (local, domain) = match display.split_once('@') {
            None => return Err(AddressError::NoAt),
            Some((_, d)) if d.contains('@') => return Err(AddressError::SeveralAt),
            Some(parts) => parts,
        };
        if local.is_empty() {
            return Err(AddressError::EmptyLocal);
        }
        if domain.starts_with('[') {
            return Err(AddressError::DomainLiteral);
        }
        let local = local.to_lowercase();
        if local.len() > MAX_LOCAL {
            return Err(AddressError::LocalTooLong);
        }
        let domain = normalize_domain(domain)?;
        let canonical = format!("{local}@{domain}");
        if canonical.len() > MAX_ADDRESS {
            return Err(AddressError::TooLong);
        }
        Ok(Self {
            canonical,
            display: display.to_owned(),
        })
    }

    /// The canonical form: key of the address entry and input of its id.
    #[must_use]
    pub fn canonical(&self) -> &str {
        &self.canonical
    }

    /// As first seen (trimmed), for display.
    #[must_use]
    pub fn display(&self) -> &str {
        &self.display
    }

    /// The part before `@`, canonical.
    #[must_use]
    pub fn local(&self) -> &str {
        self.canonical
            .split_once('@')
            .map_or(self.canonical.as_str(), |(l, _)| l)
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display)
    }
}

fn normalize_domain(domain: &str) -> Result<String, AddressError> {
    let domain = domain.strip_suffix('.').unwrap_or(domain);
    if domain.is_empty() {
        return Err(AddressError::EmptyLabel);
    }
    let mut out = String::with_capacity(domain.len());
    for (i, label) in domain.split('.').enumerate() {
        if label.is_empty() {
            return Err(AddressError::EmptyLabel);
        }
        if label.len() > MAX_LABEL {
            return Err(AddressError::LabelTooLong);
        }
        if i > 0 {
            out.push('.');
        }
        let lower = label.to_lowercase();
        match lower.strip_prefix("xn--") {
            Some(code) => out.push_str(&punycode_decode(code).ok_or(AddressError::BadPunycode)?),
            None => out.push_str(&lower),
        }
    }
    Ok(out)
}

// RFC 3492, section 5 and 6.2.
const BASE: u32 = 36;
const T_MIN: u32 = 1;
const T_MAX: u32 = 26;
const SKEW: u32 = 38;
const DAMP: u32 = 700;
const INITIAL_BIAS: u32 = 72;
const INITIAL_N: u32 = 128;

fn adapt(delta: u32, points: u32, first: bool) -> u32 {
    let mut delta = if first { delta / DAMP } else { delta / 2 };
    delta += delta / points;
    let mut k = 0;
    while delta > ((BASE - T_MIN) * T_MAX) / 2 {
        delta /= BASE - T_MIN;
        k += BASE;
    }
    k + (BASE - T_MIN + 1) * delta / (delta + SKEW)
}

fn digit(c: u8) -> Option<u32> {
    match c {
        b'a'..=b'z' => Some(u32::from(c - b'a')),
        b'0'..=b'9' => Some(u32::from(c - b'0') + 26),
        _ => None,
    }
}

/// Decode the part after `xn--` (already lowercase). `None` for anything invalid, including
/// overflow, a result that is plain ASCII only, and control or format characters.
#[expect(
    clippy::many_single_char_names,
    reason = "the names of RFC 3492, section 6.2"
)]
pub(crate) fn punycode_decode(input: &str) -> Option<String> {
    if !input.is_ascii() || input.is_empty() {
        return None;
    }
    let (basic, rest) = match input.rfind('-') {
        Some(p) => (&input[..p], &input[p + 1..]),
        None => ("", input),
    };
    let mut output: Vec<char> = basic.chars().collect();
    let mut n = INITIAL_N;
    let mut i: u32 = 0;
    let mut bias = INITIAL_BIAS;
    let bytes = rest.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let old_i = i;
        let mut w: u32 = 1;
        let mut k = BASE;
        loop {
            let d = digit(*bytes.get(pos)?)?;
            pos += 1;
            i = i.checked_add(d.checked_mul(w)?)?;
            let t = if k <= bias {
                T_MIN
            } else if k >= bias + T_MAX {
                T_MAX
            } else {
                k - bias
            };
            if d < t {
                break;
            }
            w = w.checked_mul(BASE - t)?;
            k += BASE;
        }
        let len = u32::try_from(output.len()).ok()? + 1;
        bias = adapt(i - old_i, len, old_i == 0);
        n = n.checked_add(i / len)?;
        i %= len;
        let c = char::from_u32(n)?;
        output.insert(usize::try_from(i).ok()?, c);
        i += 1;
    }
    if output.iter().all(char::is_ascii) || output.iter().any(|c| c.is_control() || is_format(*c)) {
        return None;
    }
    Some(output.into_iter().collect::<String>().to_lowercase())
}
