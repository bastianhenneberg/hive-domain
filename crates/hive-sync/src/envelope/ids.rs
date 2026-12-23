//! Identifiers. Created on the device (`UUIDv7`, time-ordered) so uploads are idempotent.
//!
//! Same shape as `wabe-core/src/ids.rs`, but without reading the clock: the caller passes the
//! time and the random bytes. A caller that may read the clock can pass `Uuid::now_v7()` through
//! `From<Uuid>`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! uuid_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// A new time-ordered id (`UUIDv7`) from the given time and ten random bytes.
            /// Times before 1970 count as 1970.
            #[must_use]
            pub fn new(at: jiff::Timestamp, random: [u8; 10]) -> Self {
                let millis = u64::try_from(at.as_millisecond()).unwrap_or(0);
                Self(uuid::Builder::from_unix_timestamp_millis(millis, &random).into_uuid())
            }

            /// The raw UUID.
            #[must_use]
            pub fn uuid(self) -> Uuid {
                self.0
            }
        }

        impl From<Uuid> for $name {
            fn from(u: Uuid) -> Self {
                Self(u)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }
    };
}

uuid_id!(
    /// A record (task, list, event …). Equal to the iCalendar `UID`. Never reused.
    DocumentId
);
uuid_id!(
    /// One bundle sent from a device to the relay.
    BundleId
);
