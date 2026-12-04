//! Nintendo DS `SWAR` wave archive parser and PCM/IMA-ADPCM decoder.

use crate::error::AudioError;
use crate::read::{check_magic, u8_at, u16_at, u32_at};

/// Maximum number of waves in a single `SWAR`.
const MAX_WAVES: usize = 4096;
/// Maximum decoded sample count per wave (~16 MiB) to guard against malformed inputs.
const MAX_SAMPLES_PER_WAVE: usize = 4_194_304;

/// Standard IMA-ADPCM step size table (89 entries).
#[rustfmt::skip]
pub(crate) const ADPCM_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31,
    34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143,
    157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658,
    724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024,
    3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635,
    13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// Standard IMA-ADPCM step index adjustment table.
pub(crate) const ADPCM_INDEX_TABLE: [i8; 16] =
    [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// Encoding of a `SWAV` sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveType {
    Pcm8,
    Pcm16,
    ImaAdpcm,
}

/// Decoded 16-bit PCM wave with loop metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedWave {
    pub wave_type: WaveType,
    pub sample_rate: u16,
    pub loops: bool,
    pub loop_start: usize,
    pub loop_end: usize,
    pub samples: Vec<i16>,
}

/// Parsed Nintendo DS `SWAR` wave archive.
#[derive(Debug, Clone)]
pub struct Swar {
    waves: Vec<DecodedWave>,
}

impl Swar {
    /// Parses a `SWAR` archive and decodes all contained waves to 16-bit PCM.
    pub fn parse(data: &[u8]) -> Result<Self, AudioError> {
        if data.len() < 0x3C {
            return Err(AudioError::TooShort {
                what: "SWAR header",
                need: 0x3C,
                got: data.len(),
            });
        }
        check_magic(data, 0, *b"SWAR", "SWAR header")?;
        let bom = u16_at(data, 4, "SWAR BOM")?;
        if bom != 0xFEFF {
            return Err(AudioError::BadBom { got: bom });
        }
        check_magic(data, 0x10, *b"DATA", "SWAR DATA")?;

        let wave_count = u32_at(data, 0x38, "SWAR wave_count")? as usize;
        if wave_count > MAX_WAVES {
            return Err(AudioError::InvalidData {
                what: "SWAR wave_count",
                detail: format!("{wave_count} exceeds limit {MAX_WAVES}"),
            });
        }
        let table_end = 0x3Cusize
            .checked_add(wave_count * 4)
            .ok_or(AudioError::InvalidData {
                what: "SWAR offset table",
                detail: "overflow".to_string(),
            })?;
        if data.len() < table_end {
            return Err(AudioError::TooShort {
                what: "SWAR offset table",
                need: table_end,
                got: data.len(),
            });
        }

        let mut offsets = Vec::with_capacity(wave_count);
        for i in 0..wave_count {
            offsets.push(u32_at(data, 0x3C + i * 4, "SWAR wave offset")? as usize);
        }

        let mut waves = Vec::with_capacity(wave_count);
        for (idx, &start) in offsets.iter().enumerate() {
            let next_start = offsets
                .iter()
                .skip(idx + 1)
                .copied()
                .find(|&o| o > start)
                .unwrap_or(data.len())
                .min(data.len());
            if start >= data.len() || next_start <= start {
                return Err(AudioError::OutOfBounds {
                    what: "SWAV entry",
                    offset: start,
                    len: 12,
                    total: data.len(),
                });
            }
            let wave = decode_swav(&data[start..next_start])?;
            waves.push(wave);
        }

        Ok(Self { waves })
    }

    pub fn len(&self) -> usize {
        self.waves.len()
    }

    pub fn is_empty(&self) -> bool {
        self.waves.is_empty()
    }

    pub fn wave(&self, index: u16) -> Option<&DecodedWave> {
        self.waves.get(usize::from(index))
    }
}

/// Decodes a single `SWAV` header + sample payload.
pub fn decode_swav(swav: &[u8]) -> Result<DecodedWave, AudioError> {
    if swav.len() < 12 {
        return Err(AudioError::TooShort {
            what: "SWAV header",
            need: 12,
            got: swav.len(),
        });
    }
    let wtype_byte = u8_at(swav, 0, "SWAV wave_type")?;
    let wave_type = match wtype_byte {
        0 => WaveType::Pcm8,
        1 => WaveType::Pcm16,
        2 => WaveType::ImaAdpcm,
        other => {
            return Err(AudioError::InvalidData {
                what: "SWAV wave_type",
                detail: format!("unknown encoding {other}"),
            });
        }
    };
    let loops = u8_at(swav, 1, "SWAV loop")? != 0;
    let sample_rate = u16_at(swav, 2, "SWAV sample_rate")?;
    let loop_start_words = u16_at(swav, 6, "SWAV loop_start")? as usize;
    let loop_len_words = u32_at(swav, 8, "SWAV loop_len")? as usize;

    let payload = &swav[12..];
    let (samples, loop_start, loop_end) = match wave_type {
        WaveType::Pcm8 => {
            let count = payload.len().min(MAX_SAMPLES_PER_WAVE);
            let mut out = Vec::with_capacity(count);
            for &b in &payload[..count] {
                out.push(i16::from(b as i8) << 8);
            }
            let ls = loop_start_words.saturating_mul(4).min(out.len());
            let le = ls
                .saturating_add(loop_len_words.saturating_mul(4))
                .min(out.len());
            (out, ls, le)
        }
        WaveType::Pcm16 => {
            let count = (payload.len() / 2).min(MAX_SAMPLES_PER_WAVE);
            let mut out = Vec::with_capacity(count);
            for chunk in payload[..count * 2].chunks_exact(2) {
                out.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            let ls = loop_start_words.saturating_mul(2).min(out.len());
            let le = ls
                .saturating_add(loop_len_words.saturating_mul(2))
                .min(out.len());
            (out, ls, le)
        }
        WaveType::ImaAdpcm => {
            if payload.len() < 4 {
                return Err(AudioError::TooShort {
                    what: "SWAV IMA-ADPCM header",
                    need: 4,
                    got: payload.len(),
                });
            }
            let init_sample = i16::from_le_bytes([payload[0], payload[1]]);
            let init_index = payload[2].min(88);
            let nibbles = &payload[4..];
            let max_bytes = MAX_SAMPLES_PER_WAVE / 2;
            let nib_slice = &nibbles[..nibbles.len().min(max_bytes)];
            let out = decode_ima_adpcm_block(init_sample, init_index, nib_slice);
            // `loop_start_words` is in 32-bit words including the 4-byte ADPCM header.
            let ls = loop_start_words
                .saturating_sub(1)
                .saturating_mul(8)
                .min(out.len());
            let le = if loop_len_words > 0 {
                ls.saturating_add(loop_len_words.saturating_mul(8))
                    .min(out.len())
            } else {
                out.len()
            };
            (out, ls, le)
        }
    };

    let (loop_start, loop_end) = if loops && loop_end > loop_start {
        (loop_start, loop_end)
    } else {
        (0, samples.len())
    };

    Ok(DecodedWave {
        wave_type,
        sample_rate: sample_rate.max(1),
        loops: loops && loop_end > loop_start,
        loop_start,
        loop_end,
        samples,
    })
}

/// Decodes an IMA-ADPCM nibble stream starting from `(init_sample, init_index)`.
pub(crate) fn decode_ima_adpcm_block(init_sample: i16, init_index: u8, bytes: &[u8]) -> Vec<i16> {
    let mut out = Vec::with_capacity(bytes.len().saturating_mul(2));
    let mut predictor = i32::from(init_sample);
    let mut index = i32::from(init_index.min(88));

    for &byte in bytes {
        for nibble in [byte & 0x0F, (byte >> 4) & 0x0F] {
            let step = ADPCM_STEP_TABLE[index as usize];
            let mut diff = step >> 3;
            if nibble & 1 != 0 {
                diff += step >> 2;
            }
            if nibble & 2 != 0 {
                diff += step >> 1;
            }
            if nibble & 4 != 0 {
                diff += step;
            }
            if nibble & 8 != 0 {
                predictor -= diff;
            } else {
                predictor += diff;
            }
            predictor = predictor.clamp(-32768, 32767);
            index = (index + i32::from(ADPCM_INDEX_TABLE[nibble as usize])).clamp(0, 88);
            out.push(predictor as i16);
        }
    }
    out
}
