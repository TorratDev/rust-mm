//! Ground script variable store and story-flag checkers (`docs/re/script-opcodes.md`,
//! `docs/re/story-flags.md`).
//!
//! Global variable IDs `0x00..=0x52` live in a `0x400`-byte block (plus type-8 computed
//! variables backed by team/sim state). Local variable IDs `0x400..=0x403` live in the
//! executing [`ScriptContext`](super::vm::ScriptContext).

use serde::{Deserialize, Serialize};

use crate::rng::GlobalRng;

/// Number of global variable descriptors (`0x00..=0x52`).
pub const GLOBAL_VAR_COUNT: usize = 83;
/// Byte size of the serialized global script variable block.
pub const GLOBAL_VAR_BLOCK_LEN: usize = 0x400;
/// Base ID of context-local variables (`LOCAL0..=LOCAL3`).
pub const LOCAL_VAR_BASE: u16 = 0x400;
/// Number of local variables per script context.
pub const LOCAL_VAR_COUNT: usize = 4;
/// Sentinel stage value meaning a scenario variable is unset.
pub const SCENARIO_UNSET_STAGE: u8 = 0x3A;

// Well-known global variable IDs from `docs/re/story-flags.md` & `script-opcodes.md`.
pub const VAR_LANG_MODE: u16 = 0x02;
pub const VAR_SCENARIO_SELECT: u16 = 0x03;
pub const VAR_SCENARIO_MAIN: u16 = 0x04;
pub const VAR_SCENARIO_SUB1: u16 = 0x05;
pub const VAR_SCENARIO_SUB9: u16 = 0x0D;
pub const VAR_GROUND_ENTER: u16 = 0x0E;
pub const VAR_GROUND_ENTER_LINK: u16 = 0x0F;
pub const VAR_GROUND_GETOUT: u16 = 0x10;
pub const VAR_GROUND_MAP: u16 = 0x11;
pub const VAR_GROUND_PLACE: u16 = 0x12;
pub const VAR_DUNGEON_SELECT: u16 = 0x13;
pub const VAR_DUNGEON_ENTER: u16 = 0x14;
pub const VAR_DUNGEON_ENTER_INDEX: u16 = 0x15;
pub const VAR_DUNGEON_ENTER_FREQUENCY: u16 = 0x16;
pub const VAR_DUNGEON_RESULT: u16 = 0x17;
pub const VAR_SCRIPT_MODE: u16 = 0x18;
pub const VAR_START_MODE: u16 = 0x19;
pub const VAR_CLEAR_COUNT: u16 = 0x1A;
pub const VAR_WARP_LOCK: u16 = 0x1D;
pub const VAR_FRIEND_SUM: u16 = 0x21;
pub const VAR_UNIT_SUM: u16 = 0x22;
pub const VAR_GOLD: u16 = 0x23;
pub const VAR_BANK_GOLD: u16 = 0x24;
pub const VAR_HERO_TALK_KIND: u16 = 0x27;
pub const VAR_RESCUE_SCENARIO_ORDER_LIST: u16 = 0x2D;
pub const VAR_RESCUE_SCENARIO_JOB_LIST: u16 = 0x2E;
pub const VAR_RESCUE_SCENARIO_CONQUEST_LIST: u16 = 0x2F;
pub const VAR_DUNGEON_ENTER_LIST: u16 = 0x32;
pub const VAR_DUNGEON_CLEAR_LIST: u16 = 0x33;
pub const VAR_ACTOR_SAVE_BASE: u16 = 0x34;
pub const VAR_EVENT_LOCAL: u16 = 0x3B;
pub const VAR_EVENT_S08E01: u16 = 0x43;

/// Storage encoding of a script variable (`FUN_02021108`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarType {
    Bit = 1,
    U8 = 2,
    I8 = 3,
    U16 = 4,
    I16 = 5,
    I32 = 6,
    U8Alt = 7,
    Computed = 8,
}

/// Static descriptor for one global script variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VarDesc {
    pub id: u16,
    pub var_type: VarType,
    pub offset: u16,
    pub bit_shift: u8,
    pub count: u16,
    pub initial: i16,
    pub name: &'static str,
}

const fn desc(
    id: u16,
    var_type: VarType,
    offset: u16,
    count: u16,
    initial: i16,
    name: &'static str,
) -> VarDesc {
    VarDesc {
        id,
        var_type,
        offset,
        bit_shift: 0,
        count,
        initial,
        name,
    }
}

/// Global variable descriptor table (`0x00..=0x52`). Offsets are packed cleanly inside
/// the `0x400`-byte block so every variable has independent, non-overlapping storage.
pub const GLOBAL_VAR_DESCRIPTORS: [VarDesc; GLOBAL_VAR_COUNT] = build_descriptors();

const fn build_descriptors() -> [VarDesc; GLOBAL_VAR_COUNT] {
    let mut table = [desc(0, VarType::I16, 0, 1, 0, "VAR_UNUSED"); GLOBAL_VAR_COUNT];
    let mut cursor: u16 = 0;
    let mut i = 0;
    while i < GLOBAL_VAR_COUNT {
        let id = i as u16;
        let (vt, cnt, init, name): (VarType, u16, i16, &'static str) = match id {
            0x00 => (VarType::I16, 1, 0, "VERSION"),
            0x01 => (VarType::I16, 1, 0, "CONDITION"),
            0x02 => (VarType::Computed, 1, 0, "LANG_MODE"),
            0x03 => (
                VarType::U8,
                2,
                SCENARIO_UNSET_STAGE as i16,
                "SCENARIO_SELECT",
            ),
            0x04 => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_MAIN"),
            0x05 => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB1"),
            0x06 => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB2"),
            0x07 => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB3"),
            0x08 => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB4"),
            0x09 => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB5"),
            0x0A => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB6"),
            0x0B => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB7"),
            0x0C => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB8"),
            0x0D => (VarType::U8, 2, SCENARIO_UNSET_STAGE as i16, "SCENARIO_SUB9"),
            0x0E => (VarType::I16, 1, -1, "GROUND_ENTER"),
            0x0F => (VarType::I16, 1, 0, "GROUND_ENTER_LINK"),
            0x10 => (VarType::I16, 1, 0, "GROUND_GETOUT"),
            0x11 => (VarType::I16, 1, -1, "GROUND_MAP"),
            0x12 => (VarType::I16, 1, 0, "GROUND_PLACE"),
            0x13 => (VarType::I16, 1, -1, "DUNGEON_SELECT"),
            0x14 => (VarType::I16, 1, -1, "DUNGEON_ENTER"),
            0x15 => (VarType::I16, 1, -1, "DUNGEON_ENTER_INDEX"),
            0x16 => (VarType::I16, 1, 0, "DUNGEON_ENTER_FREQUENCY"),
            0x17 => (VarType::I16, 1, 0, "DUNGEON_RESULT"),
            0x18 => (VarType::Computed, 1, 0, "SCRIPT_MODE"),
            0x19 => (VarType::I16, 1, 0, "START_MODE"),
            0x1A => (VarType::I16, 1, 0, "CLEAR_COUNT"),
            0x1D => (VarType::U8, 1, 0, "WARP_LOCK"),
            0x21 => (VarType::Computed, 1, 0, "FRIEND_SUM"),
            0x22 => (VarType::Computed, 1, 0, "UNIT_SUM"),
            0x23 => (VarType::Computed, 1, 0, "GOLD"),
            0x24 => (VarType::Computed, 1, 0, "BANK_GOLD"),
            0x27 => (VarType::Computed, 1, 0, "HERO_TALK_KIND"),
            0x2D => (VarType::Bit, 64, 0, "RESCUE_SCENARIO_ORDER_LIST"),
            0x2E => (VarType::Bit, 64, 0, "RESCUE_SCENARIO_JOB_LIST"),
            0x2F => (VarType::Bit, 64, 0, "RESCUE_SCENARIO_CONQUEST_LIST"),
            0x32 => (VarType::Bit, 96, 0, "DUNGEON_ENTER_LIST"),
            0x33 => (VarType::Bit, 96, 0, "DUNGEON_CLEAR_LIST"),
            0x34 => (VarType::I32, 1, 0, "ACTOR_SAVE_POS_X"),
            0x35 => (VarType::I32, 1, 0, "ACTOR_SAVE_POS_Y"),
            0x36 => (VarType::I32, 1, 0, "ACTOR_SAVE_HEIGHT"),
            0x37 => (VarType::I32, 1, 0, "ACTOR_SAVE_DIR"),
            0x3B => (VarType::I16, 1, 0, "EVENT_LOCAL"),
            0x43 => (VarType::I16, 2, 0, "EVENT_S08E01"),
            _ => (VarType::I16, 1, 0, "GLOBAL_VAR"),
        };
        let byte_size = match vt {
            VarType::Bit => cnt.div_ceil(8),
            VarType::U8 | VarType::I8 | VarType::U8Alt => cnt,
            VarType::U16 | VarType::I16 => cnt * 2,
            VarType::I32 => cnt * 4,
            VarType::Computed => 0,
        };
        if !matches!(
            vt,
            VarType::Computed | VarType::U8 | VarType::I8 | VarType::U8Alt | VarType::Bit
        ) && !cursor.is_multiple_of(2)
        {
            cursor += 1;
        }
        table[i] = desc(id, vt, cursor, cnt, init, name);
        cursor += byte_size;
        i += 1;
    }
    table
}

/// External / team-owned values exposed via type-8 computed script variables.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputedVars {
    pub lang_mode: i32,
    pub script_mode: i32,
    pub friend_sum: i32,
    pub unit_sum: i32,
    pub gold: i32,
    pub bank_gold: i32,
    pub hero_talk_kind: i32,
}

/// Persistent 0x400-byte global script variable block (`0x0210E640`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptVars {
    /// Raw 0x400-byte variable block.
    pub block: Vec<u8>,
    /// Unlocked quest bits read by `CheckQuest` (`0x0201006C`) and `CheckStoryFlag(27)`.
    #[serde(default)]
    pub quests: u64,
    /// Unlocked friend-area bits.
    #[serde(default)]
    pub friend_areas: u64,
}

impl Default for ScriptVars {
    fn default() -> Self {
        let mut s = Self {
            block: vec![0u8; GLOBAL_VAR_BLOCK_LEN],
            quests: 0,
            friend_areas: 0,
        };
        s.init_all();
        s
    }
}

impl ScriptVars {
    /// Resets the block to zeros and writes every descriptor's initial value (`FUN_02021310`).
    pub fn init_all(&mut self) {
        if self.block.len() != GLOBAL_VAR_BLOCK_LEN {
            self.block.resize(GLOBAL_VAR_BLOCK_LEN, 0);
        }
        self.block.fill(0);
        self.quests = 0;
        self.friend_areas = 0;
        for d in GLOBAL_VAR_DESCRIPTORS {
            self.reset_descriptor(d);
        }
    }

    fn reset_descriptor(&mut self, d: VarDesc) {
        match d.var_type {
            VarType::Computed => {}
            VarType::Bit => {
                for idx in 0..usize::from(d.count) {
                    self.write_raw_elem(d, idx, i32::from(d.initial));
                }
            }
            VarType::U8 | VarType::I8 | VarType::U8Alt
                if (VAR_SCENARIO_SELECT..=VAR_SCENARIO_SUB9).contains(&d.id) =>
            {
                // Scenario pairs hold `(stage, sub)`: stage starts at 0x3A (unset), sub at 0.
                self.write_raw_elem(d, 0, i32::from(d.initial));
                self.write_raw_elem(d, 1, 0);
            }
            _ => {
                for idx in 0..usize::from(d.count) {
                    self.write_raw_elem(d, idx, i32::from(d.initial));
                }
            }
        }
    }

    /// Resets a single variable to its descriptor initial value (opcode `0xA4`).
    pub fn reset_var(&mut self, id: u16, locals: &mut [i16; LOCAL_VAR_COUNT]) {
        if let Some(local_idx) = local_index(id) {
            locals[local_idx] = 0;
        } else if let Some(d) = descriptor(id) {
            self.reset_descriptor(d);
        }
    }

    /// Clears a single variable to zero (opcode `0xA5`).
    pub fn clear_var(&mut self, id: u16, locals: &mut [i16; LOCAL_VAR_COUNT]) {
        if let Some(local_idx) = local_index(id) {
            locals[local_idx] = 0;
        } else if let Some(d) = descriptor(id) {
            for idx in 0..usize::from(d.count) {
                self.write_raw_elem(d, idx, 0);
            }
        }
    }

    /// Reads element 0 of variable `id` (`FUN_02020F74`).
    #[must_use]
    pub fn get(&self, id: u16, locals: &[i16; LOCAL_VAR_COUNT], computed: &ComputedVars) -> i32 {
        self.get_elem(id, 0, locals, computed)
    }

    /// Reads element `index` of variable `id` (`FUN_02020D90`).
    #[must_use]
    pub fn get_elem(
        &self,
        id: u16,
        index: usize,
        locals: &[i16; LOCAL_VAR_COUNT],
        computed: &ComputedVars,
    ) -> i32 {
        if let Some(local_idx) = local_index(id) {
            return i32::from(locals[local_idx]);
        }
        let Some(d) = descriptor(id) else {
            return 0;
        };
        if d.var_type == VarType::Computed {
            return match id {
                VAR_LANG_MODE => computed.lang_mode,
                VAR_SCRIPT_MODE => computed.script_mode,
                VAR_FRIEND_SUM => computed.friend_sum,
                VAR_UNIT_SUM => computed.unit_sum,
                VAR_GOLD => computed.gold,
                VAR_BANK_GOLD => computed.bank_gold,
                VAR_HERO_TALK_KIND => computed.hero_talk_kind,
                _ => 0,
            };
        }
        if index >= usize::from(d.count) {
            return 0;
        }
        self.read_raw_elem(d, index)
    }

    /// Reads elements 0 and 1 of a global variable as `(u8, u8)` (`FUN_02020848`).
    #[must_use]
    pub fn get_pair(&self, id: u16) -> (u8, u8) {
        let Some(d) = descriptor(id) else {
            return (0, 0);
        };
        let a = self.read_raw_elem(d, 0) as u8;
        let b = if d.count > 1 {
            self.read_raw_elem(d, 1) as u8
        } else {
            0
        };
        (a, b)
    }

    /// Sums all elements of variable `id` (`FUN_02020884`).
    #[must_use]
    pub fn get_sum(
        &self,
        id: u16,
        locals: &[i16; LOCAL_VAR_COUNT],
        computed: &ComputedVars,
    ) -> i32 {
        if let Some(local_idx) = local_index(id) {
            return i32::from(locals[local_idx]);
        }
        let Some(d) = descriptor(id) else {
            return 0;
        };
        if d.var_type == VarType::Computed {
            return self.get(id, locals, computed);
        }
        let mut sum = 0i32;
        for idx in 0..usize::from(d.count) {
            sum = sum.saturating_add(self.read_raw_elem(d, idx));
        }
        sum
    }

    /// Writes element 0 of variable `id` (`FUN_02020B48`).
    pub fn set(
        &mut self,
        id: u16,
        value: i32,
        locals: &mut [i16; LOCAL_VAR_COUNT],
        computed: &mut ComputedVars,
    ) {
        if let Some(local_idx) = local_index(id) {
            locals[local_idx] = value as i16;
            return;
        }
        let Some(d) = descriptor(id) else {
            return;
        };
        if d.var_type == VarType::Computed {
            match id {
                VAR_GOLD => computed.gold = value.max(0),
                VAR_BANK_GOLD => computed.bank_gold = value.max(0),
                _ => {}
            }
            return;
        }
        self.write_raw_elem(d, 0, value);
    }

    /// Writes element `index` of variable `id` (`FUN_020208E8`).
    pub fn set_elem(
        &mut self,
        id: u16,
        index: usize,
        value: i32,
        locals: &mut [i16; LOCAL_VAR_COUNT],
        computed: &mut ComputedVars,
    ) {
        if let Some(local_idx) = local_index(id) {
            if index == 0 {
                locals[local_idx] = value as i16;
            }
            return;
        }
        let Some(d) = descriptor(id) else {
            return;
        };
        if d.var_type == VarType::Computed {
            self.set(id, value, locals, computed);
            return;
        }
        if index < usize::from(d.count) {
            self.write_raw_elem(d, index, value);
        }
    }

    /// Sets scenario `(stage, sub)` on `group`, clearing `CLEAR_COUNT` when `SCENARIO_MAIN`
    /// changes (`FUN_020206AC`, opcode `0xA9`).
    pub fn set_scenario(&mut self, group: u16, stage: u8, sub: u8) {
        let Some(d) = descriptor(group) else {
            return;
        };
        if d.count < 2 {
            return;
        }
        let prev = self.get_pair(group);
        self.write_raw_elem(d, 0, i32::from(stage));
        self.write_raw_elem(d, 1, i32::from(sub));
        if group == VAR_SCENARIO_MAIN && prev != (stage, sub) {
            let mut dummy_locals = [0i16; LOCAL_VAR_COUNT];
            let mut dummy_comp = ComputedVars::default();
            self.set(VAR_CLEAR_COUNT, 0, &mut dummy_locals, &mut dummy_comp);
        }
    }

    /// Advances the sub-step of scenario `group` if its stage equals `expected_stage`
    /// (opcode `0xAA`). Returns `true` if the stage matched.
    pub fn advance_scenario(&mut self, group: u16, expected_stage: u8) -> bool {
        let (stage, sub) = self.get_pair(group);
        if stage != expected_stage {
            return false;
        }
        self.set_scenario(group, stage, sub.saturating_add(1));
        true
    }

    /// `FUN_02020518`: true if scenario `group` is past `(stage, sub)` (`sub < 0` ignores sub).
    #[must_use]
    pub fn scenario_past(&self, group: u16, stage: u8, sub: i16) -> bool {
        let (cur_stage, cur_sub) = self.get_pair(group);
        if cur_stage == SCENARIO_UNSET_STAGE {
            return false;
        }
        cur_stage > stage || (cur_stage == stage && sub >= 0 && i16::from(cur_sub) > sub)
    }

    /// `FUN_02020614`: true if scenario `group` is before `(stage, sub)`.
    #[must_use]
    pub fn scenario_before(&self, group: u16, stage: u8, sub: i16) -> bool {
        let (cur_stage, cur_sub) = self.get_pair(group);
        if cur_stage == SCENARIO_UNSET_STAGE {
            return false;
        }
        cur_stage < stage || (cur_stage == stage && sub >= 0 && i16::from(cur_sub) < sub)
    }

    /// `FUN_020205B0`: true if scenario `group` equals `(stage, sub)` (`sub < 0` ignores sub).
    #[must_use]
    pub fn scenario_exact(&self, group: u16, stage: u8, sub: i16) -> bool {
        let (cur_stage, cur_sub) = self.get_pair(group);
        if cur_stage == SCENARIO_UNSET_STAGE {
            return stage == SCENARIO_UNSET_STAGE && (sub < 0 || i16::from(cur_sub) == sub);
        }
        cur_stage == stage && (sub < 0 || i16::from(cur_sub) == sub)
    }

    /// Story progression gate switch `FUN_0201F994(id)` (`docs/re/story-flags.md` P3).
    #[must_use]
    pub fn check_story_flag(&self, id: u16, rescue_rank: u8) -> bool {
        match id {
            0 => self.scenario_past(VAR_SCENARIO_MAIN, 2, -1), // bag gate: stage > 2
            1 => self.scenario_past(VAR_SCENARIO_MAIN, 1, -1), // world map
            2 => self.scenario_past(VAR_SCENARIO_MAIN, 2, 0),
            3 => self.scenario_past(VAR_SCENARIO_MAIN, 3, -1),
            4 => self.scenario_past(VAR_SCENARIO_MAIN, 4, -1),
            5 => self.scenario_past(VAR_SCENARIO_MAIN, 2, -1),
            6 => self.scenario_past(VAR_SCENARIO_MAIN, 0x11, -1), // friend-area list gate
            7 => self.scenario_past(VAR_SCENARIO_MAIN, 5, -1),
            8 => self.scenario_past(VAR_SCENARIO_MAIN, 6, -1),
            9 => self.scenario_past(VAR_SCENARIO_MAIN, 0x12, -1),
            10..=20 => {
                let stage = (id - 3) as u8;
                self.scenario_past(VAR_SCENARIO_MAIN, stage, -1)
            }
            21..=26 => {
                // SUB2..=SUB7 past (0, 0)
                let sub_id = VAR_SCENARIO_SUB1 + (id - 20);
                self.scenario_past(sub_id, 0, 0)
            }
            27 => self.check_quest(0x29),
            28 => rescue_rank == 6,
            29 => self.scenario_past(VAR_SCENARIO_MAIN, 0x12, -1),
            _ => false,
        }
    }

    /// Sets or clears a quest flag (`FUN_0200FFD4` / `FUN_0200FDAC`).
    pub fn set_quest(&mut self, quest_id: u16, enabled: bool) {
        if quest_id < 64 {
            if enabled {
                self.quests |= 1u64 << quest_id;
            } else {
                self.quests &= !(1u64 << quest_id);
            }
        }
    }

    /// Checks a quest flag (`FUN_0201006C` / `FUN_0200FE6C`).
    #[must_use]
    pub const fn check_quest(&self, quest_id: u16) -> bool {
        quest_id < 64 && (self.quests & (1u64 << quest_id)) != 0
    }

    /// Unlocks or locks a friend area.
    pub fn set_friend_area(&mut self, area_id: u16, unlocked: bool) {
        if area_id < 64 {
            if unlocked {
                self.friend_areas |= 1u64 << area_id;
            } else {
                self.friend_areas &= !(1u64 << area_id);
            }
        }
    }

    #[must_use]
    pub const fn has_friend_area(&self, area_id: u16) -> bool {
        area_id < 64 && (self.friend_areas & (1u64 << area_id)) != 0
    }

    fn read_raw_elem(&self, d: VarDesc, index: usize) -> i32 {
        let base = usize::from(d.offset);
        match d.var_type {
            VarType::Bit => {
                let bit = usize::from(d.bit_shift) + index;
                let byte_idx = base + (bit / 8);
                let shift = bit % 8;
                i32::from((self.block.get(byte_idx).copied().unwrap_or(0) >> shift) & 1)
            }
            VarType::U8 | VarType::U8Alt => {
                i32::from(self.block.get(base + index).copied().unwrap_or(0))
            }
            VarType::I8 => i32::from(self.block.get(base + index).copied().unwrap_or(0) as i8),
            VarType::U16 => {
                let off = base + index * 2;
                self.block
                    .get(off..off + 2)
                    .map_or(0, |s| i32::from(u16::from_le_bytes([s[0], s[1]])))
            }
            VarType::I16 => {
                let off = base + index * 2;
                self.block
                    .get(off..off + 2)
                    .map_or(0, |s| i32::from(i16::from_le_bytes([s[0], s[1]])))
            }
            VarType::I32 => {
                let off = base + index * 4;
                self.block
                    .get(off..off + 4)
                    .map_or(0, |s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            }
            VarType::Computed => 0,
        }
    }

    fn write_raw_elem(&mut self, d: VarDesc, index: usize, value: i32) {
        let base = usize::from(d.offset);
        match d.var_type {
            VarType::Bit => {
                let bit = usize::from(d.bit_shift) + index;
                let byte_idx = base + (bit / 8);
                let shift = bit % 8;
                if let Some(slot) = self.block.get_mut(byte_idx) {
                    if value != 0 {
                        *slot |= 1 << shift;
                    } else {
                        *slot &= !(1 << shift);
                    }
                }
            }
            VarType::U8 | VarType::U8Alt | VarType::I8 => {
                if let Some(slot) = self.block.get_mut(base + index) {
                    *slot = value as u8;
                }
            }
            VarType::U16 | VarType::I16 => {
                let off = base + index * 2;
                if let Some(dst) = self.block.get_mut(off..off + 2) {
                    dst.copy_from_slice(&(value as u16).to_le_bytes());
                }
            }
            VarType::I32 => {
                let off = base + index * 4;
                if let Some(dst) = self.block.get_mut(off..off + 4) {
                    dst.copy_from_slice(&value.to_le_bytes());
                }
            }
            VarType::Computed => {}
        }
    }
}

/// Evaluates Blue's comparison operator `FUN_0201FE24` (`0..=10`).
#[must_use]
pub fn eval_compare(op: u8, a: i32, b: i32) -> bool {
    match op {
        0 => true,
        1 => false,
        2 => a == b,
        3 => a > b,
        4 => a < b,
        5 => a >= b,
        6 => a <= b,
        7 | 9 => a != b,
        8 => (a & b) != 0,
        10 if (0..32).contains(&b) => ((a as u32) >> b) & 1 != 0,
        _ => false,
    }
}

/// Evaluates Blue's arithmetic operator `FUN_0201FF48` (`0..=0xB`).
pub fn apply_arith(op: u8, a: i32, b: i32, rng: &mut GlobalRng) -> i32 {
    match op {
        0 => b,
        1 => a.wrapping_sub(b),
        2 => a.wrapping_add(b),
        3 => a.wrapping_mul(b),
        4 => {
            if b == 0 {
                0
            } else {
                a.wrapping_div(b)
            }
        }
        5 => {
            if b == 0 {
                0
            } else {
                a.wrapping_rem(b)
            }
        }
        6 => a & b,
        7 => a | b,
        8 => a ^ b,
        9 => {
            if (0..32).contains(&b) {
                a | (1 << b)
            } else {
                a
            }
        }
        10 => {
            if (0..32).contains(&b) {
                a & !(1 << b)
            } else {
                a
            }
        }
        0xB => {
            if b <= 0 {
                0
            } else {
                rng.int(b)
            }
        }
        _ => a,
    }
}

#[inline]
const fn local_index(id: u16) -> Option<usize> {
    if id >= LOCAL_VAR_BASE && (id - LOCAL_VAR_BASE) < LOCAL_VAR_COUNT as u16 {
        Some((id - LOCAL_VAR_BASE) as usize)
    } else {
        None
    }
}

#[inline]
const fn descriptor(id: u16) -> Option<VarDesc> {
    let idx = id as usize;
    if idx < GLOBAL_VAR_COUNT {
        Some(GLOBAL_VAR_DESCRIPTORS[idx])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_fit_inside_block_without_overlap() {
        let mut occupied = [false; GLOBAL_VAR_BLOCK_LEN];
        for d in GLOBAL_VAR_DESCRIPTORS {
            let size = match d.var_type {
                VarType::Bit => usize::from(d.count.div_ceil(8)),
                VarType::U8 | VarType::I8 | VarType::U8Alt => usize::from(d.count),
                VarType::U16 | VarType::I16 => usize::from(d.count) * 2,
                VarType::I32 => usize::from(d.count) * 4,
                VarType::Computed => 0,
            };
            let start = usize::from(d.offset);
            let end = start + size;
            assert!(end <= GLOBAL_VAR_BLOCK_LEN, "var {} exceeds block", d.id);
            for slot in &mut occupied[start..end] {
                assert!(!*slot, "var {} overlaps another variable", d.id);
                *slot = true;
            }
        }
    }

    #[test]
    fn scenario_and_story_gates_follow_blue_rules() {
        let mut vars = ScriptVars::default();
        assert_eq!(vars.get_pair(VAR_SCENARIO_MAIN), (SCENARIO_UNSET_STAGE, 0));
        assert!(!vars.check_story_flag(0, 0));

        vars.set_scenario(VAR_SCENARIO_MAIN, 2, 1);
        assert!(vars.scenario_past(VAR_SCENARIO_MAIN, 2, 0));
        assert!(!vars.scenario_past(VAR_SCENARIO_MAIN, 2, -1));
        assert!(!vars.check_story_flag(0, 0)); // bag gate off in first dungeon (2, 1)

        vars.set_scenario(VAR_SCENARIO_MAIN, 3, 0);
        assert!(vars.check_story_flag(0, 0)); // bag gate on at stage 3+
        assert!(vars.advance_scenario(VAR_SCENARIO_MAIN, 3));
        assert_eq!(vars.get_pair(VAR_SCENARIO_MAIN), (3, 1));
    }

    #[test]
    fn bit_lists_and_locals_roundtrip() {
        let mut vars = ScriptVars::default();
        let mut locals = [0i16; LOCAL_VAR_COUNT];
        let mut computed = ComputedVars::default();

        vars.set_elem(VAR_DUNGEON_CLEAR_LIST, 5, 1, &mut locals, &mut computed);
        assert_eq!(
            vars.get_elem(VAR_DUNGEON_CLEAR_LIST, 5, &locals, &computed),
            1
        );
        assert_eq!(
            vars.get_elem(VAR_DUNGEON_CLEAR_LIST, 4, &locals, &computed),
            0
        );

        vars.set(LOCAL_VAR_BASE + 2, -42, &mut locals, &mut computed);
        assert_eq!(vars.get(LOCAL_VAR_BASE + 2, &locals, &computed), -42);

        vars.set(VAR_GOLD, 1250, &mut locals, &mut computed);
        assert_eq!(vars.get(VAR_GOLD, &locals, &computed), 1250);
    }
}
