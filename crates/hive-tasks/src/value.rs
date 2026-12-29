//! Values of a type's own fields. A document holds no fractions and no lists, so numbers and
//! amounts are text in one fixed form: every device writes the same bytes for the same value.

use std::fmt;
use std::str::FromStr;

use hive_record::text::check_line;
use hive_sync::doc::Value;
use hive_time::TimeValue;

use crate::{Key, Origin};

/// Most characters of a text field.
pub(crate) const TEXT_MAX: usize = 500;
/// Most digits of a number.
const DIGITS_MAX: usize = 30;

/// What a field holds. Fixed once the field exists: a change would give stored values another
/// meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldKind {
    /// One line of text.
    Text,
    /// A number, exact ([`Decimal`]).
    Number,
    /// Yes or no.
    YesNo,
    /// A date, with or without a time.
    Date,
    /// A duration in seconds.
    Duration,
    /// One entry of a list.
    Choice,
    /// Money in the smallest unit of its currency.
    Amount,
    /// A reference to something else, as a URI.
    Reference,
    /// A kind of a newer app: shown, not written.
    Unknown(String),
}

impl FieldKind {
    const KNOWN: [Self; 8] = [
        Self::Text,
        Self::Number,
        Self::YesNo,
        Self::Date,
        Self::Duration,
        Self::Choice,
        Self::Amount,
        Self::Reference,
    ];

    /// The stored key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::YesNo => "yes_no",
            Self::Date => "date",
            Self::Duration => "duration",
            Self::Choice => "choice",
            Self::Amount => "amount",
            Self::Reference => "reference",
            Self::Unknown(key) => key,
        }
    }

    /// From a stored key.
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        Self::KNOWN
            .into_iter()
            .find(|k| k.as_str() == key)
            .unwrap_or_else(|| Self::Unknown(key.to_owned()))
    }

    /// Whether this version knows it, and so may write values of it.
    #[must_use]
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
}

/// Why a text is no field value.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ValueError {
    /// Empty, too long, or with control or format characters.
    #[error("a text is one line of 1 to 500 characters without control or format characters")]
    Text,
    /// Not a number in the plain form `-12.5`, or more than 30 digits.
    #[error("a number is written like -12.5, with at most 30 digits")]
    Number,
    /// Not three capital letters.
    #[error("a currency is three capital letters")]
    Currency,
    /// The date cannot be stored.
    #[error(transparent)]
    Date(#[from] hive_time::TimeError),
    /// A duration below zero.
    #[error("a duration is not negative")]
    Duration,
}

/// An exact decimal number in its one written form: no `+`, no needless zeros, `0` for zero.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Decimal(String);

impl Decimal {
    /// The number.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Decimal {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (sign, digits) = s.strip_prefix('-').map_or(("", s), |rest| ("-", rest));
        let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
        let valid = |d: &str| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit());
        if !valid(whole) || !valid(part) {
            return Err(ValueError::Number);
        }
        let whole = whole.trim_start_matches('0');
        let part = part.trim_end_matches('0');
        if whole.len() + part.len() > DIGITS_MAX {
            return Err(ValueError::Number);
        }
        let whole = if whole.is_empty() { "0" } else { whole };
        Ok(Self(match (whole, part) {
            ("0", "") => "0".to_owned(),
            (_, "") => format!("{sign}{whole}"),
            _ => format!("{sign}{whole}.{part}"),
        }))
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A currency code (ISO 4217): three capital letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Currency([u8; 3]);

impl FromStr for Currency {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        <[u8; 3]>::try_from(s.as_bytes())
            .ok()
            .filter(|code| code.iter().all(u8::is_ascii_uppercase))
            .map(Self)
            .ok_or(ValueError::Currency)
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|b| write!(f, "{}", char::from(*b)))
    }
}

/// A value of a type's own field.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldValue {
    /// Text.
    Text(String),
    /// Number.
    Number(Decimal),
    /// Yes or no.
    YesNo(bool),
    /// Date.
    Date(TimeValue),
    /// Duration in seconds.
    Duration(i64),
    /// The key of the list entry.
    Choice(Key),
    /// Money. Amount and currency are one value, so that two devices cannot make 100 USD of
    /// 100 EUR together.
    Amount {
        /// In the smallest unit (cents).
        minor: i64,
        /// The currency.
        currency: Currency,
    },
    /// A reference. **Never open an [`Origin::Other`]**.
    Reference(Origin),
}

impl FieldValue {
    /// The kind of field it fits.
    #[must_use]
    pub fn kind(&self) -> FieldKind {
        match self {
            Self::Text(_) => FieldKind::Text,
            Self::Number(_) => FieldKind::Number,
            Self::YesNo(_) => FieldKind::YesNo,
            Self::Date(_) => FieldKind::Date,
            Self::Duration(_) => FieldKind::Duration,
            Self::Choice(_) => FieldKind::Choice,
            Self::Amount { .. } => FieldKind::Amount,
            Self::Reference(_) => FieldKind::Reference,
        }
    }

    /// Read a stored value as `kind`; `None` when it has another form.
    #[must_use]
    pub fn read(kind: &FieldKind, value: &Value) -> Option<Self> {
        let read = match (kind, value) {
            (FieldKind::Text, Value::Str(s)) => Self::Text(s.clone()),
            (FieldKind::Number, Value::Str(s)) => Self::Number(s.parse().ok()?),
            (FieldKind::YesNo, Value::Bool(b)) => Self::YesNo(*b),
            (FieldKind::Date, Value::Str(s)) => Self::Date(s.parse().ok()?),
            (FieldKind::Duration, Value::Int(seconds)) => Self::Duration(*seconds),
            (FieldKind::Choice, Value::Str(s)) => Self::Choice(s.parse().ok()?),
            (FieldKind::Amount, Value::Str(s)) => {
                let (minor, currency) = s.split_once(' ')?;
                Self::Amount {
                    minor: minor.parse().ok()?,
                    currency: currency.parse().ok()?,
                }
            }
            (FieldKind::Reference, Value::Str(s)) => Self::Reference(Origin::from_uri(s).ok()?),
            _ => return None,
        };
        read.check().is_ok().then_some(read)
    }

    /// The stored form.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Text(s) => Value::Str(s.clone()),
            Self::Number(n) => Value::Str(n.to_string()),
            Self::YesNo(b) => Value::Bool(*b),
            Self::Date(d) => Value::Str(d.to_string()),
            Self::Duration(seconds) => Value::Int(*seconds),
            Self::Choice(key) => Value::Str(key.to_string()),
            Self::Amount { minor, currency } => Value::Str(format!("{minor} {currency}")),
            Self::Reference(origin) => Value::Str(origin.uri()),
        }
    }

    /// Whether it can be stored and read back.
    ///
    /// # Errors
    /// [`ValueError`].
    pub fn check(&self) -> Result<(), ValueError> {
        match self {
            Self::Text(s) if s.is_empty() || check_line(s, TEXT_MAX).is_err() => {
                Err(ValueError::Text)
            }
            Self::Date(d) => Ok(d.check()?),
            Self::Duration(seconds) if *seconds < 0 => Err(ValueError::Duration),
            _ => Ok(()),
        }
    }
}
