//! Names people and packages give to types, fields, entries, stages and factors.

use std::fmt;
use std::str::FromStr;

/// Most characters of a [`Key`].
const KEY_MAX: usize = 40;
/// What the keys people make start with. No key of this package ever does.
const OWN_PREFIX: &str = "x_";

/// A name that is part of field names (`data/<type>/<field>`): `a-z`, `0-9` and `_`, the
/// underscore only single and inside, at most 40 characters.
///
/// Keys a person makes start with `x_`, so that a later version of this package can add its own
/// ones without meeting them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(String);

/// The text is not a valid [`Key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a key is 1 to 40 characters of a-z, 0-9 and single underscores inside")]
pub struct InvalidKey;

impl Key {
    /// Check a key.
    ///
    /// # Errors
    /// [`InvalidKey`].
    pub fn new(key: &str) -> Result<Self, InvalidKey> {
        let valid = key.len() <= KEY_MAX
            && key.split('_').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
        if valid {
            Ok(Self(key.to_owned()))
        } else {
            Err(InvalidKey)
        }
    }

    /// A key of this package, known to be valid (a test checks each).
    pub(crate) fn fixed(key: &'static str) -> Self {
        Self(key.to_owned())
    }

    /// The key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether a person made it (`x_…`).
    #[must_use]
    pub fn is_own(&self) -> bool {
        self.0.starts_with(OWN_PREFIX)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Key {
    type Err = InvalidKey;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}
