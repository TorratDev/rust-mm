//! Nintendo DS `SBNK` instrument bank parser.

use crate::error::AudioError;
use crate::read::{check_magic, u8_at, u16_at, u32_at};

/// Maximum number of instruments in a bank.
const MAX_INSTRUMENTS: usize = 4096;

/// Common note parameters for PCM, PSG pulse, and Noise instruments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteParam {
    pub swav_id: u16,
    pub swar_slot: u16,
    pub base_note: u8,
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
    pub pan: u8,
}

/// A resolved single-voice instrument definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubInstrument {
    Pcm(NoteParam),
    Psg { duty: u8, param: NoteParam },
    Noise(NoteParam),
}

/// An entry in an `SBNK` instrument bank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instrument {
    Empty,
    Leaf(SubInstrument),
    DrumSet {
        low: u8,
        high: u8,
        entries: Vec<Option<SubInstrument>>,
    },
    KeySplit {
        regions: [u8; 8],
        entries: Vec<Option<SubInstrument>>,
    },
}

/// Parsed Nintendo DS `SBNK` instrument bank.
#[derive(Debug, Clone)]
pub struct Sbnk {
    instruments: Vec<Instrument>,
}

impl Sbnk {
    /// Parses an `SBNK` file from raw bytes.
    pub fn parse(data: &[u8]) -> Result<Self, AudioError> {
        if data.len() < 0x3C {
            return Err(AudioError::TooShort {
                what: "SBNK header",
                need: 0x3C,
                got: data.len(),
            });
        }
        check_magic(data, 0, *b"SBNK", "SBNK header")?;
        let bom = u16_at(data, 4, "SBNK BOM")?;
        if bom != 0xFEFF {
            return Err(AudioError::BadBom { got: bom });
        }
        check_magic(data, 0x10, *b"DATA", "SBNK DATA")?;

        let count = u32_at(data, 0x38, "SBNK inst_count")? as usize;
        if count > MAX_INSTRUMENTS {
            return Err(AudioError::InvalidData {
                what: "SBNK inst_count",
                detail: format!("{count} exceeds limit {MAX_INSTRUMENTS}"),
            });
        }
        let table_end = 0x3Cusize
            .checked_add(count * 4)
            .ok_or(AudioError::InvalidData {
                what: "SBNK table",
                detail: "overflow".to_string(),
            })?;
        if data.len() < table_end {
            return Err(AudioError::TooShort {
                what: "SBNK table",
                need: table_end,
                got: data.len(),
            });
        }

        let mut instruments = Vec::with_capacity(count);
        for i in 0..count {
            let rec = u32_at(data, 0x3C + i * 4, "SBNK record")?;
            let frecord = (rec & 0xFF) as u8;
            let offset = ((rec >> 8) & 0xFFFF) as usize;
            let inst = match frecord {
                0 => Instrument::Empty,
                1..=4 => {
                    if offset == 0 {
                        Instrument::Empty
                    } else {
                        Instrument::Leaf(parse_leaf(data, frecord, offset)?)
                    }
                }
                16 => {
                    if offset == 0 {
                        Instrument::Empty
                    } else {
                        parse_drumset(data, offset)?
                    }
                }
                17 => {
                    if offset == 0 {
                        Instrument::Empty
                    } else {
                        parse_keysplit(data, offset)?
                    }
                }
                other => {
                    return Err(AudioError::InvalidData {
                        what: "SBNK frecord",
                        detail: format!("unknown instrument type {other}"),
                    });
                }
            };
            instruments.push(inst);
        }

        Ok(Self { instruments })
    }

    pub fn len(&self) -> usize {
        self.instruments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instruments.is_empty()
    }

    /// Resolves `(program, note)` to a playable [`SubInstrument`].
    pub fn resolve(&self, program: u16, note: u8) -> Option<&SubInstrument> {
        let inst = self.instruments.get(usize::from(program))?;
        match inst {
            Instrument::Empty => None,
            Instrument::Leaf(sub) => Some(sub),
            Instrument::DrumSet { low, high, entries } => {
                if note < *low || note > *high {
                    return None;
                }
                let idx = usize::from(note - *low);
                entries.get(idx).and_then(|e| e.as_ref())
            }
            Instrument::KeySplit { regions, entries } => {
                let mut chosen = None;
                for (i, &max_note) in regions.iter().enumerate() {
                    if max_note == 0 {
                        break;
                    }
                    if note <= max_note {
                        chosen = Some(i);
                        break;
                    }
                }
                chosen.and_then(|idx| entries.get(idx).and_then(|e| e.as_ref()))
            }
        }
    }
}

fn parse_note_param(data: &[u8], offset: usize) -> Result<NoteParam, AudioError> {
    if offset.checked_add(10).is_none_or(|e| e > data.len()) {
        return Err(AudioError::OutOfBounds {
            what: "SBNK NoteParam",
            offset,
            len: 10,
            total: data.len(),
        });
    }
    Ok(NoteParam {
        swav_id: u16_at(data, offset, "NoteParam swav_id")?,
        swar_slot: u16_at(data, offset + 2, "NoteParam swar_slot")?,
        base_note: u8_at(data, offset + 4, "NoteParam base_note")?,
        attack: u8_at(data, offset + 5, "NoteParam attack")?,
        decay: u8_at(data, offset + 6, "NoteParam decay")?,
        sustain: u8_at(data, offset + 7, "NoteParam sustain")?,
        release: u8_at(data, offset + 8, "NoteParam release")?,
        pan: u8_at(data, offset + 9, "NoteParam pan")?,
    })
}

fn parse_leaf(data: &[u8], kind: u8, offset: usize) -> Result<SubInstrument, AudioError> {
    let param = parse_note_param(data, offset)?;
    match kind {
        1 | 4 => Ok(SubInstrument::Pcm(param)),
        2 => Ok(SubInstrument::Psg {
            duty: (param.swav_id & 0x07) as u8,
            param,
        }),
        3 => Ok(SubInstrument::Noise(param)),
        _ => Err(AudioError::InvalidData {
            what: "SBNK leaf kind",
            detail: format!("unexpected kind {kind}"),
        }),
    }
}

fn parse_drumset(data: &[u8], offset: usize) -> Result<Instrument, AudioError> {
    let low = u8_at(data, offset, "DrumSet low")?;
    let high = u8_at(data, offset + 1, "DrumSet high")?;
    if high < low {
        return Err(AudioError::InvalidData {
            what: "DrumSet range",
            detail: format!("high ({high}) < low ({low})"),
        });
    }
    let count = usize::from(high - low) + 1;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let entry_off = offset + 2 + i * 12;
        let kind = u16_at(data, entry_off, "DrumSet sub-type")?;
        let sub = match kind {
            0 => None,
            1..=4 => Some(parse_leaf(data, kind as u8, entry_off + 2)?),
            _ => None,
        };
        entries.push(sub);
    }
    Ok(Instrument::DrumSet { low, high, entries })
}

fn parse_keysplit(data: &[u8], offset: usize) -> Result<Instrument, AudioError> {
    let mut regions = [0u8; 8];
    let mut count = 0usize;
    for (i, slot) in regions.iter_mut().enumerate() {
        let r = u8_at(data, offset + i, "KeySplit region")?;
        *slot = r;
        if r != 0 {
            count += 1;
        }
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let entry_off = offset + 8 + i * 12;
        let kind = u16_at(data, entry_off, "KeySplit sub-type")?;
        let sub = match kind {
            0 => None,
            1..=4 => Some(parse_leaf(data, kind as u8, entry_off + 2)?),
            _ => None,
        };
        entries.push(sub);
    }
    Ok(Instrument::KeySplit { regions, entries })
}
