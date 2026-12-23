//! Sealing per space. Without end-to-end encryption it does nothing.

use super::types::Space;

/// Sealed bytes could not be opened.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot open sealed change")]
pub struct SealError;

/// Seal and open change bytes per space. The relay never calls it.
pub trait Seal {
    /// Seal plain bytes for the given space.
    fn seal(&self, space: &Space, plain: &[u8]) -> Vec<u8>;
    /// Open sealed bytes.
    ///
    /// # Errors
    /// [`SealError`] when the bytes were not sealed for this space or are damaged.
    fn open(&self, space: &Space, sealed: &[u8]) -> Result<Vec<u8>, SealError>;
}

/// The default: bytes pass unchanged.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoSeal;

impl Seal for NoSeal {
    fn seal(&self, _space: &Space, plain: &[u8]) -> Vec<u8> {
        plain.to_vec()
    }

    fn open(&self, _space: &Space, sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        Ok(sealed.to_vec())
    }
}
