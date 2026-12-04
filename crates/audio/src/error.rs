//! Error types for SDAT, SBNK, SWAR, SSEQ, SSAR, and STRM parsing.

use std::fmt;

/// Errors produced when parsing Nintendo DS audio archives or sequences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// Input buffer is shorter than required for a header or record.
    TooShort {
        what: &'static str,
        need: usize,
        got: usize,
    },
    /// Chunk or file magic bytes did not match what was expected.
    BadMagic {
        what: &'static str,
        expected: [u8; 4],
        got: [u8; 4],
    },
    /// Byte order mark in the SDAT/sub-file header was not `0xFEFF`.
    BadBom { got: u16 },
    /// An offset or length points outside the input buffer.
    OutOfBounds {
        what: &'static str,
        offset: usize,
        len: usize,
        total: usize,
    },
    /// Structural or encoding invariant was violated.
    InvalidData { what: &'static str, detail: String },
    /// Requested entry ID does not exist or is null.
    MissingEntry { what: &'static str, id: u32 },
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::TooShort { what, need, got } => {
                write!(f, "{what}: expected at least {need} bytes, got {got}")
            }
            AudioError::BadMagic {
                what,
                expected,
                got,
            } => write!(
                f,
                "{what}: expected magic {:?}, got {:?}",
                String::from_utf8_lossy(expected),
                String::from_utf8_lossy(got)
            ),
            AudioError::BadBom { got } => write!(f, "unexpected byte order mark: 0x{got:04X}"),
            AudioError::OutOfBounds {
                what,
                offset,
                len,
                total,
            } => write!(
                f,
                "{what}: range {offset}..{} out of bounds (len {total})",
                offset.saturating_add(*len)
            ),
            AudioError::InvalidData { what, detail } => write!(f, "{what}: {detail}"),
            AudioError::MissingEntry { what, id } => write!(f, "{what}: missing entry {id}"),
        }
    }
}

impl std::error::Error for AudioError {}
