//! Original Nintendo DS save importer for Pokémon Mystery Dungeon: Blue Rescue Team (#536).
//!
//! Layout and validation rules follow [`docs/formats/save.md`](../../../docs/formats/save.md):
//! - Raw flash is 256 KiB ([`RAW_SAVE_LEN`]); `.dsv` files append a 122-byte DeSmuME footer.
//! - Main save block ([`MAIN_BLOCK_LEN`] = `0x57D8` bytes) appears twice: Copy A at `0x0000`
//!   and Copy B at `0x6000`.
//! - Copy A checksum failure falls back to Copy B, while a Copy A checksum pass with a bad
//!   magic (`+0x414 != 0x06061320`) fails immediately without trying Copy B (`ReadSaveFromPak`).

use std::fmt;

use rescue_sim::items::{BAG_SLOTS, Bag, Item, MONEY_CAP};
use rescue_sim::state::{GameState, ItemsResume, Resume, Snapshot};

use crate::SaveError;

/// Raw 2 Mbit flash size (`InitFlash`, `020190CC`).
pub const RAW_SAVE_LEN: usize = 0x4_0000;
/// Size of one main save block (`WriteSavetoPak`, `0202A53C`).
pub const MAIN_BLOCK_LEN: usize = 0x57D8;
/// Byte offset of Copy A in the flash image (sectors 0–5).
pub const COPY_A_OFFSET: usize = 0x0000;
/// Byte offset of Copy B in the flash image (sectors 6–11).
pub const COPY_B_OFFSET: usize = 0x6000;

/// Expected magic word at `+0x414` in Blue's main save block.
pub const MAGIC: u32 = 0x0606_1320;
/// Offset and size of the raw global script variables block.
pub const SCRIPT_VARS_OFFSET: usize = 0x0004;
pub const SCRIPT_VARS_LEN: usize = 0x0400;
/// Expected `VERSION` word at `+0x004` (`RestoreGlobalScriptVars`, `0201F81C`).
pub const SCRIPT_VARS_VERSION: u32 = 30;
/// Offset of the bit-packed section payload inside the main block.
pub const SECTIONS_OFFSET: usize = 0x044C;

/// Section offsets relative to [`SECTIONS_OFFSET`] and their byte sizes.
pub const SECTION_POKEMON_OFFSET: usize = 0x0000;
pub const SECTION_POKEMON_LEN: usize = 0x4650;
pub const SECTION_INVENTORY_OFFSET: usize = 0x48A8;
pub const SECTION_INVENTORY_LEN: usize = 0x01D8;
pub const SECTION_FRIEND_AREAS_OFFSET: usize = 0x4A90;
pub const SECTION_FRIEND_AREAS_LEN: usize = 0x0008;

/// Number of roster records (`0x19D`) and active team block slots in `SaveRecruitedPokemon`.
pub const ROSTER_RECORDS: usize = 413;
pub const TEAM_BLOCK_SLOTS: usize = 4;
/// Number of 10-bit item storage counts (`+0x3C` in `RestoreTeamInventory`).
pub const STORAGE_SLOTS: usize = 240;
/// Number of 1-bit friend area flags (`02008CB0`).
pub const FRIEND_AREA_COUNT: usize = 58;

/// Which redundant copy in the DS flash image was loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveCopy {
    A,
    B,
}

/// Errors produced while reading or validating an original DS save image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DsSaveError {
    /// Input is shorter than one [`MAIN_BLOCK_LEN`] block.
    TooShort { actual: usize },
    /// Both Copy A and Copy B (if present) are blank (`0xFF` filled).
    Blank,
    /// Checksums failed on Copy A and (when present) Copy B.
    BadChecksum {
        copy_a_expected: u32,
        copy_a_actual: u32,
        copy_b_expected: Option<u32>,
        copy_b_actual: Option<u32>,
    },
    /// Magic word at `+0x414` did not match [`MAGIC`].
    BadMagic(u32),
    /// Global script-variable `VERSION` word at `+0x004` was not [`SCRIPT_VARS_VERSION`].
    BadScriptVersion(u32),
    /// A bit-packed section ended before all expected fields were read.
    TruncatedSection(&'static str),
}

impl fmt::Display for DsSaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort { actual } => write!(
                f,
                "DS save image is too short ({actual} bytes, need at least {MAIN_BLOCK_LEN})"
            ),
            Self::Blank => write!(f, "DS save image is blank (all 0xFF)"),
            Self::BadChecksum {
                copy_a_expected,
                copy_a_actual,
                copy_b_expected,
                copy_b_actual,
            } => write!(
                f,
                "DS save checksum mismatch (copy A got {copy_a_actual:#010x}, expected {copy_a_expected:#010x}; copy B: {copy_b_actual:?} vs {copy_b_expected:?})"
            ),
            Self::BadMagic(m) => write!(
                f,
                "DS save magic mismatch ({m:#010x}, expected {MAGIC:#010x})"
            ),
            Self::BadScriptVersion(v) => write!(
                f,
                "DS save script VERSION mismatch ({v}, expected {SCRIPT_VARS_VERSION})"
            ),
            Self::TruncatedSection(s) => write!(f, "DS save section `{s}` is truncated"),
        }
    }
}

impl std::error::Error for DsSaveError {}

/// One 20-bit move entry inside a [`DsPokemon`] record (`020094A0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DsMove {
    pub flags: u8,
    pub id: u16,
    pub ginseng: u8,
}

/// One bit-packed Pokémon record (`WritePoke1Bits` `02003E1C` / `FUN_02003CD8`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DsPokemon {
    /// For team block entries: the 1-bit active flag; for roster entries: `level != 0`.
    pub active: bool,
    pub level: u8,
    pub species: u16,
    pub dungeon_x: u8,
    pub dungeon_y: u8,
    pub unk_c: [u8; 2],
    pub iq: u16,
    pub max_hp: u16,
    pub attack: [u8; 2],
    pub defence: [u8; 2],
    pub exp: u32,
    pub iq_skills: u32,
    pub tactic: u8,
    pub held_item_id: u8,
    pub held_item_qty: u8,
    pub moves: [DsMove; 4],
    pub name: [u8; 10],
}

/// Decoded `RestoreTeamInventory` (`020068AC`) section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DsInventory {
    pub bag: [Item; BAG_SLOTS],
    pub storage: Vec<u16>,
    pub shop: [(u8, u8); 8],
    pub wares: [(u8, u8); 4],
    pub money: u32,
    pub savings: u32,
}

impl Default for DsInventory {
    fn default() -> Self {
        Self {
            bag: [Item::default(); BAG_SLOTS],
            storage: vec![0; STORAGE_SLOTS],
            shop: [(0, 0); 8],
            wares: [(0, 0); 4],
            money: 0,
            savings: 0,
        }
    }
}

/// Decoded main save from an original Blue Rescue Team DS flash/DSV image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DsSave {
    pub copy: SaveCopy,
    pub checksum: u32,
    pub script_vars: [u8; SCRIPT_VARS_LEN],
    pub internal_name: [u8; 16],
    pub session_nonce: u32,
    pub save_kind: u32,
    pub global_rng: u32,
    pub language: u32,
    pub section_results: [i32; 9],
    /// Valid recruited Pokémon records (`level != 0`, matching `FUN_02003CD8`).
    pub roster: Vec<DsPokemon>,
    /// The 4 team-block records (`SaveRecruitedPokemon` second loop).
    pub team: [DsPokemon; TEAM_BLOCK_SLOTS],
    pub team_indices: [u16; 6],
    pub leader_index: u16,
    pub inventory: DsInventory,
    pub friend_areas: [bool; FRIEND_AREA_COUNT],
}

/// One field or section present in the DS save that has no native sim field yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportGap {
    pub field: &'static str,
    pub detail: String,
}

/// Result of importing a [`DsSave`] into native [`GameState`] plus unmapped data and gap notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportReport {
    pub state: GameState,
    pub snapshot: Snapshot,
    pub resume: Resume,
    pub roster: Vec<DsPokemon>,
    pub active_team: Vec<DsPokemon>,
    pub story_vars: [u8; SCRIPT_VARS_LEN],
    pub gaps: Vec<ImportGap>,
}

/// Computes Blue's wrapping 32-bit word sum over words `1..N` (`CalculateChecksum`, `02029FD4`).
#[must_use]
pub fn checksum(block: &[u8]) -> Option<u32> {
    if block.len() < MAIN_BLOCK_LEN || !MAIN_BLOCK_LEN.is_multiple_of(4) {
        return None;
    }
    let mut sum = 0u32;
    for chunk in block[4..MAIN_BLOCK_LEN].chunks_exact(4) {
        sum = sum.wrapping_add(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Some(sum)
}

fn u32_le(slice: &[u8], offset: usize) -> Option<u32> {
    let b = slice.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn is_blank(block: &[u8]) -> bool {
    block.iter().all(|&b| b == 0xFF)
}

/// Reads and validates an original DS save image (raw flash, `.dsv` with footer, or single block).
pub fn read(bytes: &[u8]) -> Result<DsSave, DsSaveError> {
    let copy_a = bytes
        .get(COPY_A_OFFSET..COPY_A_OFFSET + MAIN_BLOCK_LEN)
        .ok_or(DsSaveError::TooShort {
            actual: bytes.len(),
        })?;
    let copy_b = bytes.get(COPY_B_OFFSET..COPY_B_OFFSET + MAIN_BLOCK_LEN);

    if is_blank(copy_a) && copy_b.is_none_or(is_blank) {
        return Err(DsSaveError::Blank);
    }

    let a_expected = u32_le(copy_a, 0).unwrap_or(0);
    let a_actual = checksum(copy_a).unwrap_or(0);
    let (copy, block, stored_sum) = if a_expected == a_actual {
        (SaveCopy::A, copy_a, a_expected)
    } else if let Some(b_slice) = copy_b {
        let b_expected = u32_le(b_slice, 0).unwrap_or(0);
        let b_actual = checksum(b_slice).unwrap_or(0);
        if b_expected == b_actual {
            (SaveCopy::B, b_slice, b_expected)
        } else {
            return Err(DsSaveError::BadChecksum {
                copy_a_expected: a_expected,
                copy_a_actual: a_actual,
                copy_b_expected: Some(b_expected),
                copy_b_actual: Some(b_actual),
            });
        }
    } else {
        return Err(DsSaveError::BadChecksum {
            copy_a_expected: a_expected,
            copy_a_actual: a_actual,
            copy_b_expected: None,
            copy_b_actual: None,
        });
    };

    let magic = u32_le(block, 0x414).unwrap_or(0);
    if magic != MAGIC {
        return Err(DsSaveError::BadMagic(magic));
    }

    let script_version = u32_le(block, SCRIPT_VARS_OFFSET).unwrap_or(0);
    if script_version != SCRIPT_VARS_VERSION {
        return Err(DsSaveError::BadScriptVersion(script_version));
    }

    let mut script_vars = [0u8; SCRIPT_VARS_LEN];
    script_vars.copy_from_slice(&block[SCRIPT_VARS_OFFSET..SCRIPT_VARS_OFFSET + SCRIPT_VARS_LEN]);

    let mut internal_name = [0u8; 16];
    internal_name.copy_from_slice(&block[0x404..0x414]);

    let session_nonce = u32_le(block, 0x418).unwrap_or(0);
    let save_kind = u32_le(block, 0x41C).unwrap_or(0);
    let global_rng = u32_le(block, 0x420).unwrap_or(0);
    let language = u32_le(block, 0x424).unwrap_or(0);

    let mut section_results = [0i32; 9];
    for (i, slot) in section_results.iter_mut().enumerate() {
        *slot = u32_le(block, 0x428 + i * 4).unwrap_or(0) as i32;
    }

    let sections = &block[SECTIONS_OFFSET..];
    let (roster, team, team_indices, leader_index) = read_pokemon_section(
        sections
            .get(SECTION_POKEMON_OFFSET..SECTION_POKEMON_OFFSET + SECTION_POKEMON_LEN)
            .ok_or(DsSaveError::TruncatedSection("recruited_pokemon"))?,
    )?;
    let inventory = read_inventory_section(
        sections
            .get(SECTION_INVENTORY_OFFSET..SECTION_INVENTORY_OFFSET + SECTION_INVENTORY_LEN)
            .ok_or(DsSaveError::TruncatedSection("team_inventory"))?,
    )?;
    let friend_areas = read_friend_areas_section(
        sections
            .get(
                SECTION_FRIEND_AREAS_OFFSET..SECTION_FRIEND_AREAS_OFFSET + SECTION_FRIEND_AREAS_LEN,
            )
            .ok_or(DsSaveError::TruncatedSection("friend_areas"))?,
    )?;

    Ok(DsSave {
        copy,
        checksum: stored_sum,
        script_vars,
        internal_name,
        session_nonce,
        save_kind,
        global_rng,
        language,
        section_results,
        roster,
        team,
        team_indices,
        leader_index,
        inventory,
        friend_areas,
    })
}

impl DsSave {
    /// Maps this DS save to a native [`GameState`] and records fields with no native slot as gaps.
    pub fn to_native(&self) -> Result<ImportReport, SaveError> {
        let snapshot = Snapshot {
            global: self.global_rng,
            run_seed: self.global_rng,
            floors_entered: 0,
            dungeon: None,
            floors: Vec::new(),
        };
        let money = i32::try_from(self.inventory.money)
            .unwrap_or(MONEY_CAP)
            .clamp(0, MONEY_CAP);
        let resume = Resume {
            chance_asleep: Vec::new(),
            dungeon: None,
            items: ItemsResume {
                bag: Bag {
                    slots: self.inventory.bag,
                    money,
                },
                ..ItemsResume::default()
            },
            ..Resume::default()
        };
        let state = GameState::restore_with(&snapshot, &resume).map_err(SaveError::Restore)?;

        let active_team: Vec<DsPokemon> = self.team.iter().filter(|p| p.active).cloned().collect();
        let mut gaps = Vec::new();
        if !self.roster.is_empty() || !active_team.is_empty() {
            gaps.push(ImportGap {
                field: "roster",
                detail: format!(
                    "{} recruited Pokémon and {} team-block Pokémon decoded, but GameState has no out-of-dungeon roster",
                    self.roster.len(),
                    active_team.len()
                ),
            });
        }
        gaps.push(ImportGap {
            field: "story_vars",
            detail: "0x400-byte raw global script-variable block has no native field on GameState"
                .to_owned(),
        });
        if self.inventory.savings > 0 {
            gaps.push(ImportGap {
                field: "savings",
                detail: format!(
                    "bank savings ({}) has no native field on Bag/Resume",
                    self.inventory.savings
                ),
            });
        }
        let stored_items: usize = self.inventory.storage.iter().filter(|&&c| c > 0).count();
        if stored_items > 0 {
            gaps.push(ImportGap {
                field: "storage",
                detail: format!(
                    "{stored_items} non-empty Kangaskhan storage entries have no native field"
                ),
            });
        }
        if self.inventory.shop.iter().any(|&(id, _)| id != 0)
            || self.inventory.wares.iter().any(|&(id, _)| id != 0)
        {
            gaps.push(ImportGap {
                field: "kecleon_shop",
                detail: "town Kecleon shop/wares stock has no native field".to_owned(),
            });
        }
        let owned_areas = self.friend_areas.iter().filter(|&&owned| owned).count();
        if owned_areas > 0 {
            gaps.push(ImportGap {
                field: "friend_areas",
                detail: format!("{owned_areas} unlocked friend areas have no native field"),
            });
        }
        if self.save_kind == 2 {
            gaps.push(ImportGap {
                field: "quicksave",
                detail: "save_kind == 2 (suspended dungeon in sectors 16..=20 is not imported)"
                    .to_owned(),
            });
        }
        gaps.push(ImportGap {
            field: "unparsed_sections",
            detail:
                "Poke2, rescue_team_info, adventure_data, 4B98, and mail sections are not decoded"
                    .to_owned(),
        });

        Ok(ImportReport {
            state,
            snapshot,
            resume,
            roster: self.roster.clone(),
            active_team,
            story_vars: self.script_vars,
            gaps,
        })
    }
}

/// Panic-free LSB-first bit reader matching Blue's `ReadBits`.
struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_u32(&mut self, bits: u8, section: &'static str) -> Result<u32, DsSaveError> {
        let mut out = 0u32;
        for shift in 0..usize::from(bits) {
            let byte_idx = self.bit_pos / 8;
            let bit_idx = self.bit_pos % 8;
            let byte = *self
                .data
                .get(byte_idx)
                .ok_or(DsSaveError::TruncatedSection(section))?;
            if (byte >> bit_idx) & 1 != 0 {
                out |= 1u32 << shift;
            }
            self.bit_pos += 1;
        }
        Ok(out)
    }

    fn read_u8(&mut self, bits: u8, section: &'static str) -> Result<u8, DsSaveError> {
        Ok(self.read_u32(bits, section)? as u8)
    }

    fn read_u16(&mut self, bits: u8, section: &'static str) -> Result<u16, DsSaveError> {
        Ok(self.read_u32(bits, section)? as u16)
    }
}

fn read_poke1(r: &mut BitReader<'_>, active: Option<bool>) -> Result<DsPokemon, DsSaveError> {
    const SEC: &str = "recruited_pokemon";
    let level = r.read_u8(7, SEC)?;
    let species = r.read_u16(9, SEC)?;
    let dungeon_x = r.read_u8(7, SEC)?;
    let dungeon_y = r.read_u8(7, SEC)?;
    let unk_c = [r.read_u8(7, SEC)?, r.read_u8(7, SEC)?];
    let iq = r.read_u16(10, SEC)?;
    let max_hp = r.read_u16(10, SEC)?;
    let attack = [r.read_u8(8, SEC)?, r.read_u8(8, SEC)?];
    let defence = [r.read_u8(8, SEC)?, r.read_u8(8, SEC)?];
    let exp = r.read_u32(24, SEC)?;
    let iq_skills = r.read_u32(24, SEC)?;
    let tactic = r.read_u8(4, SEC)?;
    let held_item_id = r.read_u8(8, SEC)?;
    let held_item_qty = r.read_u8(7, SEC)?;
    let mut moves = [DsMove::default(); 4];
    for mv in &mut moves {
        mv.flags = r.read_u8(4, SEC)?;
        mv.id = r.read_u16(9, SEC)?;
        mv.ginseng = r.read_u8(7, SEC)?;
    }
    let mut name = [0u8; 10];
    for b in &mut name {
        *b = r.read_u8(8, SEC)?;
    }
    Ok(DsPokemon {
        active: active.unwrap_or(level != 0),
        level,
        species,
        dungeon_x,
        dungeon_y,
        unk_c,
        iq,
        max_hp,
        attack,
        defence,
        exp,
        iq_skills,
        tactic,
        held_item_id,
        held_item_qty,
        moves,
        name,
    })
}

type PokemonSection = (Vec<DsPokemon>, [DsPokemon; TEAM_BLOCK_SLOTS], [u16; 6], u16);

fn read_pokemon_section(data: &[u8]) -> Result<PokemonSection, DsSaveError> {
    const SEC: &str = "recruited_pokemon";
    let mut r = BitReader::new(data);
    let mut roster = Vec::new();
    for _ in 0..ROSTER_RECORDS {
        let mon = read_poke1(&mut r, None)?;
        if mon.active {
            roster.push(mon);
        }
    }
    let mut team: [DsPokemon; TEAM_BLOCK_SLOTS] = Default::default();
    for slot in &mut team {
        let active = r.read_u8(1, SEC)? != 0;
        *slot = read_poke1(&mut r, Some(active))?;
    }
    let mut team_indices = [0u16; 6];
    for idx in &mut team_indices {
        *idx = r.read_u16(16, SEC)?;
    }
    let leader_index = r.read_u16(16, SEC)?;
    Ok((roster, team, team_indices, leader_index))
}

fn read_inventory_section(data: &[u8]) -> Result<DsInventory, DsSaveError> {
    const SEC: &str = "team_inventory";
    let mut r = BitReader::new(data);
    let mut bag = [Item::default(); BAG_SLOTS];
    for slot in &mut bag {
        slot.flags = r.read_u8(8, SEC)?;
        slot.qty = r.read_u8(7, SEC)?;
        slot.id = r.read_u8(8, SEC)?;
    }
    let mut storage = Vec::with_capacity(STORAGE_SLOTS);
    for _ in 0..STORAGE_SLOTS {
        storage.push(r.read_u16(10, SEC)?);
    }
    let mut shop = [(0u8, 0u8); 8];
    for entry in &mut shop {
        *entry = (r.read_u8(8, SEC)?, r.read_u8(7, SEC)?);
    }
    let mut wares = [(0u8, 0u8); 4];
    for entry in &mut wares {
        *entry = (r.read_u8(8, SEC)?, r.read_u8(7, SEC)?);
    }
    let money = r.read_u32(24, SEC)?;
    let savings = r.read_u32(24, SEC)?;
    Ok(DsInventory {
        bag,
        storage,
        shop,
        wares,
        money,
        savings,
    })
}

fn read_friend_areas_section(data: &[u8]) -> Result<[bool; FRIEND_AREA_COUNT], DsSaveError> {
    const SEC: &str = "friend_areas";
    let mut r = BitReader::new(data);
    let mut areas = [false; FRIEND_AREA_COUNT];
    for flag in &mut areas {
        *flag = r.read_u8(1, SEC)? != 0;
    }
    Ok(areas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rescue_sim::items::FLAG_EXISTS;

    struct BitWriter {
        buf: Vec<u8>,
        bit_pos: usize,
    }

    impl BitWriter {
        fn new(byte_len: usize) -> Self {
            Self {
                buf: vec![0u8; byte_len],
                bit_pos: 0,
            }
        }

        fn write_u32(&mut self, value: u32, bits: u8) {
            for shift in 0..usize::from(bits) {
                if (value >> shift) & 1 != 0 {
                    self.buf[self.bit_pos / 8] |= 1 << (self.bit_pos % 8);
                }
                self.bit_pos += 1;
            }
        }
    }

    fn write_poke1(w: &mut BitWriter, mon: &DsPokemon) {
        w.write_u32(u32::from(mon.level), 7);
        w.write_u32(u32::from(mon.species), 9);
        w.write_u32(u32::from(mon.dungeon_x), 7);
        w.write_u32(u32::from(mon.dungeon_y), 7);
        w.write_u32(u32::from(mon.unk_c[0]), 7);
        w.write_u32(u32::from(mon.unk_c[1]), 7);
        w.write_u32(u32::from(mon.iq), 10);
        w.write_u32(u32::from(mon.max_hp), 10);
        w.write_u32(u32::from(mon.attack[0]), 8);
        w.write_u32(u32::from(mon.attack[1]), 8);
        w.write_u32(u32::from(mon.defence[0]), 8);
        w.write_u32(u32::from(mon.defence[1]), 8);
        w.write_u32(mon.exp, 24);
        w.write_u32(mon.iq_skills, 24);
        w.write_u32(u32::from(mon.tactic), 4);
        w.write_u32(u32::from(mon.held_item_id), 8);
        w.write_u32(u32::from(mon.held_item_qty), 7);
        for mv in &mon.moves {
            w.write_u32(u32::from(mv.flags), 4);
            w.write_u32(u32::from(mv.id), 9);
            w.write_u32(u32::from(mv.ginseng), 7);
        }
        for &b in &mon.name {
            w.write_u32(u32::from(b), 8);
        }
    }

    fn sample_block() -> Vec<u8> {
        let mut block = vec![0u8; MAIN_BLOCK_LEN];
        block[SCRIPT_VARS_OFFSET..SCRIPT_VARS_OFFSET + 4]
            .copy_from_slice(&SCRIPT_VARS_VERSION.to_le_bytes());
        block[0x10] = 3; // arbitrary story variable
        block[0x404..0x414].copy_from_slice(b"POKE_DUNGEON_E01");
        block[0x414..0x418].copy_from_slice(&MAGIC.to_le_bytes());
        block[0x418..0x41C].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        block[0x41C..0x420].copy_from_slice(&1u32.to_le_bytes());
        block[0x420..0x424].copy_from_slice(&0xCAFE_BABEu32.to_le_bytes());
        block[0x424..0x428].copy_from_slice(&0u32.to_le_bytes());

        // Recruited Pokémon section.
        let mut pw = BitWriter::new(SECTION_POKEMON_LEN);
        let mut starter = DsPokemon {
            active: true,
            level: 5,
            species: 25,
            dungeon_x: 1,
            dungeon_y: 2,
            unk_c: [3, 4],
            iq: 12,
            max_hp: 30,
            attack: [10, 11],
            defence: [8, 9],
            exp: 120,
            iq_skills: 0x45,
            tactic: 1,
            held_item_id: 0x46,
            held_item_qty: 1,
            moves: [
                DsMove {
                    flags: 1,
                    id: 0x54,
                    ginseng: 2,
                },
                DsMove::default(),
                DsMove::default(),
                DsMove::default(),
            ],
            name: *b"PIKACHU\0\0\0",
        };
        write_poke1(&mut pw, &starter);
        let empty = DsPokemon::default();
        for _ in 1..ROSTER_RECORDS {
            write_poke1(&mut pw, &empty);
        }
        // Team block slot 0 active.
        pw.write_u32(1, 1);
        starter.level = 6;
        write_poke1(&mut pw, &starter);
        for _ in 1..TEAM_BLOCK_SLOTS {
            pw.write_u32(0, 1);
            write_poke1(&mut pw, &empty);
        }
        for i in 0..6u32 {
            pw.write_u32(i, 16);
        }
        pw.write_u32(0, 16);
        block[SECTIONS_OFFSET + SECTION_POKEMON_OFFSET
            ..SECTIONS_OFFSET + SECTION_POKEMON_OFFSET + SECTION_POKEMON_LEN]
            .copy_from_slice(&pw.buf);

        // Team inventory section.
        let mut iw = BitWriter::new(SECTION_INVENTORY_LEN);
        iw.write_u32(u32::from(FLAG_EXISTS), 8);
        iw.write_u32(1, 7);
        iw.write_u32(0x46, 8);
        for _ in 1..BAG_SLOTS {
            iw.write_u32(0, 23);
        }
        for s in 0..STORAGE_SLOTS {
            iw.write_u32(if s == 3 { 7 } else { 0 }, 10);
        }
        for _ in 0..8 {
            iw.write_u32(0, 15);
        }
        for _ in 0..4 {
            iw.write_u32(0, 15);
        }
        iw.write_u32(1234, 24); // money
        iw.write_u32(5000, 24); // savings
        block[SECTIONS_OFFSET + SECTION_INVENTORY_OFFSET
            ..SECTIONS_OFFSET + SECTION_INVENTORY_OFFSET + SECTION_INVENTORY_LEN]
            .copy_from_slice(&iw.buf);

        // Friend areas section.
        let mut fw = BitWriter::new(SECTION_FRIEND_AREAS_LEN);
        for i in 0..FRIEND_AREA_COUNT {
            fw.write_u32(u32::from(i == 0 || i == 57), 1);
        }
        block[SECTIONS_OFFSET + SECTION_FRIEND_AREAS_OFFSET
            ..SECTIONS_OFFSET + SECTION_FRIEND_AREAS_OFFSET + SECTION_FRIEND_AREAS_LEN]
            .copy_from_slice(&fw.buf);

        let sum = checksum(&block).unwrap();
        block[0..4].copy_from_slice(&sum.to_le_bytes());
        block
    }

    fn flash_with(copy_a: &[u8], copy_b: &[u8]) -> Vec<u8> {
        let mut flash = vec![0xFFu8; RAW_SAVE_LEN];
        flash[COPY_A_OFFSET..COPY_A_OFFSET + MAIN_BLOCK_LEN].copy_from_slice(copy_a);
        flash[COPY_B_OFFSET..COPY_B_OFFSET + MAIN_BLOCK_LEN].copy_from_slice(copy_b);
        flash
    }

    #[test]
    fn valid_copy_a_decodes_and_maps_to_native_with_gaps() {
        let block = sample_block();
        let flash = flash_with(&block, &vec![0xFFu8; MAIN_BLOCK_LEN]);
        let save = read(&flash).unwrap();
        assert_eq!(save.copy, SaveCopy::A);
        assert_eq!(save.global_rng, 0xCAFE_BABE);
        assert_eq!(save.roster.len(), 1);
        assert_eq!(save.roster[0].species, 25);
        assert_eq!(save.roster[0].moves[0].id, 0x54);
        assert_eq!(save.team[0].level, 6);
        assert_eq!(save.inventory.bag[0], Item::new(0x46, 1));
        assert_eq!(save.inventory.storage[3], 7);
        assert_eq!(save.inventory.money, 1234);
        assert_eq!(save.inventory.savings, 5000);
        assert!(save.friend_areas[0] && save.friend_areas[57] && !save.friend_areas[1]);

        let report = save.to_native().unwrap();
        assert_eq!(report.snapshot.global, 0xCAFE_BABE);
        assert_eq!(report.resume.items.bag.slots[0], Item::new(0x46, 1));
        assert_eq!(report.resume.items.bag.money, 1234);
        assert_eq!(report.story_vars[0x10 - SCRIPT_VARS_OFFSET], 3);
        let gap_fields: Vec<&str> = report.gaps.iter().map(|g| g.field).collect();
        assert!(gap_fields.contains(&"roster"));
        assert!(gap_fields.contains(&"story_vars"));
        assert!(gap_fields.contains(&"savings"));
        assert!(gap_fields.contains(&"storage"));
        assert!(gap_fields.contains(&"friend_areas"));
        assert!(gap_fields.contains(&"unparsed_sections"));
    }

    #[test]
    fn corrupt_copy_a_falls_back_to_valid_copy_b() {
        let good = sample_block();
        let mut bad = good.clone();
        bad[0x500] ^= 0x01;
        let flash = flash_with(&bad, &good);
        let save = read(&flash).unwrap();
        assert_eq!(save.copy, SaveCopy::B);
    }

    #[test]
    fn zeroed_copy_a_fails_on_magic_without_copy_b_fallback() {
        let good = sample_block();
        let zeroed = vec![0u8; MAIN_BLOCK_LEN];
        let flash = flash_with(&zeroed, &good);
        assert_eq!(read(&flash), Err(DsSaveError::BadMagic(0)));
    }

    #[test]
    fn blank_flash_and_bad_script_version_are_rejected() {
        let blank = vec![0xFFu8; RAW_SAVE_LEN];
        assert_eq!(read(&blank), Err(DsSaveError::Blank));

        let mut bad_ver = sample_block();
        bad_ver[SCRIPT_VARS_OFFSET..SCRIPT_VARS_OFFSET + 4].copy_from_slice(&29u32.to_le_bytes());
        let sum = checksum(&bad_ver).unwrap();
        bad_ver[0..4].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(read(&bad_ver), Err(DsSaveError::BadScriptVersion(29)));
    }

    proptest! {
        #[test]
        fn any_bytes_do_not_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            if let Ok(save) = read(&bytes) {
                let _ = save.to_native();
            }
        }

        #[test]
        fn mutated_block_does_not_panic(idx in 0usize..MAIN_BLOCK_LEN, xor in 1u8..=255) {
            let mut block = sample_block();
            block[idx] ^= xor;
            if let Ok(save) = read(&block) {
                let _ = save.to_native();
            }
        }
    }

    #[test]
    fn imports_real_ds_save_when_configured() {
        let Some(path) = std::env::var_os("RESCUE_DS_SAVE") else {
            println!("SKIPPED: set RESCUE_DS_SAVE to run the real DS save import test");
            return;
        };
        let bytes = std::fs::read(&path).expect("read RESCUE_DS_SAVE");
        let ds = read(&bytes).expect("parse real DS save");
        let report = ds.to_native().expect("map DS save to native");
        let round_trip = crate::load(&crate::write_run(&report.state)).expect("RSAV round-trip");
        assert_eq!(round_trip, report.state);
    }
}
