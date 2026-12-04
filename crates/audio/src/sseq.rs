//! Nintendo DS `SSEQ` (sequence), `SSAR` (sequence archive), and `STRM` (stream) parsers.

use crate::error::AudioError;
use crate::read::{check_magic, slice_at, u8_at, u16_at, u32_at};
use crate::swar::{WaveType, decode_ima_adpcm_block};

const MAX_SSAR_ENTRIES: usize = 8192;
const MAX_STRM_SAMPLES: usize = 8_388_608;

/// Parsed `SSEQ` sequence bytecode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sseq {
    pub data: Vec<u8>,
}

impl Sseq {
    /// Parses an `SSEQ` file from raw bytes.
    pub fn parse(raw: &[u8]) -> Result<Self, AudioError> {
        if raw.len() < 0x1C {
            return Err(AudioError::TooShort {
                what: "SSEQ header",
                need: 0x1C,
                got: raw.len(),
            });
        }
        check_magic(raw, 0, *b"SSEQ", "SSEQ header")?;
        let bom = u16_at(raw, 4, "SSEQ BOM")?;
        if bom != 0xFEFF {
            return Err(AudioError::BadBom { got: bom });
        }
        check_magic(raw, 0x10, *b"DATA", "SSEQ DATA")?;
        let data_off = u32_at(raw, 0x18, "SSEQ data_off")? as usize;
        if data_off > raw.len() {
            return Err(AudioError::OutOfBounds {
                what: "SSEQ data_off",
                offset: data_off,
                len: 0,
                total: raw.len(),
            });
        }
        Ok(Self {
            data: raw[data_off..].to_vec(),
        })
    }
}

/// Metadata for a single sequence inside an `SSAR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SsarEntry {
    pub offset: usize,
    pub bank_id: u16,
    pub vol: u8,
    pub channel_priority: u8,
    pub player_priority: u8,
    pub player_id: u8,
}

/// Parsed `SSAR` sequence archive (shared bytecode buffer + entry table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ssar {
    entries: Vec<Option<SsarEntry>>,
    data: Vec<u8>,
}

impl Ssar {
    /// Parses an `SSAR` file from raw bytes.
    pub fn parse(raw: &[u8]) -> Result<Self, AudioError> {
        if raw.len() < 0x20 {
            return Err(AudioError::TooShort {
                what: "SSAR header",
                need: 0x20,
                got: raw.len(),
            });
        }
        check_magic(raw, 0, *b"SSAR", "SSAR header")?;
        let bom = u16_at(raw, 4, "SSAR BOM")?;
        if bom != 0xFEFF {
            return Err(AudioError::BadBom { got: bom });
        }
        check_magic(raw, 0x10, *b"DATA", "SSAR DATA")?;

        let data_off = u32_at(raw, 0x18, "SSAR data_off")? as usize;
        let count = u32_at(raw, 0x1C, "SSAR seq_count")? as usize;
        if count > MAX_SSAR_ENTRIES {
            return Err(AudioError::InvalidData {
                what: "SSAR seq_count",
                detail: format!("{count} exceeds limit {MAX_SSAR_ENTRIES}"),
            });
        }
        if data_off > raw.len() {
            return Err(AudioError::OutOfBounds {
                what: "SSAR data_off",
                offset: data_off,
                len: 0,
                total: raw.len(),
            });
        }
        let table_end = 0x20usize
            .checked_add(count * 12)
            .ok_or(AudioError::InvalidData {
                what: "SSAR table",
                detail: "overflow".to_string(),
            })?;
        if raw.len() < table_end {
            return Err(AudioError::TooShort {
                what: "SSAR entry table",
                need: table_end,
                got: raw.len(),
            });
        }

        let seq_data = raw[data_off..].to_vec();
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let base = 0x20 + i * 12;
            let rel_off = u32_at(raw, base, "SSAR entry offset")?;
            if rel_off == 0xFFFF_FFFF {
                entries.push(None);
                continue;
            }
            let offset = rel_off as usize;
            if offset >= seq_data.len() {
                entries.push(None);
                continue;
            }
            entries.push(Some(SsarEntry {
                offset,
                bank_id: u16_at(raw, base + 4, "SSAR bank_id")?,
                vol: u8_at(raw, base + 6, "SSAR vol")?,
                channel_priority: u8_at(raw, base + 7, "SSAR cpr")?,
                player_priority: u8_at(raw, base + 8, "SSAR ppr")?,
                player_id: u8_at(raw, base + 9, "SSAR ply")?,
            }));
        }

        Ok(Self {
            entries,
            data: seq_data,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry(&self, id: u16) -> Option<SsarEntry> {
        self.entries.get(usize::from(id)).copied().flatten()
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

/// Parsed Nintendo DS `STRM` audio stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strm {
    pub wave_type: WaveType,
    pub loops: bool,
    pub channels: u8,
    pub sample_rate: u16,
    pub loop_offset: u32,
    pub sample_count: u32,
    pub block_count: u32,
    pub block_len: u32,
    pub block_samples: u32,
    pub last_block_len: u32,
    pub last_block_samples: u32,
    pub data: Vec<u8>,
}

impl Strm {
    /// Parses a `STRM` header and copies its sample payload.
    pub fn parse(raw: &[u8]) -> Result<Self, AudioError> {
        if raw.len() < 0x50 {
            return Err(AudioError::TooShort {
                what: "STRM header",
                need: 0x50,
                got: raw.len(),
            });
        }
        check_magic(raw, 0, *b"STRM", "STRM header")?;
        let bom = u16_at(raw, 4, "STRM BOM")?;
        if bom != 0xFEFF {
            return Err(AudioError::BadBom { got: bom });
        }
        check_magic(raw, 0x10, *b"HEAD", "STRM HEAD")?;

        let wave_type = match u8_at(raw, 0x18, "STRM wave_type")? {
            0 => WaveType::Pcm8,
            1 => WaveType::Pcm16,
            2 => WaveType::ImaAdpcm,
            other => {
                return Err(AudioError::InvalidData {
                    what: "STRM wave_type",
                    detail: format!("unknown encoding {other}"),
                });
            }
        };
        let loops = u8_at(raw, 0x19, "STRM loops")? != 0;
        let channels = u8_at(raw, 0x1A, "STRM channels")?;
        if channels == 0 || channels > 2 {
            return Err(AudioError::InvalidData {
                what: "STRM channels",
                detail: format!("unsupported channel count {channels}"),
            });
        }
        let sample_rate = u16_at(raw, 0x1C, "STRM sample_rate")?.max(1);
        let loop_offset = u32_at(raw, 0x20, "STRM loop_offset")?;
        let sample_count = u32_at(raw, 0x24, "STRM sample_count")?;
        let data_off = u32_at(raw, 0x28, "STRM data_off")? as usize;
        let block_count = u32_at(raw, 0x2C, "STRM block_count")?;
        let block_len = u32_at(raw, 0x30, "STRM block_len")?;
        let block_samples = u32_at(raw, 0x34, "STRM block_samples")?;
        let last_block_len = u32_at(raw, 0x38, "STRM last_block_len")?;
        let last_block_samples = u32_at(raw, 0x3C, "STRM last_block_samples")?;

        if data_off > raw.len() {
            return Err(AudioError::OutOfBounds {
                what: "STRM data_off",
                offset: data_off,
                len: 0,
                total: raw.len(),
            });
        }
        let payload = raw[data_off..].to_vec();
        Ok(Self {
            wave_type,
            loops,
            channels,
            sample_rate,
            loop_offset,
            sample_count,
            block_count,
            block_len,
            block_samples,
            last_block_len,
            last_block_samples,
            data: payload,
        })
    }

    /// Decodes the stream into interleaved `i16` PCM samples (1 or 2 channels).
    pub fn decode(&self) -> Result<Vec<i16>, AudioError> {
        let ch = usize::from(self.channels);
        let mut out = Vec::new();
        let mut pos = 0usize;
        for blk in 0..self.block_count {
            let is_last = blk + 1 == self.block_count;
            let blk_len = if is_last {
                self.last_block_len
            } else {
                self.block_len
            } as usize;
            let blk_samples = if is_last {
                self.last_block_samples
            } else {
                self.block_samples
            } as usize;
            if out.len().saturating_add(blk_samples.saturating_mul(ch)) > MAX_STRM_SAMPLES {
                break;
            }

            let mut ch_decoded: [Vec<i16>; 2] = [Vec::new(), Vec::new()];
            for slot in ch_decoded.iter_mut().take(ch) {
                let raw = slice_at(&self.data, pos, blk_len, "STRM block")?;
                pos += blk_len;
                *slot = match self.wave_type {
                    WaveType::Pcm8 => raw.iter().map(|&b| i16::from(b as i8) << 8).collect(),
                    WaveType::Pcm16 => raw
                        .chunks_exact(2)
                        .map(|c| i16::from_le_bytes([c[0], c[1]]))
                        .collect(),
                    WaveType::ImaAdpcm => {
                        if raw.len() < 4 {
                            return Err(AudioError::TooShort {
                                what: "STRM ADPCM block",
                                need: 4,
                                got: raw.len(),
                            });
                        }
                        let init = i16::from_le_bytes([raw[0], raw[1]]);
                        let idx = raw[2].min(88);
                        decode_ima_adpcm_block(init, idx, &raw[4..])
                    }
                };
            }

            for s in 0..blk_samples {
                for slot in ch_decoded.iter().take(ch) {
                    out.push(slot.get(s).copied().unwrap_or(0));
                }
            }
        }
        Ok(out)
    }
}
