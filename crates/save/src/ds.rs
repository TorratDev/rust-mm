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
use rescue_sim::progression::{
    IQ_CAP, Progression, RosterMember, SAVINGS_CAP, STORAGE_ITEM_CAP, SuspendedDungeon,
    derive_iq_skills,
};
use rescue_sim::state::{GameState, ItemsResume, MoveSlot, Resume, Snapshot};

use crate::SaveError;

/// Raw 2 Mbit flash size (`InitFlash`, `020190CC`).
pub const RAW_SAVE_LEN: usize = 0x4_0000;
/// Size of one main save block (`WriteSavetoPak`, `0202A53C`).
pub const MAIN_BLOCK_LEN: usize = 0x57D8;
/// Byte offset of Copy A in the flash image (sectors 0–5).
pub const COPY_A_OFFSET: usize = 0x0000;
/// Byte offset of Copy B in the flash image (sectors 6–11).
pub const COPY_B_OFFSET: usize = 0x6000;
/// Byte offset and size of the suspended dungeon quicksave (`sectors 16..=20`, `ov_0001::0219A268`).
pub const QUICKSAVE_OFFSET: usize = 0x1_0000;
pub const QUICKSAVE_LEN: usize = 0x4800;
/// Byte offset and size of the status marker sector (`sector 0x1F`).
pub const MARKER_OFFSET: usize = 0x1_F000;
pub const MARKER_LEN: usize = 0x0800;
/// Status marker values (`0201E3C0`, `0202B310`, `0202B324`).
pub const MARKER_VALID: u32 = 0x000F_1207;
pub const MARKER_INVALID: u32 = 0x000F_1208;
pub const MARKER_NONE: u32 = 0x000F_1209;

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
pub const SECTION_POKE2_OFFSET: usize = 0x4650;
pub const SECTION_POKE2_LEN: usize = 0x0258;
pub const SECTION_INVENTORY_OFFSET: usize = 0x48A8;
pub const SECTION_INVENTORY_LEN: usize = 0x01D8;
pub const SECTION_RESCUE_TEAM_INFO_OFFSET: usize = 0x4A80;
pub const SECTION_RESCUE_TEAM_INFO_LEN: usize = 0x0010;
pub const SECTION_FRIEND_AREAS_OFFSET: usize = 0x4A90;
pub const SECTION_FRIEND_AREAS_LEN: usize = 0x0008;
pub const SECTION_ADVENTURE_DATA_OFFSET: usize = 0x4A98;
pub const SECTION_ADVENTURE_DATA_LEN: usize = 0x0100;
pub const SECTION_4B98_OFFSET: usize = 0x4B98;
pub const SECTION_4B98_LEN: usize = 0x0594;
pub const SECTION_MAIL_OFFSET: usize = 0x512C;
pub const SECTION_MAIL_LEN: usize = 0x0221;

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

/// Decoded `RestorePoke2s` (`020038AC`) section (`0x258` bytes).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DsPoke2Section {
    pub raw: Vec<u8>,
}

/// Decoded `ReadRescueTeamInfo` (`020086CC`) section (121 bits).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DsRescueTeamInfo {
    pub name_raw: [u8; 11],
    pub rescue_points: u32,
    pub flag: bool,
}

impl DsRescueTeamInfo {
    /// Decodes bytes `0..10` of `name_raw` up to the first NUL byte.
    #[must_use]
    pub fn team_name(&self) -> String {
        let len = self.name_raw[..10]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(10);
        self.name_raw[..len]
            .iter()
            .map(|&b| char::from(b))
            .collect()
    }
}

/// Decoded `RestoreAdventureData` (`02010EFC`) section (2,042 bits).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DsAdventureData {
    pub sub_c870: u16,
    pub sub_cd64: u32,
    pub sub_10520: Vec<u8>,
    pub flag0: bool,
    pub flags_424: Vec<u8>,
    pub flags_64: u64,
    pub flags_31: u32,
    pub flags_12: u16,
}

/// One of 32 rescue/mail records decoded by `sub_8095824` (`0200CEEC`) inside section `0x4B98`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DsRescueRecord {
    pub state: u8,
    pub dungeon_id: u8,
    pub floor: u8,
    pub seed: u32,
    pub client_species: u16,
    pub rng_val: u32,
    pub name: [u8; 10],
    pub unk_1e_20: [u8; 3],
    pub session_nonce: u32,
    pub unk_28: u32,
    pub rescues_allowed: u8,
    pub flag: bool,
}

/// Decoded section `0x4B98` (`sub_80954CC`, `0200D2B8`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DsSection4B98 {
    pub records: Vec<DsRescueRecord>,
    pub helper_pokemon: DsPokemon,
    pub trailing_word: u32,
    pub trailing_words: [u32; 32],
}

/// One Wonder-Mail entry (`FUN_0200DA08`) in section `0x512C`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DsWonderMail {
    pub f0: u8,
    pub f1: u8,
    pub f2: u8,
    pub dungeon_id: u8,
    pub floor: u8,
    pub f3: u16,
    pub f4: u16,
    pub f5: u8,
    pub f6: u8,
    pub f7: u8,
    pub f8: u8,
    pub f9: u32,
}

/// Decoded `RestoreMailInfo` (`0200DD5C`) section (`0x512C`, `0x221` bytes).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DsMailInfo {
    pub inbox: [DsWonderMail; 4],
    pub jobs: [DsWonderMail; 8],
    pub pelipper: [DsWonderMail; 8],
    pub flags_57: u64,
    pub block_140: Vec<u8>,
    pub block_3c0: Vec<u8>,
    pub tail_raw: Vec<u8>,
}

/// Decoded header of a suspended dungeon quicksave (`sectors 16..=20`, `ov_0001::0219A268`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DsQuicksave {
    pub dungeon_id: u8,
    pub floor: u8,
    pub mapparam_group: u8,
    pub mapparam_floor: u8,
    pub floor_end_reason: u8,
    pub mission_kind: u32,
    pub run_preseed: u32,
    pub floor_seed: u32,
    pub marker: u32,
    pub raw_header: [u8; 80],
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
    /// Original `0..413` slot index parallel to [`roster`](Self::roster).
    pub roster_slot_indices: Vec<u16>,
    /// The 4 team-block records (`SaveRecruitedPokemon` second loop).
    pub team: [DsPokemon; TEAM_BLOCK_SLOTS],
    pub team_indices: [u16; 6],
    pub leader_index: u16,
    pub poke2: DsPoke2Section,
    pub inventory: DsInventory,
    pub rescue_team_info: DsRescueTeamInfo,
    pub friend_areas: [bool; FRIEND_AREA_COUNT],
    pub adventure_data: DsAdventureData,
    pub section_4b98: DsSection4B98,
    pub mail: DsMailInfo,
    pub quicksave: Option<DsQuicksave>,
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
    let (roster, roster_slot_indices, team, team_indices, leader_index) = read_pokemon_section(
        sections
            .get(SECTION_POKEMON_OFFSET..SECTION_POKEMON_OFFSET + SECTION_POKEMON_LEN)
            .ok_or(DsSaveError::TruncatedSection("recruited_members"))?,
    )?;
    let poke2 = read_poke2_section(
        sections
            .get(SECTION_POKE2_OFFSET..SECTION_POKE2_OFFSET + SECTION_POKE2_LEN)
            .ok_or(DsSaveError::TruncatedSection("poke2"))?,
    );
    let inventory = read_inventory_section(
        sections
            .get(SECTION_INVENTORY_OFFSET..SECTION_INVENTORY_OFFSET + SECTION_INVENTORY_LEN)
            .ok_or(DsSaveError::TruncatedSection("team_inventory"))?,
    )?;
    let rescue_team_info = read_rescue_team_info_section(
        sections
            .get(
                SECTION_RESCUE_TEAM_INFO_OFFSET
                    ..SECTION_RESCUE_TEAM_INFO_OFFSET + SECTION_RESCUE_TEAM_INFO_LEN,
            )
            .ok_or(DsSaveError::TruncatedSection("rescue_team_info"))?,
    )?;
    let friend_areas = read_friend_areas_section(
        sections
            .get(
                SECTION_FRIEND_AREAS_OFFSET..SECTION_FRIEND_AREAS_OFFSET + SECTION_FRIEND_AREAS_LEN,
            )
            .ok_or(DsSaveError::TruncatedSection("friend_areas"))?,
    )?;
    let adventure_data = read_adventure_data_section(
        sections
            .get(
                SECTION_ADVENTURE_DATA_OFFSET
                    ..SECTION_ADVENTURE_DATA_OFFSET + SECTION_ADVENTURE_DATA_LEN,
            )
            .ok_or(DsSaveError::TruncatedSection("adventure_data"))?,
    )?;
    let section_4b98 = read_4b98_section(
        sections
            .get(SECTION_4B98_OFFSET..SECTION_4B98_OFFSET + SECTION_4B98_LEN)
            .ok_or(DsSaveError::TruncatedSection("rescue_records_4b98"))?,
    )?;
    let mail = read_mail_section(
        sections
            .get(SECTION_MAIL_OFFSET..SECTION_MAIL_OFFSET + SECTION_MAIL_LEN)
            .ok_or(DsSaveError::TruncatedSection("mail"))?,
    )?;
    let quicksave = if save_kind == 2 {
        read_quicksave(bytes)
    } else {
        None
    };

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
        roster_slot_indices,
        team,
        team_indices,
        leader_index,
        poke2,
        inventory,
        rescue_team_info,
        friend_areas,
        adventure_data,
        section_4b98,
        mail,
        quicksave,
    })
}

fn ds_pokemon_to_roster_member(
    mon: &DsPokemon,
    active_slot: Option<u8>,
    is_team_leader: bool,
) -> RosterMember {
    let iq = i16::try_from(mon.iq).unwrap_or(IQ_CAP).clamp(0, IQ_CAP);
    let max_hp = i16::try_from(mon.max_hp).unwrap_or(999).clamp(0, 999);
    let mut moves = [MoveSlot::default(); 4];
    for (dst, src) in moves.iter_mut().zip(mon.moves.iter()) {
        *dst = MoveSlot {
            flags: src.flags,
            flags2: 0,
            id: src.id,
            pp: 0,
            ginseng: src.ginseng,
        };
    }
    let held_item = if mon.held_item_id != 0 {
        Item::new(mon.held_item_id, mon.held_item_qty)
    } else {
        Item::default()
    };
    let nick_len = mon.name.iter().position(|&b| b == 0).unwrap_or(10);
    let nickname: String = mon.name[..nick_len]
        .iter()
        .map(|&b| char::from(b))
        .collect();
    RosterMember {
        species: mon.species,
        level: mon.level,
        exp: i32::try_from(mon.exp).unwrap_or(i32::MAX),
        iq,
        iq_skills: mon.iq_skills | derive_iq_skills(iq),
        hp: max_hp,
        max_hp,
        attack: mon.attack,
        defence: mon.defence,
        moves,
        held_item,
        is_team_leader,
        active_slot,
        joined_at: 0,
        nickname,
    }
}

impl DsSave {
    /// Maps this DS save (including out-of-dungeon progression and any suspended dungeon
    /// quicksave) to a native [`GameState`].
    pub fn to_native(&self) -> Result<ImportReport, SaveError> {
        let mut roster_members: Vec<RosterMember> = self
            .roster
            .iter()
            .map(|mon| ds_pokemon_to_roster_member(mon, None, false))
            .collect();

        for (slot, team_mon) in self.team.iter().enumerate() {
            if !team_mon.active {
                continue;
            }
            let roster_idx = self.team_indices[slot];
            let is_leader = roster_idx == self.leader_index;
            if let Some(pos) = self
                .roster_slot_indices
                .iter()
                .position(|&orig| orig == roster_idx)
            {
                roster_members[pos].active_slot = Some(slot as u8);
                roster_members[pos].is_team_leader = is_leader;
            } else {
                roster_members.push(ds_pokemon_to_roster_member(
                    team_mon,
                    Some(slot as u8),
                    is_leader,
                ));
            }
        }
        if !roster_members.iter().any(|m| m.is_team_leader)
            && let Some(first_active) = roster_members.iter_mut().find(|m| m.active_slot.is_some())
        {
            first_active.is_team_leader = true;
        }

        let progression = Progression {
            roster: roster_members,
            friend_areas: self.friend_areas.to_vec(),
            storage: self
                .inventory
                .storage
                .iter()
                .map(|&c| c.min(STORAGE_ITEM_CAP))
                .collect(),
            savings: i32::try_from(self.inventory.savings)
                .unwrap_or(SAVINGS_CAP)
                .clamp(0, SAVINGS_CAP),
            story_vars: self.script_vars.to_vec(),
            rescue_points: i32::try_from(self.rescue_team_info.rescue_points).unwrap_or(i32::MAX),
            team_name: self.rescue_team_info.team_name(),
            kecleon_shop: self.inventory.shop,
            kecleon_wares: self.inventory.wares,
            suspended_dungeon: self.quicksave.map(|qs| SuspendedDungeon {
                dungeon_id: qs.dungeon_id,
                floor: qs.floor,
                mapparam_group: qs.mapparam_group,
                mapparam_floor: qs.mapparam_floor,
                run_preseed: qs.run_preseed,
                floor_seed: qs.floor_seed,
                marker: qs.marker,
            }),
            ..Progression::empty()
        };

        let (run_seed, floors_entered) = if let Some(qs) = self.quicksave {
            (qs.run_preseed, u32::from(qs.floor))
        } else {
            (self.global_rng, 0)
        };

        let snapshot = Snapshot {
            global: self.global_rng,
            run_seed,
            floors_entered,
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
            progression,
            ..Resume::default()
        };
        let state = GameState::restore_with(&snapshot, &resume).map_err(SaveError::Restore)?;

        let active_team: Vec<DsPokemon> = self.team.iter().filter(|p| p.active).cloned().collect();
        let mut gaps = Vec::new();
        if self.save_kind == 2 && self.quicksave.is_none() {
            gaps.push(ImportGap {
                field: "quicksave",
                detail: "save_kind == 2 but sectors 16..=20 contain no valid quicksave stream"
                    .to_owned(),
            });
        }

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
        Ok(self.read_u64(bits, section)? as u32)
    }

    fn read_u64(&mut self, bits: u8, section: &'static str) -> Result<u64, DsSaveError> {
        let mut out = 0u64;
        for shift in 0..usize::from(bits) {
            let byte_idx = self.bit_pos / 8;
            let bit_idx = self.bit_pos % 8;
            let byte = *self
                .data
                .get(byte_idx)
                .ok_or(DsSaveError::TruncatedSection(section))?;
            if (byte >> bit_idx) & 1 != 0 {
                out |= 1u64 << shift;
            }
            self.bit_pos += 1;
        }
        Ok(out)
    }

    fn read_bit_bytes(
        &mut self,
        bits: usize,
        section: &'static str,
    ) -> Result<Vec<u8>, DsSaveError> {
        let mut out = vec![0u8; bits.div_ceil(8)];
        for i in 0..bits {
            if self.read_u8(1, section)? != 0 {
                out[i / 8] |= 1u8 << (i % 8);
            }
        }
        Ok(out)
    }

    fn read_remaining_bits(&mut self, section: &'static str) -> Result<Vec<u8>, DsSaveError> {
        let total_bits = self.data.len().saturating_mul(8);
        let rem = total_bits.saturating_sub(self.bit_pos);
        self.read_bit_bytes(rem, section)
    }

    fn read_u8(&mut self, bits: u8, section: &'static str) -> Result<u8, DsSaveError> {
        Ok(self.read_u64(bits, section)? as u8)
    }

    fn read_u16(&mut self, bits: u8, section: &'static str) -> Result<u16, DsSaveError> {
        Ok(self.read_u64(bits, section)? as u16)
    }
}

fn read_poke1(r: &mut BitReader<'_>, active: Option<bool>) -> Result<DsPokemon, DsSaveError> {
    const SEC: &str = "recruited_members";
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

type PokemonSection = (
    Vec<DsPokemon>,
    Vec<u16>,
    [DsPokemon; TEAM_BLOCK_SLOTS],
    [u16; 6],
    u16,
);

fn read_pokemon_section(data: &[u8]) -> Result<PokemonSection, DsSaveError> {
    const SEC: &str = "recruited_members";
    let mut r = BitReader::new(data);
    let mut roster = Vec::new();
    let mut roster_slot_indices = Vec::new();
    for slot_idx in 0..ROSTER_RECORDS {
        let mon = read_poke1(&mut r, None)?;
        if mon.active {
            roster.push(mon);
            roster_slot_indices.push(slot_idx as u16);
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
    Ok((
        roster,
        roster_slot_indices,
        team,
        team_indices,
        leader_index,
    ))
}

fn read_poke2_section(data: &[u8]) -> DsPoke2Section {
    DsPoke2Section { raw: data.to_vec() }
}

fn read_rescue_team_info_section(data: &[u8]) -> Result<DsRescueTeamInfo, DsSaveError> {
    const SEC: &str = "rescue_team_info";
    let mut r = BitReader::new(data);
    let mut name_raw = [0u8; 11];
    for b in &mut name_raw {
        *b = r.read_u8(8, SEC)?;
    }
    let rescue_points = r.read_u32(32, SEC)?;
    let flag = r.read_u8(1, SEC)? != 0;
    Ok(DsRescueTeamInfo {
        name_raw,
        rescue_points,
        flag,
    })
}

fn read_adventure_data_section(data: &[u8]) -> Result<DsAdventureData, DsSaveError> {
    const SEC: &str = "adventure_data";
    let mut r = BitReader::new(data);
    let sub_c870 = r.read_u16(15, SEC)?;
    let sub_cd64 = r.read_u32(32, SEC)?;
    let sub_10520 = r.read_bit_bytes(1463, SEC)?;
    let flag0 = r.read_u8(1, SEC)? != 0;
    let flags_424 = r.read_bit_bytes(424, SEC)?;
    let flags_64 = r.read_u64(64, SEC)?;
    let flags_31 = r.read_u32(31, SEC)?;
    let flags_12 = r.read_u16(12, SEC)?;
    Ok(DsAdventureData {
        sub_c870,
        sub_cd64,
        sub_10520,
        flag0,
        flags_424,
        flags_64,
        flags_31,
        flags_12,
    })
}

fn read_rescue_record(r: &mut BitReader<'_>) -> Result<DsRescueRecord, DsSaveError> {
    const SEC: &str = "rescue_records_4b98";
    let state = r.read_u8(4, SEC)?;
    let dungeon_id = r.read_u8(7, SEC)?;
    let floor = r.read_u8(7, SEC)?;
    let seed = r.read_u32(24, SEC)?;
    let client_species = r.read_u16(9, SEC)?;
    let rng_val = r.read_u32(32, SEC)?;
    let mut name = [0u8; 10];
    for b in &mut name {
        *b = r.read_u8(8, SEC)?;
    }
    let mut unk_1e_20 = [0u8; 3];
    for b in &mut unk_1e_20 {
        *b = r.read_u8(8, SEC)?;
    }
    let session_nonce = r.read_u32(32, SEC)?;
    let unk_28 = r.read_u32(32, SEC)?;
    let rescues_allowed = r.read_u8(8, SEC)?;
    let flag = r.read_u8(1, SEC)? != 0;
    Ok(DsRescueRecord {
        state,
        dungeon_id,
        floor,
        seed,
        client_species,
        rng_val,
        name,
        unk_1e_20,
        session_nonce,
        unk_28,
        rescues_allowed,
        flag,
    })
}

fn read_4b98_section(data: &[u8]) -> Result<DsSection4B98, DsSaveError> {
    const SEC: &str = "rescue_records_4b98";
    let mut r = BitReader::new(data);
    let mut records = Vec::with_capacity(32);
    for _ in 0..32 {
        records.push(read_rescue_record(&mut r)?);
    }
    let helper_pokemon = read_poke1(&mut r, None)?;
    let trailing_word = r.read_u32(32, SEC)?;
    let mut trailing_words = [0u32; 32];
    for w in &mut trailing_words {
        *w = r.read_u32(32, SEC)?;
    }
    Ok(DsSection4B98 {
        records,
        helper_pokemon,
        trailing_word,
        trailing_words,
    })
}

fn read_wonder_mail(r: &mut BitReader<'_>) -> Result<DsWonderMail, DsSaveError> {
    const SEC: &str = "mail";
    let f0 = r.read_u8(4, SEC)?;
    let f1 = r.read_u8(3, SEC)?;
    let f2 = r.read_u8(4, SEC)?;
    let dungeon_id = r.read_u8(7, SEC)?;
    let floor = r.read_u8(7, SEC)?;
    let f3 = r.read_u16(9, SEC)?;
    let f4 = r.read_u16(9, SEC)?;
    let f5 = r.read_u8(8, SEC)?;
    let f6 = r.read_u8(4, SEC)?;
    let f7 = r.read_u8(8, SEC)?;
    let f8 = r.read_u8(6, SEC)?;
    let f9 = r.read_u32(24, SEC)?;
    Ok(DsWonderMail {
        f0,
        f1,
        f2,
        dungeon_id,
        floor,
        f3,
        f4,
        f5,
        f6,
        f7,
        f8,
        f9,
    })
}

fn read_mail_section(data: &[u8]) -> Result<DsMailInfo, DsSaveError> {
    const SEC: &str = "mail";
    let mut r = BitReader::new(data);
    let mut inbox = [DsWonderMail::default(); 4];
    for slot in &mut inbox {
        *slot = read_wonder_mail(&mut r)?;
    }
    let mut jobs = [DsWonderMail::default(); 8];
    for slot in &mut jobs {
        *slot = read_wonder_mail(&mut r)?;
    }
    let mut pelipper = [DsWonderMail::default(); 8];
    for slot in &mut pelipper {
        *slot = read_wonder_mail(&mut r)?;
    }
    let flags_57 = r.read_u64(57, SEC)?;
    let block_140 = r.read_bit_bytes(0x140, SEC)?;
    let block_3c0 = r.read_bit_bytes(0x3C0, SEC)?;
    let tail_raw = r.read_remaining_bits(SEC)?;
    Ok(DsMailInfo {
        inbox,
        jobs,
        pelipper,
        flags_57,
        block_140,
        block_3c0,
        tail_raw,
    })
}

fn read_quicksave(bytes: &[u8]) -> Option<DsQuicksave> {
    let slice = bytes.get(QUICKSAVE_OFFSET..QUICKSAVE_OFFSET + QUICKSAVE_LEN)?;
    if slice.iter().all(|&b| b == 0xFF) || slice.iter().all(|&b| b == 0x00) {
        return None;
    }
    // Stream starts with a 4-byte zero word (`ov_0001::0219B81C` / `0219A268`), followed by the
    // 80-byte raw block `gDungeon+0x63C..0x68C`.
    if u32_le(slice, 0)? != 0 {
        return None;
    }
    let header_slice = slice.get(4..84)?;
    let mut raw_header = [0u8; 80];
    raw_header.copy_from_slice(header_slice);
    let marker = bytes
        .get(MARKER_OFFSET..MARKER_OFFSET + 4)
        .and_then(|s| u32_le(s, 0))
        .unwrap_or(MARKER_NONE);
    Some(DsQuicksave {
        dungeon_id: raw_header[0x00],
        floor: raw_header[0x01],
        mapparam_group: raw_header[0x02],
        mapparam_floor: raw_header[0x03],
        floor_end_reason: raw_header[0x0C],
        mission_kind: u32_le(&raw_header, 0x2C).unwrap_or(0),
        run_preseed: u32_le(&raw_header, 0x30).unwrap_or(0),
        floor_seed: u32_le(&raw_header, 0x34).unwrap_or(0),
        marker,
        raw_header,
    })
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
        iw.write_u32(0x12, 8);
        iw.write_u32(1, 7);
        for _ in 1..8 {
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

        // Rescue team info section.
        let mut rtw = BitWriter::new(SECTION_RESCUE_TEAM_INFO_LEN);
        for &b in b"RESCUERS\0\0\0" {
            rtw.write_u32(u32::from(b), 8);
        }
        rtw.write_u32(420, 32); // rescue points
        rtw.write_u32(1, 1);
        block[SECTIONS_OFFSET + SECTION_RESCUE_TEAM_INFO_OFFSET
            ..SECTIONS_OFFSET + SECTION_RESCUE_TEAM_INFO_OFFSET + SECTION_RESCUE_TEAM_INFO_LEN]
            .copy_from_slice(&rtw.buf);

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
    fn valid_copy_a_decodes_all_sections_and_maps_to_native_without_gaps() {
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
        assert_eq!(save.inventory.shop[0], (0x12, 1));
        assert_eq!(save.inventory.money, 1234);
        assert_eq!(save.inventory.savings, 5000);
        assert_eq!(save.rescue_team_info.team_name(), "RESCUERS");
        assert_eq!(save.rescue_team_info.rescue_points, 420);
        assert!(save.rescue_team_info.flag);
        assert!(save.friend_areas[0] && save.friend_areas[57] && !save.friend_areas[1]);
        assert!(save.quicksave.is_none());

        let report = save.to_native().unwrap();
        assert!(report.gaps.is_empty(), "unexpected gaps: {:?}", report.gaps);
        assert_eq!(report.snapshot.global, 0xCAFE_BABE);
        assert_eq!(report.resume.items.bag.slots[0], Item::new(0x46, 1));
        assert_eq!(report.resume.items.bag.money, 1234);
        assert_eq!(report.story_vars[0x10 - SCRIPT_VARS_OFFSET], 3);

        let prog = report.state.progression();
        assert_eq!(prog.roster.len(), 1);
        assert_eq!(prog.roster[0].species, 25);
        assert_eq!(prog.roster[0].active_slot, Some(0));
        assert!(prog.roster[0].is_team_leader);
        assert_eq!(prog.roster[0].nickname, "PIKACHU");
        assert_eq!(prog.storage_count(3), 7);
        assert_eq!(prog.savings, 5000);
        assert_eq!(prog.kecleon_shop[0], (0x12, 1));
        assert!(prog.owns_friend_area(0) && prog.owns_friend_area(57) && !prog.owns_friend_area(1));
        assert_eq!(prog.story_var_u8(0x10 - SCRIPT_VARS_OFFSET), 3);
        assert_eq!(prog.team_name, "RESCUERS");
        assert_eq!(prog.rescue_points, 420);

        let round_trip = crate::load(&crate::write_run(&report.state)).unwrap();
        assert_eq!(round_trip.progression(), report.state.progression());
    }

    #[test]
    fn quicksave_dungeon_is_decoded_and_wired_into_native_state() {
        let mut block = sample_block();
        block[0x41C..0x420].copy_from_slice(&2u32.to_le_bytes()); // save_kind == 2
        let sum = checksum(&block).unwrap();
        block[0..4].copy_from_slice(&sum.to_le_bytes());

        let mut flash = flash_with(&block, &vec![0xFFu8; MAIN_BLOCK_LEN]);
        // Blank sectors 16..=20 yields an explicit quicksave gap.
        let missing_qs = read(&flash).unwrap().to_native().unwrap();
        assert_eq!(missing_qs.gaps.len(), 1);
        assert_eq!(missing_qs.gaps[0].field, "quicksave");

        // Populate sectors 16..=20 and marker sector 0x1F.
        flash[QUICKSAVE_OFFSET..QUICKSAVE_OFFSET + QUICKSAVE_LEN].fill(0);
        flash[QUICKSAVE_OFFSET + 4] = 11; // dungeon_id (+0x00)
        flash[QUICKSAVE_OFFSET + 4 + 0x01] = 4; // floor
        flash[QUICKSAVE_OFFSET + 4 + 0x02] = 11; // mapparam_group
        flash[QUICKSAVE_OFFSET + 4 + 0x03] = 4; // mapparam_floor
        flash[QUICKSAVE_OFFSET + 4 + 0x0C] = 0; // floor_end_reason
        flash[QUICKSAVE_OFFSET + 4 + 0x2C..QUICKSAVE_OFFSET + 4 + 0x30]
            .copy_from_slice(&1u32.to_le_bytes()); // mission_kind
        flash[QUICKSAVE_OFFSET + 4 + 0x30..QUICKSAVE_OFFSET + 4 + 0x34]
            .copy_from_slice(&0x0012_3456u32.to_le_bytes()); // run_preseed
        flash[QUICKSAVE_OFFSET + 4 + 0x34..QUICKSAVE_OFFSET + 4 + 0x38]
            .copy_from_slice(&0x0065_4321u32.to_le_bytes()); // floor_seed
        flash[MARKER_OFFSET..MARKER_OFFSET + 4].copy_from_slice(&MARKER_VALID.to_le_bytes());

        let save = read(&flash).unwrap();
        let qs = save.quicksave.expect("quicksave decoded");
        assert_eq!(qs.dungeon_id, 11);
        assert_eq!(qs.floor, 4);
        assert_eq!(qs.run_preseed, 0x0012_3456);
        assert_eq!(qs.floor_seed, 0x0065_4321);
        assert_eq!(qs.marker, MARKER_VALID);

        let report = save.to_native().unwrap();
        assert!(report.gaps.is_empty(), "unexpected gaps: {:?}", report.gaps);
        assert_eq!(report.snapshot.run_seed, 0x0012_3456);
        assert_eq!(report.snapshot.floors_entered, 4);
        let suspended = report
            .state
            .progression()
            .suspended_dungeon
            .expect("suspended_dungeon wired");
        assert_eq!(suspended.dungeon_id, 11);
        assert_eq!(suspended.floor, 4);
        assert_eq!(suspended.run_preseed, 0x0012_3456);
        assert_eq!(suspended.floor_seed, 0x0065_4321);
        assert_eq!(suspended.marker, MARKER_VALID);

        let round_trip = crate::load(&crate::write_run(&report.state)).unwrap();
        assert_eq!(round_trip.progression(), report.state.progression());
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
