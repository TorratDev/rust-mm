//! Bounds-checked little-endian readers and SSEQ VLQ cursor.
//!
//! All helpers return `Result<_, AudioError>` and never panic on untrusted input.

use crate::error::AudioError;

/// Returns a sub-slice `offset..offset + len` with overflow and bounds checks.
pub fn slice_at<'a>(
    data: &'a [u8],
    offset: usize,
    len: usize,
    what: &'static str,
) -> Result<&'a [u8], AudioError> {
    let end = offset.checked_add(len).ok_or(AudioError::OutOfBounds {
        what,
        offset,
        len,
        total: data.len(),
    })?;
    data.get(offset..end).ok_or(AudioError::OutOfBounds {
        what,
        offset,
        len,
        total: data.len(),
    })
}

/// Checks that `data` starts with `expected` magic at `offset`.
pub fn check_magic(
    data: &[u8],
    offset: usize,
    expected: [u8; 4],
    what: &'static str,
) -> Result<(), AudioError> {
    let bytes = slice_at(data, offset, 4, what)?;
    let got: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if got != expected {
        return Err(AudioError::BadMagic {
            what,
            expected,
            got,
        });
    }
    Ok(())
}

pub fn u8_at(data: &[u8], offset: usize, what: &'static str) -> Result<u8, AudioError> {
    data.get(offset).copied().ok_or(AudioError::OutOfBounds {
        what,
        offset,
        len: 1,
        total: data.len(),
    })
}

pub fn i8_at(data: &[u8], offset: usize, what: &'static str) -> Result<i8, AudioError> {
    u8_at(data, offset, what).map(|v| v as i8)
}

pub fn u16_at(data: &[u8], offset: usize, what: &'static str) -> Result<u16, AudioError> {
    let b = slice_at(data, offset, 2, what)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

pub fn i16_at(data: &[u8], offset: usize, what: &'static str) -> Result<i16, AudioError> {
    let b = slice_at(data, offset, 2, what)?;
    Ok(i16::from_le_bytes([b[0], b[1]]))
}

pub fn u24_at(data: &[u8], offset: usize, what: &'static str) -> Result<u32, AudioError> {
    let b = slice_at(data, offset, 3, what)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], 0]))
}

pub fn u32_at(data: &[u8], offset: usize, what: &'static str) -> Result<u32, AudioError> {
    let b = slice_at(data, offset, 4, what)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Reads a NUL-terminated ASCII/UTF-8 string starting at `offset` (up to `max_len` bytes).
pub fn cstr_at(
    data: &[u8],
    offset: usize,
    max_len: usize,
    what: &'static str,
) -> Result<String, AudioError> {
    if offset >= data.len() {
        return Err(AudioError::OutOfBounds {
            what,
            offset,
            len: 1,
            total: data.len(),
        });
    }
    let avail = data.len() - offset;
    let limit = avail.min(max_len);
    let tail = &data[offset..offset + limit];
    let end = tail.iter().position(|&b| b == 0).unwrap_or(limit);
    Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
}

/// Cursor over a byte slice for sequential decoding (SSEQ/SSAR bytecode).
#[derive(Debug, Clone, Copy)]
pub struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn set_pos(&mut self, pos: usize) -> bool {
        if pos <= self.data.len() {
            self.pos = pos;
            true
        } else {
            false
        }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn read_u8(&mut self) -> Option<u8> {
        let v = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }

    pub fn read_i8(&mut self) -> Option<i8> {
        self.read_u8().map(|v| v as i8)
    }

    pub fn read_u16(&mut self) -> Option<u16> {
        let end = self.pos.checked_add(2)?;
        let b = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read_i16(&mut self) -> Option<i16> {
        let end = self.pos.checked_add(2)?;
        let b = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(i16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read_u24(&mut self) -> Option<u32> {
        let end = self.pos.checked_add(3)?;
        let b = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(u32::from_le_bytes([b[0], b[1], b[2], 0]))
    }

    /// Reads an SSEQ variable-length quantity (7 bits per byte, big-endian, max 4 bytes).
    pub fn read_vlq(&mut self) -> Option<u32> {
        let mut val: u32 = 0;
        for _ in 0..4 {
            let b = self.read_u8()?;
            val = (val << 7) | u32::from(b & 0x7F);
            if b & 0x80 == 0 {
                return Some(val);
            }
        }
        None
    }
}
