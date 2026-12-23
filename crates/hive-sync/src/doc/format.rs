//! Which change formats this version reads.

use super::FORMAT;

const LIBRARY: &str = "automerge-";

/// What a format name means to this version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// Written by this Automerge or an older one.
    Readable,
    /// Written by a newer Automerge: the data is ours, only this version is too old for it.
    Newer,
    /// Not Automerge: records of another participant in the space (e.g. `wabe-record-1`).
    Foreign,
}

/// Decided by the name alone, so nothing has to be opened first (another participant may seal in
/// its own way). A patch release keeps the format (`0.13.1` reads as `0.13.0`); a higher major or
/// minor does not. An Automerge name whose version cannot be read counts as newer: holding it
/// back loses nothing, skipping it would.
pub(crate) fn origin(format: &str) -> Origin {
    let Some(version) = format.strip_prefix(LIBRARY) else {
        return Origin::Foreign;
    };
    match (
        release(version),
        FORMAT.strip_prefix(LIBRARY).and_then(release),
    ) {
        (Some(theirs), Some(ours)) if theirs <= ours => Origin::Readable,
        _ => Origin::Newer,
    }
}

/// Major and minor of `major.minor.patch`.
fn release(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    parts.next()?;
    Some((major, minor))
}

#[cfg(test)]
mod tests {
    use super::{Origin, origin};
    use crate::doc::FORMAT;

    #[test]
    fn the_name_decides_who_reads_it() {
        for (format, expected) in [
            (FORMAT, Origin::Readable),
            ("automerge-0.12.0", Origin::Readable),
            ("automerge-0.9.7", Origin::Readable),
            ("automerge-0.13.9", Origin::Readable),
            ("automerge-0.14.0", Origin::Newer),
            ("automerge-0.100.0", Origin::Newer),
            ("automerge-1.0.0", Origin::Newer),
            ("automerge-0.14.0-rc.1", Origin::Newer),
            ("automerge-next", Origin::Newer),
            ("automerge-", Origin::Newer),
            ("wabe-record-1", Origin::Foreign),
            ("automerge", Origin::Foreign),
            ("", Origin::Foreign),
        ] {
            assert_eq!(origin(format), expected, "{format:?}");
        }
    }
}
