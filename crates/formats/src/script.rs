//! Ground-mode script tables and command records.
//!
//! Blue stores two kinds of ground scripts (`docs/formats/scripts.md`):
//! - **Loader scripts** in ARM9 at `0x020DA5D4` (406 entries of 12 bytes).
//! - **Bank scripts** in ARM9 bank table `0x020DB8E0` (246 entries of 8 bytes) pointing
//!   into ground-bank overlays (10–144, loaded at `0x0215D720`):
//!   bank root -> group -> sector (`0x28` bytes) -> list -> element (`+8` script pointer).
//!
//! Every function bounds-checks all reads and returns [`Error`] on malformed input.

use crate::read::{self as bytes, Error, Result};

/// Virtual RAM address of the ARM9 loader table (406 entries of 12 bytes).
pub const LOADER_TABLE_ADDR: u32 = 0x020D_A5D4;
/// Number of entries in the ARM9 loader table.
pub const LOADER_ENTRY_COUNT: usize = 406;
/// Byte size of one loader table entry.
pub const LOADER_ENTRY_LEN: usize = 12;

/// Virtual RAM address of the ARM9 bank table (246 entries of 8 bytes).
pub const BANK_TABLE_ADDR: u32 = 0x020D_B8E0;
/// Number of entries in the ARM9 bank table.
pub const BANK_ENTRY_COUNT: usize = 246;
/// Byte size of one bank table entry (`overlay_id`, `root_ptr`).
pub const BANK_ENTRY_LEN: usize = 8;

/// Byte size of a sector record in a bank overlay.
pub const SECTOR_RECORD_LEN: usize = 0x28;
/// Byte size of a single script command record.
pub const COMMAND_LEN: usize = 0x18;

/// Defensive cap on group count when parsing untrusted bytes.
pub const MAX_GROUPS: usize = 256;
/// Defensive cap on sector count per group when parsing untrusted bytes.
pub const MAX_SECTORS: usize = 256;
/// Defensive cap on script list count per sector when parsing untrusted bytes.
pub const MAX_LIST_SCRIPTS: usize = 256;
/// Defensive cap on placement entities (actors/objects/events) per sector.
pub const MAX_SECTOR_ENTITIES: usize = 256;
/// Defensive cap on command count when parsing a single script.
pub const MAX_SCRIPT_COMMANDS: usize = 4096;

/// One 0x18-byte ground script command (`docs/formats/scripts.md`, `docs/re/script-opcodes.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptCommand {
    /// Opcode `0x00`–`0xF6`.
    pub opcode: u8,
    /// Small 8-bit arg (`+0x1`: frame counts, compare/arith ops, sub-modes).
    pub arg: u8,
    /// Signed 16-bit parameter (`+0x2`: label id, variable id, sector, etc.).
    pub param: i16,
    /// Main 32-bit operand (`+0x4`).
    pub a: i32,
    /// Second 32-bit operand (`+0x8`).
    pub b: i32,
    /// Extra 32-bit operand words (`+0xC`, `+0x10`, `+0x14`), used by inline strings/menus.
    pub words: [u32; 3],
}

impl ScriptCommand {
    /// Low signed 16-bit halfword of [`Self::a`].
    #[must_use]
    pub const fn a_i16(&self) -> i16 {
        self.a as i16
    }

    /// Low signed 16-bit halfword of [`Self::b`].
    #[must_use]
    pub const fn b_i16(&self) -> i16 {
        self.b as i16
    }
}

/// One 12-byte entry from the ARM9 loader table (`ov_0000::02147E6C`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoaderEntry {
    pub script_ptr: u32,
    pub index_plus_one: u16,
    pub kind: u16,
    pub name_ptr: u32,
}

/// One 8-byte entry from the ARM9 bank table (`0x020DB8E0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BankEntry {
    pub overlay_id: u32,
    pub root_ptr: u32,
}

/// One actor/lives placement entry from a sector record (`+0x00`/`+0x04`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectorActor {
    pub kind: i16,
    pub facing: u8,
    pub x: i16,
    pub y: i16,
    pub script_index: i16,
}

/// One object placement entry from a sector record (`+0x08`/`+0x0C`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectorObject {
    pub kind: i16,
    pub facing: u8,
    pub width: u8,
    pub height: u8,
    pub x: i16,
    pub y: i16,
    pub script_index: i16,
}

/// One step-on / exit event trigger entry from a sector record (`+0x10`/`+0x14`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectorEvent {
    pub width: i16,
    pub height: i16,
    pub x: i16,
    pub y: i16,
    pub kind: u16,
    pub script_index: i16,
}

/// Parsed script pointers and placement lists for one sector inside a bank group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectorScripts {
    pub group: u16,
    pub sector: u8,
    pub script_ptrs: Vec<u32>,
    pub actors: Vec<SectorActor>,
    pub objects: Vec<SectorObject>,
    pub events: Vec<SectorEvent>,
}

/// Decoded bank root -> groups -> sectors -> script pointer lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BankTable {
    pub groups: Vec<Vec<SectorScripts>>,
}

/// Converts a virtual RAM address into a byte offset inside `mem` loaded at `ram_addr`.
pub fn ptr_to_offset(ram_addr: u32, ptr: u32, len: usize, what: &'static str) -> Result<usize> {
    let off = ptr
        .checked_sub(ram_addr)
        .ok_or_else(|| Error::invalid(what, format!("pointer {ptr:#x} < base {ram_addr:#x}")))?;
    let off_usize = usize::try_from(off).map_err(|_| Error::Malformed(what))?;
    if len > 0 && off_usize.checked_add(len).is_none() {
        return Err(Error::Malformed(what));
    }
    Ok(off_usize)
}

/// Parses a single 0x18-byte command record from the start of `data`.
pub fn parse_command(data: &[u8]) -> Result<ScriptCommand> {
    let rec = bytes::slice(data, 0, COMMAND_LEN, "script command")?;
    Ok(ScriptCommand {
        opcode: bytes::u8_at(rec, 0x00, "script command")?,
        arg: bytes::u8_at(rec, 0x01, "script command")?,
        param: bytes::i16_at(rec, 0x02, "script command")?,
        a: bytes::i32_at(rec, 0x04, "script command")?,
        b: bytes::i32_at(rec, 0x08, "script command")?,
        words: [
            bytes::u32_at(rec, 0x0C, "script command")?,
            bytes::u32_at(rec, 0x10, "script command")?,
            bytes::u32_at(rec, 0x14, "script command")?,
        ],
    })
}

/// Parses `count` loader entries from `data` starting at `offset`.
pub fn parse_loader_table_at(data: &[u8], offset: usize, count: usize) -> Result<Vec<LoaderEntry>> {
    let total = count
        .checked_mul(LOADER_ENTRY_LEN)
        .ok_or(Error::Malformed("loader table size overflow"))?;
    let table = bytes::slice(data, offset, total, "loader table")?;
    let mut entries = Vec::with_capacity(count);
    for chunk in table.chunks_exact(LOADER_ENTRY_LEN) {
        entries.push(LoaderEntry {
            script_ptr: bytes::u32_at(chunk, 0x00, "loader entry")?,
            index_plus_one: bytes::u16_at(chunk, 0x04, "loader entry")?,
            kind: bytes::u16_at(chunk, 0x06, "loader entry")?,
            name_ptr: bytes::u32_at(chunk, 0x08, "loader entry")?,
        });
    }
    Ok(entries)
}

/// Parses the 406-entry loader table from a decompressed ARM9 image.
pub fn parse_loader_table(arm9: &[u8], arm9_ram_addr: u32) -> Result<Vec<LoaderEntry>> {
    let total = LOADER_ENTRY_COUNT * LOADER_ENTRY_LEN;
    let offset = ptr_to_offset(arm9_ram_addr, LOADER_TABLE_ADDR, total, "loader table")?;
    parse_loader_table_at(arm9, offset, LOADER_ENTRY_COUNT)
}

/// Parses `count` bank entries from `data` starting at `offset`.
pub fn parse_bank_table_at(data: &[u8], offset: usize, count: usize) -> Result<Vec<BankEntry>> {
    let total = count
        .checked_mul(BANK_ENTRY_LEN)
        .ok_or(Error::Malformed("bank table size overflow"))?;
    let table = bytes::slice(data, offset, total, "bank table")?;
    let mut entries = Vec::with_capacity(count);
    for chunk in table.chunks_exact(BANK_ENTRY_LEN) {
        entries.push(BankEntry {
            overlay_id: bytes::u32_at(chunk, 0x00, "bank entry")?,
            root_ptr: bytes::u32_at(chunk, 0x04, "bank entry")?,
        });
    }
    Ok(entries)
}

/// Parses the 246-entry bank table from a decompressed ARM9 image.
pub fn parse_bank_table(arm9: &[u8], arm9_ram_addr: u32) -> Result<Vec<BankEntry>> {
    let total = BANK_ENTRY_COUNT * BANK_ENTRY_LEN;
    let offset = ptr_to_offset(arm9_ram_addr, BANK_TABLE_ADDR, total, "bank table")?;
    parse_bank_table_at(arm9, offset, BANK_ENTRY_COUNT)
}

/// Walks a bank overlay's root -> group -> sector -> list hierarchy from `root_ptr`.
pub fn parse_bank_root(overlay: &[u8], overlay_ram_addr: u32, root_ptr: u32) -> Result<BankTable> {
    let root_off = ptr_to_offset(overlay_ram_addr, root_ptr, 8, "bank root")?;
    let group_count = usize::try_from(bytes::u32_at(overlay, root_off, "bank root")?)
        .map_err(|_| Error::Malformed("bank group count"))?;
    if group_count > MAX_GROUPS {
        return Err(Error::TooLarge {
            size: group_count,
            max: MAX_GROUPS,
        });
    }
    let groups_ptr = bytes::u32_at(overlay, root_off + 4, "bank root")?;
    let groups_bytes = group_count
        .checked_mul(8)
        .ok_or(Error::Malformed("bank groups size"))?;
    let groups_off = ptr_to_offset(overlay_ram_addr, groups_ptr, groups_bytes, "bank groups")?;
    let _ = bytes::slice(overlay, groups_off, groups_bytes, "bank groups")?;

    let mut groups = Vec::with_capacity(group_count);
    for g in 0..group_count {
        let ge_off = groups_off + g * 8;
        let sector_count = usize::try_from(bytes::u32_at(overlay, ge_off, "bank group")?)
            .map_err(|_| Error::Malformed("sector count"))?;
        if sector_count > MAX_SECTORS {
            return Err(Error::TooLarge {
                size: sector_count,
                max: MAX_SECTORS,
            });
        }
        let sectors_ptr = bytes::u32_at(overlay, ge_off + 4, "bank group")?;
        let mut sectors = Vec::with_capacity(sector_count);
        if sector_count > 0 {
            let sec_bytes = sector_count
                .checked_mul(SECTOR_RECORD_LEN)
                .ok_or(Error::Malformed("sectors size"))?;
            let sectors_off =
                ptr_to_offset(overlay_ram_addr, sectors_ptr, sec_bytes, "bank sectors")?;
            let _ = bytes::slice(overlay, sectors_off, sec_bytes, "bank sectors")?;
            for s in 0..sector_count {
                let sec_off = sectors_off + s * SECTOR_RECORD_LEN;
                let list_count =
                    usize::try_from(bytes::u32_at(overlay, sec_off + 0x20, "sector record")?)
                        .map_err(|_| Error::Malformed("list count"))?;
                if list_count > MAX_LIST_SCRIPTS {
                    return Err(Error::TooLarge {
                        size: list_count,
                        max: MAX_LIST_SCRIPTS,
                    });
                }
                let mut script_ptrs = Vec::with_capacity(list_count);
                if list_count > 0 {
                    let list_ptr = bytes::u32_at(overlay, sec_off + 0x24, "sector record")?;
                    let list_bytes = list_count
                        .checked_mul(4)
                        .ok_or(Error::Malformed("script list size"))?;
                    let list_off =
                        ptr_to_offset(overlay_ram_addr, list_ptr, list_bytes, "script list")?;
                    let _ = bytes::slice(overlay, list_off, list_bytes, "script list")?;
                    for idx in 0..list_count {
                        let elem_ptr = bytes::u32_at(overlay, list_off + idx * 4, "script list")?;
                        let elem_off =
                            ptr_to_offset(overlay_ram_addr, elem_ptr, 12, "script list element")?;
                        let script_ptr = bytes::u32_at(overlay, elem_off + 8, "list element")?;
                        script_ptrs.push(script_ptr);
                    }
                }
                let actors =
                    parse_sector_list(overlay, overlay_ram_addr, sec_off, 0x00, 16, |rec| {
                        Some(SectorActor {
                            kind: bytes::i16_at(rec, 0x00, "sector actor").ok()?,
                            facing: bytes::u8_at(rec, 0x02, "sector actor").ok()?,
                            x: bytes::i16_at(rec, 0x04, "sector actor").ok()?,
                            y: bytes::i16_at(rec, 0x06, "sector actor").ok()?,
                            script_index: bytes::i16_at(rec, 0x08, "sector actor").ok()?,
                        })
                    });
                let objects =
                    parse_sector_list(overlay, overlay_ram_addr, sec_off, 0x08, 16, |rec| {
                        Some(SectorObject {
                            kind: bytes::i16_at(rec, 0x00, "sector object").ok()?,
                            facing: bytes::u8_at(rec, 0x02, "sector object").ok()?,
                            width: bytes::u8_at(rec, 0x03, "sector object").ok()?,
                            height: bytes::u8_at(rec, 0x04, "sector object").ok()?,
                            x: bytes::i16_at(rec, 0x06, "sector object").ok()?,
                            y: bytes::i16_at(rec, 0x08, "sector object").ok()?,
                            script_index: bytes::i16_at(rec, 0x0A, "sector object").ok()?,
                        })
                    });
                let events =
                    parse_sector_list(overlay, overlay_ram_addr, sec_off, 0x10, 12, |rec| {
                        Some(SectorEvent {
                            width: bytes::i16_at(rec, 0x00, "sector event").ok()?,
                            height: bytes::i16_at(rec, 0x02, "sector event").ok()?,
                            x: bytes::i16_at(rec, 0x04, "sector event").ok()?,
                            y: bytes::i16_at(rec, 0x06, "sector event").ok()?,
                            kind: bytes::u16_at(rec, 0x08, "sector event").ok()?,
                            script_index: bytes::i16_at(rec, 0x0A, "sector event").ok()?,
                        })
                    });
                sectors.push(SectorScripts {
                    group: u16::try_from(g).unwrap_or(u16::MAX),
                    sector: u8::try_from(s).unwrap_or(u8::MAX),
                    script_ptrs,
                    actors,
                    objects,
                    events,
                });
            }
        }
        groups.push(sectors);
    }

    Ok(BankTable { groups })
}

fn parse_sector_list<T, F>(
    overlay: &[u8],
    overlay_ram_addr: u32,
    sec_off: usize,
    pair_off: usize,
    entry_len: usize,
    mut parse_item: F,
) -> Vec<T>
where
    F: FnMut(&[u8]) -> Option<T>,
{
    let Ok(raw_count) = bytes::u32_at(overlay, sec_off + pair_off, "sector list count") else {
        return Vec::new();
    };
    let Ok(count) = usize::try_from(raw_count) else {
        return Vec::new();
    };
    if count == 0 || count > MAX_SECTOR_ENTITIES {
        return Vec::new();
    }
    let Ok(ptr) = bytes::u32_at(overlay, sec_off + pair_off + 4, "sector list ptr") else {
        return Vec::new();
    };
    if ptr == 0 {
        return Vec::new();
    }
    let Some(total) = count.checked_mul(entry_len) else {
        return Vec::new();
    };
    let Ok(off) = ptr_to_offset(overlay_ram_addr, ptr, total, "sector list") else {
        return Vec::new();
    };
    let Ok(table) = bytes::slice(overlay, off, total, "sector list") else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(count);
    for rec in table.chunks_exact(entry_len) {
        if let Some(item) = parse_item(rec) {
            out.push(item);
        }
    }
    out
}

/// Parses commands starting at `script_ptr` inside `mem` (loaded at `ram_addr`).
///
/// Stops after reading a terminating control-flow opcode (`0x00`, `0xEF`, `0xF0`, `0xF1`,
/// `0xF6`) or when `max_commands` is reached. Note that scripts containing branch labels
/// past an early return/suspend (`0xEF`/`0xF0`) can use [`parse_script_commands_until_end`]
/// to include trailing labelled blocks up to `0xF6`/`0x00`.
pub fn parse_script_commands(
    mem: &[u8],
    ram_addr: u32,
    script_ptr: u32,
    max_commands: usize,
) -> Result<Vec<ScriptCommand>> {
    parse_script_inner(mem, ram_addr, script_ptr, max_commands, false)
}

/// Parses commands starting at `script_ptr` up to `0x00`, `0xF6`, or `max_commands`,
/// continuing past `0xEF`/`0xF0`/`0xF1` if the immediately following command is a label (`0xF4`)
/// or if any seen branch/case targets a label not yet defined.
pub fn parse_script_commands_until_end(
    mem: &[u8],
    ram_addr: u32,
    script_ptr: u32,
    max_commands: usize,
) -> Result<Vec<ScriptCommand>> {
    parse_script_inner(mem, ram_addr, script_ptr, max_commands, true)
}

fn parse_script_inner(
    mem: &[u8],
    ram_addr: u32,
    script_ptr: u32,
    max_commands: usize,
    keep_trailing_labels: bool,
) -> Result<Vec<ScriptCommand>> {
    let cap = max_commands.min(MAX_SCRIPT_COMMANDS);
    if cap == 0 {
        return Ok(Vec::new());
    }
    let start = ptr_to_offset(ram_addr, script_ptr, COMMAND_LEN, "script start")?;
    let mut cmds = Vec::new();
    let mut off = start;
    let mut seen_labels: Vec<i16> = Vec::new();
    let mut target_labels: Vec<i16> = Vec::new();

    for _ in 0..cap {
        let slice = bytes::slice(mem, off, COMMAND_LEN, "script command")?;
        let cmd = parse_command(slice)?;
        let op = cmd.opcode;
        if op == 0xF4 {
            seen_labels.push(cmd.param);
        } else if is_label_branch(op) {
            target_labels.push(cmd.param);
        }
        cmds.push(cmd);
        off += COMMAND_LEN;

        if matches!(op, 0x00 | 0xF6) {
            break;
        }
        if matches!(op, 0xEF..=0xF1) {
            if !keep_trailing_labels {
                break;
            }
            let has_unresolved = target_labels.iter().any(|t| !seen_labels.contains(t));
            let next_is_label = bytes::slice(mem, off, COMMAND_LEN, "next cmd")
                .ok()
                .and_then(|s| parse_command(s).ok())
                .is_some_and(|next| next.opcode == 0xF4);
            if !has_unresolved && !next_is_label {
                break;
            }
        }
    }
    Ok(cmds)
}

const fn is_label_branch(op: u8) -> bool {
    matches!(
        op,
        0xB3 | 0xB4
            | 0xB5
            | 0xB6
            | 0xB7
            | 0xB8
            | 0xB9
            | 0xBA
            | 0xBB
            | 0xBC
            | 0xBD
            | 0xBE
            | 0xBF
            | 0xCC
            | 0xCD
            | 0xCE
            | 0xE6
            | 0xE7
    )
}

/// Reads raw inline NUL-terminated bytes referenced by a dialogue/menu [`ScriptCommand`]
/// (`FUN_ov_0000__021421A0` in `docs/re/scripts.md`).
///
/// Word 3 (`cmd.words[0]`) is the base string pointer in `mem`; for `lang_index >= 1`,
/// a `u16` offset is read from words 4–5 (`cmd.words[1..=2]`).
pub fn read_inline_bytes<'a>(
    mem: &'a [u8],
    ram_addr: u32,
    cmd: &ScriptCommand,
    lang_index: usize,
) -> Result<&'a [u8]> {
    let base_ptr = cmd.words[0];
    if base_ptr == 0 {
        return Ok(&[]);
    }
    let extra = if lang_index == 0 {
        0u32
    } else {
        // Languages 1..=4 pack four u16 offsets across words[1] and words[2].
        let idx = lang_index - 1;
        let word_idx = 1 + (idx / 2);
        if word_idx >= cmd.words.len() {
            return Err(Error::invalid(
                "inline string",
                format!("language index {lang_index} out of range"),
            ));
        }
        let word = *cmd.words.get(word_idx).ok_or_else(|| {
            Error::invalid(
                "inline string",
                format!("language index {lang_index} out of range"),
            )
        })?;
        let shift = (idx % 2) * 16;
        (word >> shift) & 0xFFFF
    };
    let ptr = base_ptr
        .checked_add(extra)
        .ok_or(Error::Malformed("inline string pointer overflow"))?;
    let off = ptr_to_offset(ram_addr, ptr, 1, "inline string")?;
    bytes::cstr_at(mem, off, "inline string")
}

/// Reads an inline NUL-terminated string referenced by a dialogue/menu [`ScriptCommand`]
/// (`FUN_ov_0000__021421A0` in `docs/re/scripts.md`).
///
/// Word 3 (`cmd.words[0]`) is the base string pointer in `mem`; for `lang_index >= 1`,
/// a `u16` offset is read from words 4–5 (`cmd.words[1..=2]`).
pub fn read_inline_string(
    mem: &[u8],
    ram_addr: u32,
    cmd: &ScriptCommand,
    lang_index: usize,
) -> Result<String> {
    let raw = read_inline_bytes(mem, ram_addr, cmd, lang_index)?;
    Ok(String::from_utf8_lossy(raw).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_cmd(buf: &mut Vec<u8>, op: u8, arg: u8, param: i16, a: i32, b: i32, words: [u32; 3]) {
        buf.push(op);
        buf.push(arg);
        buf.extend_from_slice(&param.to_le_bytes());
        buf.extend_from_slice(&a.to_le_bytes());
        buf.extend_from_slice(&b.to_le_bytes());
        for w in words {
            buf.extend_from_slice(&w.to_le_bytes());
        }
    }

    #[test]
    fn parses_hand_built_loader_and_commands() {
        let ram = 0x0200_0000u32;
        let mut mem = vec![0u8; 0x200];
        let script_ptr = ram + 0x100;
        let str_ptr = ram + 0x180;

        // Loader entry at offset 0x20.
        mem[0x20..0x24].copy_from_slice(&script_ptr.to_le_bytes());
        mem[0x24..0x26].copy_from_slice(&1u16.to_le_bytes());
        mem[0x26..0x28].copy_from_slice(&2u16.to_le_bytes());
        mem[0x28..0x2C].copy_from_slice(&(ram + 0x40).to_le_bytes());

        let mut script_bytes = Vec::new();
        push_cmd(&mut script_bytes, 0x37, 0, -1, 0, 0, [str_ptr, 6, 0]);
        push_cmd(&mut script_bytes, 0xEF, 0, 0, 0, 0, [0; 3]);
        mem[0x100..0x100 + script_bytes.len()].copy_from_slice(&script_bytes);

        mem[0x180..0x186].copy_from_slice(b"Hello\0");
        mem[0x186..0x18C].copy_from_slice(b"Salut\0");

        let loaders = parse_loader_table_at(&mem, 0x20, 1).unwrap();
        assert_eq!(loaders.len(), 1);
        assert_eq!(loaders[0].script_ptr, script_ptr);
        assert_eq!(loaders[0].kind, 2);

        let cmds = parse_script_commands(&mem, ram, script_ptr, 64).unwrap();
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].opcode, 0x37);
        assert_eq!(cmds[1].opcode, 0xEF);

        assert_eq!(read_inline_string(&mem, ram, &cmds[0], 0).unwrap(), "Hello");
        assert_eq!(read_inline_string(&mem, ram, &cmds[0], 1).unwrap(), "Salut");
    }

    #[test]
    fn parses_hand_built_bank_hierarchy() {
        let ov_ram = 0x0215_D720u32;
        let mut ov = vec![0u8; 0x200];
        // Root at +0x00: 1 group, groups_ptr = ov_ram + 0x10
        ov[0x00..0x04].copy_from_slice(&1u32.to_le_bytes());
        ov[0x04..0x08].copy_from_slice(&(ov_ram + 0x10).to_le_bytes());
        // Group 0 at +0x10: 2 sectors, sectors_ptr = ov_ram + 0x20
        ov[0x10..0x14].copy_from_slice(&2u32.to_le_bytes());
        ov[0x14..0x18].copy_from_slice(&(ov_ram + 0x20).to_le_bytes());
        // Sector 0 at +0x20..+0x48: count = 1 at +0x40, list_ptr = ov_ram + 0x80 at +0x44
        ov[0x40..0x44].copy_from_slice(&1u32.to_le_bytes());
        ov[0x44..0x48].copy_from_slice(&(ov_ram + 0x80).to_le_bytes());
        // Sector 1 at +0x48..+0x70: count = 0
        // List[0] at +0x80 -> element at ov_ram + 0x90
        ov[0x80..0x84].copy_from_slice(&(ov_ram + 0x90).to_le_bytes());
        // Element at +0x90: script_ptr at +0x98 = ov_ram + 0xC0
        let script_ptr = ov_ram + 0xC0;
        ov[0x98..0x9C].copy_from_slice(&script_ptr.to_le_bytes());
        // Script at +0xC0: single 0xF0 suspend
        let mut sc = Vec::new();
        push_cmd(&mut sc, 0xF0, 0, 0, 0, 0, [0; 3]);
        ov[0xC0..0xC0 + sc.len()].copy_from_slice(&sc);

        let table = parse_bank_root(&ov, ov_ram, ov_ram).unwrap();
        assert_eq!(table.groups.len(), 1);
        assert_eq!(table.groups[0].len(), 2);
        assert_eq!(table.groups[0][0].script_ptrs, vec![script_ptr]);
        assert!(table.groups[0][1].script_ptrs.is_empty());
        let cmds = parse_script_commands(&ov, ov_ram, script_ptr, 16).unwrap();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].opcode, 0xF0);
    }

    #[test]
    fn read_inline_bytes_preserves_raw_bytes_and_handles_null_or_oob() {
        let ram = 0x0200_0000u32;
        let mut mem = vec![0u8; 0x100];
        let str_ptr = ram + 0x40;
        // Latin-1 byte 0xE9 ('é') + ~27 + #C4 + NUL for lang 0; "Caf\xE9" for lang 1.
        let lang0 = b"Caf\xE9~27s #C4ok#R\0";
        let lang1 = b"Hallo!\0";
        mem[0x40..0x40 + lang0.len()].copy_from_slice(lang0);
        let lang1_off = 0x40 + lang0.len();
        mem[lang1_off..lang1_off + lang1.len()].copy_from_slice(lang1);

        let cmd = ScriptCommand {
            opcode: 0x37,
            arg: 0,
            param: -1,
            a: 0,
            b: 0,
            words: [str_ptr, lang0.len() as u32, 0],
        };
        assert_eq!(
            read_inline_bytes(&mem, ram, &cmd, 0).unwrap(),
            &lang0[..lang0.len() - 1]
        );
        assert_eq!(
            read_inline_bytes(&mem, ram, &cmd, 1).unwrap(),
            &lang1[..lang1.len() - 1]
        );
        assert!(read_inline_bytes(&mem, ram, &cmd, 5).is_err());

        let null_cmd = ScriptCommand {
            opcode: 0x37,
            arg: 0,
            param: -1,
            a: 0,
            b: 0,
            words: [0, 0, 0],
        };
        assert_eq!(read_inline_bytes(&mem, ram, &null_cmd, 0).unwrap(), b"");
    }

    #[test]
    fn malformed_inputs_return_err_never_panic() {
        assert!(parse_command(&[0u8; 4]).is_err());
        assert!(parse_loader_table_at(&[], 0, 1).is_err());
        assert!(parse_bank_table_at(&[], 0, 1).is_err());
        assert!(parse_bank_root(&[0u8; 4], 0x0215_D720, 0x0215_D720).is_err());
        assert!(parse_bank_root(&[0u8; 16], 0x0215_D720, 0x0200_0000).is_err());
        assert!(parse_script_commands(&[0u8; 8], 0x0200_0000, 0x0200_0000, 8).is_err());
    }

    #[test]
    fn parses_sector_placement_lists_and_ignores_invalid_pointers() {
        let ram = 0x0215_D720u32;
        let mut ov = vec![0u8; 0x200];
        // Root at +0x00: 1 group at +0x10
        ov[0x00..0x04].copy_from_slice(&1u32.to_le_bytes());
        ov[0x04..0x08].copy_from_slice(&(ram + 0x10).to_le_bytes());
        // Group at +0x10: 1 sector at +0x20
        ov[0x10..0x14].copy_from_slice(&1u32.to_le_bytes());
        ov[0x14..0x18].copy_from_slice(&(ram + 0x20).to_le_bytes());

        // Sector at +0x20 (0x28 bytes):
        // +0x00: 1 actor at +0x80
        ov[0x20..0x24].copy_from_slice(&1u32.to_le_bytes());
        ov[0x24..0x28].copy_from_slice(&(ram + 0x80).to_le_bytes());
        // +0x08: 1 object at +0x90
        ov[0x28..0x2C].copy_from_slice(&1u32.to_le_bytes());
        ov[0x2C..0x30].copy_from_slice(&(ram + 0x90).to_le_bytes());
        // +0x10: 1 event at +0xA0
        ov[0x30..0x34].copy_from_slice(&1u32.to_le_bytes());
        ov[0x34..0x38].copy_from_slice(&(ram + 0xA0).to_le_bytes());
        // +0x20: 0 scripts

        // Actor at +0x80 (16 bytes): kind=12, facing=2, x=104, y=80, script=0
        ov[0x80..0x82].copy_from_slice(&12i16.to_le_bytes());
        ov[0x82] = 2;
        ov[0x84..0x86].copy_from_slice(&104i16.to_le_bytes());
        ov[0x86..0x88].copy_from_slice(&80i16.to_le_bytes());
        ov[0x88..0x8A].copy_from_slice(&0i16.to_le_bytes());

        // Object at +0x90 (16 bytes): kind=13, facing=0, w=2, h=2, x=84, y=96, script=1
        ov[0x90..0x92].copy_from_slice(&13i16.to_le_bytes());
        ov[0x92] = 0;
        ov[0x93] = 2;
        ov[0x94] = 2;
        ov[0x96..0x98].copy_from_slice(&84i16.to_le_bytes());
        ov[0x98..0x9A].copy_from_slice(&96i16.to_le_bytes());
        ov[0x9A..0x9C].copy_from_slice(&1i16.to_le_bytes());

        // Event at +0xA0 (12 bytes): w=4, h=2, x=112, y=156, kind=9, script=2
        ov[0xA0..0xA2].copy_from_slice(&4i16.to_le_bytes());
        ov[0xA2..0xA4].copy_from_slice(&2i16.to_le_bytes());
        ov[0xA4..0xA6].copy_from_slice(&112i16.to_le_bytes());
        ov[0xA6..0xA8].copy_from_slice(&156i16.to_le_bytes());
        ov[0xA8..0xAA].copy_from_slice(&9u16.to_le_bytes());
        ov[0xAA..0xAC].copy_from_slice(&2i16.to_le_bytes());

        let parsed = parse_bank_root(&ov, ram, ram).unwrap();
        let sec = &parsed.groups[0][0];
        assert_eq!(
            sec.actors,
            vec![SectorActor {
                kind: 12,
                facing: 2,
                x: 104,
                y: 80,
                script_index: 0,
            }]
        );
        assert_eq!(
            sec.objects,
            vec![SectorObject {
                kind: 13,
                facing: 0,
                width: 2,
                height: 2,
                x: 84,
                y: 96,
                script_index: 1,
            }]
        );
        assert_eq!(
            sec.events,
            vec![SectorEvent {
                width: 4,
                height: 2,
                x: 112,
                y: 156,
                kind: 9,
                script_index: 2,
            }]
        );

        // Bad actor pointer should degrade safely to an empty actor list without failing.
        ov[0x24..0x28].copy_from_slice(&0x0100_0000u32.to_le_bytes());
        let degraded = parse_bank_root(&ov, ram, ram).unwrap();
        assert!(degraded.groups[0][0].actors.is_empty());
        assert_eq!(degraded.groups[0][0].objects.len(), 1);
    }
}
