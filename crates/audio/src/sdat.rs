//! Nintendo DS `SDAT` sound archive parser.

use std::sync::Arc;

use crate::error::AudioError;
use crate::read::{check_magic, cstr_at, slice_at, u8_at, u16_at, u32_at};
use crate::sbnk::Sbnk;
use crate::sseq::{Ssar, Sseq, Strm};
use crate::swar::Swar;

/// Maximum number of entries in an INFO or SYMB record table to guard against
/// malformed/fuzzed headers causing huge allocations.
const MAX_TABLE_ENTRIES: usize = 65_536;

/// Metadata for a sequence (`INFO` section 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeqInfo {
    pub file_id: u16,
    pub bank_id: u16,
    pub vol: u8,
    pub channel_priority: u8,
    pub player_priority: u8,
    pub player_id: u8,
}

/// Metadata for a sequence archive (`INFO` section 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeqArcInfo {
    pub file_id: u16,
}

/// Metadata for an instrument bank (`INFO` section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankInfo {
    pub file_id: u16,
    /// Up to 4 linked wave archive IDs (`0xFFFF` = unused).
    pub wave_arcs: [u16; 4],
}

/// Metadata for a wave archive (`INFO` section 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveArcInfo {
    pub file_id: u16,
}

/// Metadata for a sequence player (`INFO` section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerInfo {
    pub max_sequences: u8,
    pub channel_mask: u16,
    pub heap_size: u32,
}

/// Metadata for a stream (`INFO` section 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrmInfo {
    pub file_id: u16,
    pub vol: u8,
    pub priority: u8,
    pub player_id: u8,
    pub flags: u8,
}

/// A parsed `FAT` entry pointing into the `SDAT` buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FatEntry {
    pub offset: u32,
    pub size: u32,
}

/// Parsed Nintendo DS `SDAT` sound archive.
#[derive(Debug, Clone)]
pub struct Sdat {
    data: Arc<[u8]>,
    seq_info: Vec<Option<SeqInfo>>,
    seq_arc_info: Vec<Option<SeqArcInfo>>,
    bank_info: Vec<Option<BankInfo>>,
    wave_arc_info: Vec<Option<WaveArcInfo>>,
    player_info: Vec<Option<PlayerInfo>>,
    strm_info: Vec<Option<StrmInfo>>,
    seq_names: Vec<Option<String>>,
    ssar_sub_names: Vec<Vec<Option<String>>>,
    bank_names: Vec<Option<String>>,
    wave_arc_names: Vec<Option<String>>,
    strm_names: Vec<Option<String>>,
    fat: Vec<FatEntry>,
}

impl Sdat {
    /// Parses a complete `SDAT` archive from raw bytes.
    pub fn parse(data: impl Into<Arc<[u8]>>) -> Result<Self, AudioError> {
        let data: Arc<[u8]> = data.into();
        let buf = data.as_ref();
        if buf.len() < 0x40 {
            return Err(AudioError::TooShort {
                what: "SDAT header",
                need: 0x40,
                got: buf.len(),
            });
        }
        check_magic(buf, 0, *b"SDAT", "SDAT header")?;
        let bom = u16_at(buf, 4, "SDAT BOM")?;
        if bom != 0xFEFF {
            return Err(AudioError::BadBom { got: bom });
        }
        let file_size = u32_at(buf, 8, "SDAT file_size")? as usize;
        if file_size > buf.len() {
            return Err(AudioError::TooShort {
                what: "SDAT file_size",
                need: file_size,
                got: buf.len(),
            });
        }

        let symb_off = u32_at(buf, 0x10, "SDAT symb_off")? as usize;
        let symb_sz = u32_at(buf, 0x14, "SDAT symb_sz")? as usize;
        let info_off = u32_at(buf, 0x18, "SDAT info_off")? as usize;
        let info_sz = u32_at(buf, 0x1C, "SDAT info_sz")? as usize;
        let fat_off = u32_at(buf, 0x20, "SDAT fat_off")? as usize;
        let fat_sz = u32_at(buf, 0x24, "SDAT fat_sz")? as usize;

        let fat = parse_fat(slice_at(buf, fat_off, fat_sz, "SDAT FAT")?, buf.len())?;

        let info_slice = slice_at(buf, info_off, info_sz, "SDAT INFO")?;
        let (seq_info, seq_arc_info, bank_info, wave_arc_info, player_info, strm_info) =
            parse_info(info_slice)?;

        let (seq_names, ssar_sub_names, bank_names, wave_arc_names, strm_names) =
            if symb_off != 0 && symb_sz != 0 {
                let symb_slice = slice_at(buf, symb_off, symb_sz, "SDAT SYMB")?;
                parse_symb(symb_slice)?
            } else {
                (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
            };

        Ok(Self {
            data,
            seq_info,
            seq_arc_info,
            bank_info,
            wave_arc_info,
            player_info,
            strm_info,
            seq_names,
            ssar_sub_names,
            bank_names,
            wave_arc_names,
            strm_names,
            fat,
        })
    }

    pub fn seq_count(&self) -> usize {
        self.seq_info.len()
    }

    pub fn seq_non_null_count(&self) -> usize {
        self.seq_info.iter().filter(|e| e.is_some()).count()
    }

    pub fn seq_arc_count(&self) -> usize {
        self.seq_arc_info.len()
    }

    pub fn bank_count(&self) -> usize {
        self.bank_info.len()
    }

    pub fn bank_non_null_count(&self) -> usize {
        self.bank_info.iter().filter(|e| e.is_some()).count()
    }

    pub fn wave_arc_count(&self) -> usize {
        self.wave_arc_info.len()
    }

    pub fn wave_arc_non_null_count(&self) -> usize {
        self.wave_arc_info.iter().filter(|e| e.is_some()).count()
    }

    pub fn strm_count(&self) -> usize {
        self.strm_info.iter().filter(|e| e.is_some()).count()
    }

    pub fn fat_len(&self) -> usize {
        self.fat.len()
    }

    pub fn seq_info(&self, id: u16) -> Option<SeqInfo> {
        self.seq_info.get(usize::from(id)).copied().flatten()
    }

    pub fn seq_name(&self, id: u16) -> Option<&str> {
        self.seq_names
            .get(usize::from(id))
            .and_then(|s| s.as_deref())
    }

    pub fn seq_arc_info(&self, id: u16) -> Option<SeqArcInfo> {
        self.seq_arc_info.get(usize::from(id)).copied().flatten()
    }

    pub fn ssar_sub_name(&self, arc_id: u16, sub_id: u16) -> Option<&str> {
        self.ssar_sub_names
            .get(usize::from(arc_id))
            .and_then(|tbl| tbl.get(usize::from(sub_id)))
            .and_then(|s| s.as_deref())
    }

    pub fn bank_info(&self, id: u16) -> Option<BankInfo> {
        self.bank_info.get(usize::from(id)).copied().flatten()
    }

    pub fn bank_name(&self, id: u16) -> Option<&str> {
        self.bank_names
            .get(usize::from(id))
            .and_then(|s| s.as_deref())
    }

    pub fn wave_arc_info(&self, id: u16) -> Option<WaveArcInfo> {
        self.wave_arc_info.get(usize::from(id)).copied().flatten()
    }

    pub fn wave_arc_name(&self, id: u16) -> Option<&str> {
        self.wave_arc_names
            .get(usize::from(id))
            .and_then(|s| s.as_deref())
    }

    pub fn player_info(&self, id: u8) -> Option<PlayerInfo> {
        self.player_info.get(usize::from(id)).copied().flatten()
    }

    pub fn strm_info(&self, id: u16) -> Option<StrmInfo> {
        self.strm_info.get(usize::from(id)).copied().flatten()
    }

    pub fn strm_name(&self, id: u16) -> Option<&str> {
        self.strm_names
            .get(usize::from(id))
            .and_then(|s| s.as_deref())
    }

    /// Returns the raw file bytes for a `FAT` file ID.
    pub fn fat_slice(&self, file_id: u16) -> Result<&[u8], AudioError> {
        let entry = self
            .fat
            .get(usize::from(file_id))
            .ok_or(AudioError::MissingEntry {
                what: "FAT entry",
                id: u32::from(file_id),
            })?;
        slice_at(
            &self.data,
            entry.offset as usize,
            entry.size as usize,
            "FAT file slice",
        )
    }

    /// Loads and parses an `SSEQ` by sequence ID.
    pub fn load_sseq(&self, seq_id: u16) -> Result<(SeqInfo, Sseq), AudioError> {
        let info = self.seq_info(seq_id).ok_or(AudioError::MissingEntry {
            what: "INFO SEQ",
            id: u32::from(seq_id),
        })?;
        let bytes = self.fat_slice(info.file_id)?;
        let sseq = Sseq::parse(bytes)?;
        Ok((info, sseq))
    }

    /// Loads and parses an `SSAR` by sequence-archive ID.
    pub fn load_ssar(&self, arc_id: u16) -> Result<Ssar, AudioError> {
        let info = self.seq_arc_info(arc_id).ok_or(AudioError::MissingEntry {
            what: "INFO SEQARC",
            id: u32::from(arc_id),
        })?;
        let bytes = self.fat_slice(info.file_id)?;
        Ssar::parse(bytes)
    }

    /// Loads and parses an `SBNK` by bank ID.
    pub fn load_bank(&self, bank_id: u16) -> Result<(BankInfo, Sbnk), AudioError> {
        let info = self.bank_info(bank_id).ok_or(AudioError::MissingEntry {
            what: "INFO BANK",
            id: u32::from(bank_id),
        })?;
        let bytes = self.fat_slice(info.file_id)?;
        let bank = Sbnk::parse(bytes)?;
        Ok((info, bank))
    }

    /// Loads and decodes a `SWAR` by wave-archive ID.
    pub fn load_wave_arc(&self, warc_id: u16) -> Result<Swar, AudioError> {
        let info = self
            .wave_arc_info(warc_id)
            .ok_or(AudioError::MissingEntry {
                what: "INFO WAVEARC",
                id: u32::from(warc_id),
            })?;
        let bytes = self.fat_slice(info.file_id)?;
        Swar::parse(bytes)
    }

    /// Loads and parses a `STRM` by stream ID.
    pub fn load_strm(&self, strm_id: u16) -> Result<(StrmInfo, Strm), AudioError> {
        let info = self.strm_info(strm_id).ok_or(AudioError::MissingEntry {
            what: "INFO STRM",
            id: u32::from(strm_id),
        })?;
        let bytes = self.fat_slice(info.file_id)?;
        let strm = Strm::parse(bytes)?;
        Ok((info, strm))
    }
}

fn parse_fat(fat_slice: &[u8], total_len: usize) -> Result<Vec<FatEntry>, AudioError> {
    if fat_slice.len() < 12 {
        return Err(AudioError::TooShort {
            what: "SDAT FAT",
            need: 12,
            got: fat_slice.len(),
        });
    }
    check_magic(fat_slice, 0, *b"FAT ", "SDAT FAT")?;
    let count = u32_at(fat_slice, 8, "FAT count")? as usize;
    if count > MAX_TABLE_ENTRIES {
        return Err(AudioError::InvalidData {
            what: "FAT count",
            detail: format!("{count} exceeds limit {MAX_TABLE_ENTRIES}"),
        });
    }
    let need = 12usize
        .checked_add(count.saturating_mul(16))
        .ok_or(AudioError::InvalidData {
            what: "FAT size",
            detail: "count overflow".to_string(),
        })?;
    if fat_slice.len() < need {
        return Err(AudioError::TooShort {
            what: "SDAT FAT entries",
            need,
            got: fat_slice.len(),
        });
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let base = 12 + i * 16;
        let offset = u32_at(fat_slice, base, "FAT offset")?;
        let size = u32_at(fat_slice, base + 4, "FAT size")?;
        let end = (offset as usize).checked_add(size as usize);
        if end.is_none_or(|e| e > total_len) {
            return Err(AudioError::OutOfBounds {
                what: "FAT entry",
                offset: offset as usize,
                len: size as usize,
                total: total_len,
            });
        }
        entries.push(FatEntry { offset, size });
    }
    Ok(entries)
}

#[allow(clippy::type_complexity)]
fn parse_info(
    info: &[u8],
) -> Result<
    (
        Vec<Option<SeqInfo>>,
        Vec<Option<SeqArcInfo>>,
        Vec<Option<BankInfo>>,
        Vec<Option<WaveArcInfo>>,
        Vec<Option<PlayerInfo>>,
        Vec<Option<StrmInfo>>,
    ),
    AudioError,
> {
    if info.len() < 0x28 {
        return Err(AudioError::TooShort {
            what: "SDAT INFO",
            need: 0x28,
            got: info.len(),
        });
    }
    check_magic(info, 0, *b"INFO", "SDAT INFO")?;

    let rec_off = |idx: usize| -> Result<usize, AudioError> {
        Ok(u32_at(info, 8 + idx * 4, "INFO record table offset")? as usize)
    };

    let seq_info = parse_info_table(info, rec_off(0)?, |p| {
        Ok(SeqInfo {
            file_id: u16_at(info, p, "SeqInfo file_id")?,
            bank_id: u16_at(info, p + 4, "SeqInfo bank_id")?,
            vol: u8_at(info, p + 6, "SeqInfo vol")?,
            channel_priority: u8_at(info, p + 7, "SeqInfo cpr")?,
            player_priority: u8_at(info, p + 8, "SeqInfo ppr")?,
            player_id: u8_at(info, p + 9, "SeqInfo ply")?,
        })
    })?;

    let seq_arc_info = parse_info_table(info, rec_off(1)?, |p| {
        Ok(SeqArcInfo {
            file_id: u16_at(info, p, "SeqArcInfo file_id")?,
        })
    })?;

    let bank_info = parse_info_table(info, rec_off(2)?, |p| {
        Ok(BankInfo {
            file_id: u16_at(info, p, "BankInfo file_id")?,
            wave_arcs: [
                u16_at(info, p + 4, "BankInfo wa0")?,
                u16_at(info, p + 6, "BankInfo wa1")?,
                u16_at(info, p + 8, "BankInfo wa2")?,
                u16_at(info, p + 10, "BankInfo wa3")?,
            ],
        })
    })?;

    let wave_arc_info = parse_info_table(info, rec_off(3)?, |p| {
        Ok(WaveArcInfo {
            file_id: u16_at(info, p, "WaveArcInfo file_id")?,
        })
    })?;

    let player_info = parse_info_table(info, rec_off(4)?, |p| {
        Ok(PlayerInfo {
            max_sequences: u8_at(info, p, "PlayerInfo max_sequences")?,
            channel_mask: u16_at(info, p + 2, "PlayerInfo channel_mask")?,
            heap_size: u32_at(info, p + 4, "PlayerInfo heap_size")?,
        })
    })?;

    let strm_info = parse_info_table(info, rec_off(7)?, |p| {
        Ok(StrmInfo {
            file_id: u16_at(info, p, "StrmInfo file_id")?,
            vol: u8_at(info, p + 4, "StrmInfo vol")?,
            priority: u8_at(info, p + 5, "StrmInfo pri")?,
            player_id: u8_at(info, p + 6, "StrmInfo ply")?,
            flags: u8_at(info, p + 7, "StrmInfo flags")?,
        })
    })?;

    Ok((
        seq_info,
        seq_arc_info,
        bank_info,
        wave_arc_info,
        player_info,
        strm_info,
    ))
}

fn parse_info_table<T>(
    info: &[u8],
    table_off: usize,
    mut read_entry: impl FnMut(usize) -> Result<T, AudioError>,
) -> Result<Vec<Option<T>>, AudioError> {
    if table_off == 0 {
        return Ok(Vec::new());
    }
    let count = u32_at(info, table_off, "INFO table count")? as usize;
    if count > MAX_TABLE_ENTRIES {
        return Err(AudioError::InvalidData {
            what: "INFO table count",
            detail: format!("{count} exceeds limit {MAX_TABLE_ENTRIES}"),
        });
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let entry_off = u32_at(info, table_off + 4 + i * 4, "INFO entry offset")? as usize;
        if entry_off == 0 {
            out.push(None);
        } else {
            out.push(Some(read_entry(entry_off)?));
        }
    }
    Ok(out)
}

#[allow(clippy::type_complexity)]
fn parse_symb(
    symb: &[u8],
) -> Result<
    (
        Vec<Option<String>>,
        Vec<Vec<Option<String>>>,
        Vec<Option<String>>,
        Vec<Option<String>>,
        Vec<Option<String>>,
    ),
    AudioError,
> {
    if symb.len() < 0x28 {
        return Err(AudioError::TooShort {
            what: "SDAT SYMB",
            need: 0x28,
            got: symb.len(),
        });
    }
    check_magic(symb, 0, *b"SYMB", "SDAT SYMB")?;

    let rec_off = |idx: usize| -> Result<usize, AudioError> {
        Ok(u32_at(symb, 8 + idx * 4, "SYMB record table offset")? as usize)
    };

    let seq_names = parse_symb_flat(symb, rec_off(0)?)?;
    let ssar_sub_names = parse_symb_ssar(symb, rec_off(1)?)?;
    let bank_names = parse_symb_flat(symb, rec_off(2)?)?;
    let wave_arc_names = parse_symb_flat(symb, rec_off(3)?)?;
    let strm_names = parse_symb_flat(symb, rec_off(7)?)?;

    Ok((
        seq_names,
        ssar_sub_names,
        bank_names,
        wave_arc_names,
        strm_names,
    ))
}

fn parse_symb_flat(symb: &[u8], table_off: usize) -> Result<Vec<Option<String>>, AudioError> {
    if table_off == 0 {
        return Ok(Vec::new());
    }
    let count = u32_at(symb, table_off, "SYMB flat count")? as usize;
    if count > MAX_TABLE_ENTRIES {
        return Err(AudioError::InvalidData {
            what: "SYMB flat count",
            detail: format!("{count} exceeds limit {MAX_TABLE_ENTRIES}"),
        });
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let str_off = u32_at(symb, table_off + 4 + i * 4, "SYMB string offset")? as usize;
        if str_off == 0 {
            out.push(None);
        } else {
            out.push(Some(cstr_at(symb, str_off, 256, "SYMB symbol")?));
        }
    }
    Ok(out)
}

fn parse_symb_ssar(symb: &[u8], table_off: usize) -> Result<Vec<Vec<Option<String>>>, AudioError> {
    if table_off == 0 {
        return Ok(Vec::new());
    }
    let count = u32_at(symb, table_off, "SYMB SSAR count")? as usize;
    if count > MAX_TABLE_ENTRIES {
        return Err(AudioError::InvalidData {
            what: "SYMB SSAR count",
            detail: format!("{count} exceeds limit {MAX_TABLE_ENTRIES}"),
        });
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let sub_table_off =
            u32_at(symb, table_off + 4 + i * 8 + 4, "SYMB SSAR subtable offset")? as usize;
        out.push(parse_symb_flat(symb, sub_table_off)?);
    }
    Ok(out)
}
