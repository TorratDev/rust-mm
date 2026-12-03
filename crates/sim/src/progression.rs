//! Out-of-dungeon campaign progression: recruited team roster (up to 413 slots), active
//! 4-slot party, friend areas (58 flags), Kangaskhan item storage (240 counts), Felicity Bank
//! savings, IQ skill derivation (`021804CC`), and the `0x400`-byte global script/story variable
//! array. Integer math only.

use serde::{Deserialize, Serialize};

use crate::campaign_missions::JobBoard;
use crate::items::{Bag, Item, MONEY_CAP};
use crate::state::{EntityInfo, Monster, MoveSlot, TEAM_SLOTS};

/// Maximum recruited Pokemon slots in the roster (`ROSTER_RECORDS` in Blue).
pub const ROSTER_SLOTS: usize = 413;
/// Number of Friend Areas in Blue.
pub const FRIEND_AREA_COUNT: usize = 58;
/// Number of Kangaskhan storage item slots (`STORAGE_SLOTS` in Blue).
pub const STORAGE_SLOTS: usize = 240;
/// Length in bytes of the global script/story variable buffer (`SCRIPT_VARS_LEN` in Blue).
pub const STORY_VARS_LEN: usize = 0x400;
/// Maximum Felicity Bank savings (`s32` cap matching Blue).
pub const SAVINGS_CAP: i32 = 9_999_999;
/// Maximum stored quantity per item ID in Kangaskhan Storage.
pub const STORAGE_ITEM_CAP: u16 = 999;
/// Maximum IQ value.
pub const IQ_CAP: i16 = 999;

/// IQ point thresholds -> bit positions in the 24-bit IQ skills mask (`021804CC`, `+0x87`).
const IQ_SKILL_THRESHOLDS: &[(i16, u8)] = &[
    (1, 23),   // Exclusive Move-User
    (10, 8),   // Status Checker
    (15, 3),   // Course Checker
    (30, 6),   // PP Checker
    (40, 10),  // Weak-Target Picker
    (50, 9),   // Efficiency Expert
    (60, 11),  // Weak-Type Picker
    (80, 5),   // Quick Dodger
    (100, 1),  // Type-Advantage Master
    (120, 18), // Self-Curer
    (140, 4),  // Sure-Hit Attacker
    (180, 17), // Non-Sleeper
    (200, 12), // All-Terrain Hiker
    (350, 13), // Super Mobile
];

/// Derives the 24-bit IQ skill bitmask (`021804CC`) unlocked by `iq` points.
#[must_use]
pub fn derive_iq_skills(iq: i16) -> u32 {
    let mut mask = 0u32;
    for &(threshold, bit) in IQ_SKILL_THRESHOLDS {
        if iq >= threshold {
            mask |= 1u32 << bit;
        }
    }
    mask
}

/// One recruited Pokemon persisted in the out-of-dungeon roster.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RosterMember {
    pub species: u16,
    pub level: u8,
    pub exp: i32,
    pub iq: i16,
    pub iq_skills: u32,
    pub hp: i16,
    pub max_hp: i16,
    pub attack: [u8; 2],
    pub defence: [u8; 2],
    pub moves: [MoveSlot; 4],
    pub held_item: Item,
    pub is_team_leader: bool,
    pub active_slot: Option<u8>,
    pub joined_at: u8,
    pub nickname: String,
}

impl RosterMember {
    /// Builds a [`RosterMember`] from a dungeon [`EntityInfo`] and held item.
    #[must_use]
    pub fn from_entity(
        info: &EntityInfo,
        held_item: Item,
        active_slot: Option<u8>,
        nickname: String,
    ) -> Self {
        Self {
            species: info.species,
            level: info.level,
            exp: info.exp,
            iq: info.iq,
            iq_skills: info.iq_skills | derive_iq_skills(info.iq),
            hp: info.hp,
            max_hp: info.max_hp,
            attack: info.attack,
            defence: info.defence,
            moves: info.moves,
            held_item,
            is_team_leader: info.is_team_leader,
            active_slot,
            joined_at: 0,
            nickname,
        }
    }

    /// Adds `delta` IQ points (clamped to `0..=IQ_CAP`) and unlocks derived IQ skills.
    pub fn add_iq(&mut self, delta: i16) {
        self.iq = self.iq.saturating_add(delta).clamp(0, IQ_CAP);
        self.iq_skills |= derive_iq_skills(self.iq);
    }
}

/// Snapshot header of a suspended dungeon quicksave (`gDungeon+0x63C..0x68C`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuspendedDungeon {
    pub dungeon_id: u8,
    pub floor: u8,
    pub mapparam_group: u8,
    pub mapparam_floor: u8,
    pub run_preseed: u32,
    pub floor_seed: u32,
    pub marker: u32,
}

/// Out-of-dungeon campaign progression state shared across dungeon runs and saves.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progression {
    #[serde(default)]
    pub roster: Vec<RosterMember>,
    #[serde(default)]
    pub friend_areas: Vec<bool>,
    #[serde(default)]
    pub storage: Vec<u16>,
    #[serde(default)]
    pub savings: i32,
    #[serde(default)]
    pub story_vars: Vec<u8>,
    #[serde(default)]
    pub rescue_points: i32,
    #[serde(default)]
    pub team_name: String,
    #[serde(default)]
    pub kecleon_shop: [(u8, u8); 8],
    #[serde(default)]
    pub kecleon_wares: [(u8, u8); 4],
    #[serde(default)]
    pub suspended_dungeon: Option<SuspendedDungeon>,
    #[serde(default)]
    pub missions: JobBoard,
}

impl Progression {
    /// Const empty progression for [`crate::state::GameState::new`]. Buffers allocate lazily on
    /// write.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            roster: Vec::new(),
            friend_areas: Vec::new(),
            storage: Vec::new(),
            savings: 0,
            story_vars: Vec::new(),
            rescue_points: 0,
            team_name: String::new(),
            kecleon_shop: [(0, 0); 8],
            kecleon_wares: [(0, 0); 4],
            suspended_dungeon: None,
            missions: JobBoard::empty(),
        }
    }

    /// Pre-sized progression with 58 Friend Areas, 240 storage slots, and `0x400` story bytes.
    #[must_use]
    pub fn new() -> Self {
        Self {
            roster: Vec::new(),
            friend_areas: vec![false; FRIEND_AREA_COUNT],
            storage: vec![0; STORAGE_SLOTS],
            savings: 0,
            story_vars: vec![0; STORY_VARS_LEN],
            rescue_points: 0,
            team_name: String::new(),
            kecleon_shop: [(0, 0); 8],
            kecleon_wares: [(0, 0); 4],
            suspended_dungeon: None,
            missions: JobBoard::empty(),
        }
    }

    /// Whether Friend Area `id` (`0..58`) is unlocked.
    #[must_use]
    pub fn owns_friend_area(&self, id: usize) -> bool {
        id < FRIEND_AREA_COUNT && self.friend_areas.get(id).copied().unwrap_or(false)
    }

    /// Sets ownership of Friend Area `id` (`0..58`).
    pub fn set_friend_area(&mut self, id: usize, owned: bool) {
        if id >= FRIEND_AREA_COUNT {
            return;
        }
        if self.friend_areas.len() < FRIEND_AREA_COUNT {
            self.friend_areas.resize(FRIEND_AREA_COUNT, false);
        }
        self.friend_areas[id] = owned;
    }

    /// Recruits `member` if the roster has space (`< 413`) and any required Friend Area is owned.
    pub fn recruit(
        &mut self,
        mut member: RosterMember,
        required_friend_area: Option<usize>,
    ) -> bool {
        if self.roster.len() >= ROSTER_SLOTS {
            return false;
        }
        if let Some(area) = required_friend_area
            && !self.owns_friend_area(area)
        {
            return false;
        }
        member.iq = member.iq.clamp(0, IQ_CAP);
        member.iq_skills |= derive_iq_skills(member.iq);
        self.roster.push(member);
        true
    }

    /// Luminous Cave evolution for `roster_index`, applying species ID and stat bonuses.
    pub fn evolve(
        &mut self,
        roster_index: usize,
        new_species: u16,
        hp_bonus: i16,
        atk_bonus: [u8; 2],
        def_bonus: [u8; 2],
    ) -> bool {
        let Some(member) = self.roster.get_mut(roster_index) else {
            return false;
        };
        member.species = new_species;
        member.max_hp = member.max_hp.saturating_add(hp_bonus).clamp(1, 999);
        member.hp = member.hp.saturating_add(hp_bonus).clamp(1, member.max_hp);
        member.attack[0] = member.attack[0].saturating_add(atk_bonus[0]);
        member.attack[1] = member.attack[1].saturating_add(atk_bonus[1]);
        member.defence[0] = member.defence[0].saturating_add(def_bonus[0]);
        member.defence[1] = member.defence[1].saturating_add(def_bonus[1]);
        true
    }

    /// Active party members sorted by `active_slot` (`0..4`).
    #[must_use]
    pub fn active_team(&self) -> Vec<&RosterMember> {
        let mut active: Vec<&RosterMember> = self
            .roster
            .iter()
            .filter(|m| m.active_slot.is_some_and(|s| usize::from(s) < TEAM_SLOTS))
            .collect();
        active.sort_by_key(|m| m.active_slot);
        active
    }

    /// Assigns the active party (`0..4` distinct valid indices in `roster`), setting slot 0 as
    /// team leader.
    pub fn set_active_team(&mut self, roster_indices: &[usize]) -> bool {
        if roster_indices.len() > TEAM_SLOTS {
            return false;
        }
        for (pos, &idx) in roster_indices.iter().enumerate() {
            if idx >= self.roster.len() || roster_indices[..pos].contains(&idx) {
                return false;
            }
        }
        for m in &mut self.roster {
            m.active_slot = None;
            m.is_team_leader = false;
        }
        for (slot, &idx) in roster_indices.iter().enumerate() {
            if let Some(m) = self.roster.get_mut(idx) {
                m.active_slot = Some(slot as u8);
                m.is_team_leader = slot == 0;
            }
        }
        true
    }

    /// Quantity of `item_id` stored in Kangaskhan Storage (`0..240`).
    #[must_use]
    pub fn storage_count(&self, item_id: u8) -> u16 {
        let idx = usize::from(item_id);
        if idx >= STORAGE_SLOTS {
            return 0;
        }
        self.storage.get(idx).copied().unwrap_or(0)
    }

    /// Deposits up to `qty` of `item_id` into Kangaskhan Storage (cap 999); returns deposited qty.
    pub fn deposit_item(&mut self, item_id: u8, qty: u16) -> u16 {
        let idx = usize::from(item_id);
        if idx >= STORAGE_SLOTS {
            return 0;
        }
        if self.storage.len() < STORAGE_SLOTS {
            self.storage.resize(STORAGE_SLOTS, 0);
        }
        let cur = self.storage[idx];
        let added = qty.min(STORAGE_ITEM_CAP.saturating_sub(cur));
        self.storage[idx] = cur + added;
        added
    }

    /// Withdraws up to `qty` of `item_id` from Kangaskhan Storage; returns withdrawn qty.
    pub fn withdraw_item(&mut self, item_id: u8, qty: u16) -> u16 {
        let idx = usize::from(item_id);
        if idx >= STORAGE_SLOTS || idx >= self.storage.len() {
            return 0;
        }
        let cur = self.storage[idx];
        let taken = qty.min(cur);
        self.storage[idx] = cur - taken;
        taken
    }

    /// Deposits up to `amount` Poké from `bag` into Felicity Bank; returns amount transferred.
    pub fn deposit_money(&mut self, bag: &mut Bag, amount: i32) -> i32 {
        let room = SAVINGS_CAP.saturating_sub(self.savings).max(0);
        let moved = amount.max(0).min(bag.money.max(0)).min(room);
        bag.money -= moved;
        self.savings += moved;
        moved
    }

    /// Withdraws up to `amount` Poké from Felicity Bank into `bag`; returns amount transferred.
    pub fn withdraw_money(&mut self, bag: &mut Bag, amount: i32) -> i32 {
        let room = MONEY_CAP.saturating_sub(bag.money).max(0);
        let moved = amount.max(0).min(self.savings.max(0)).min(room);
        self.savings -= moved;
        bag.money += moved;
        moved
    }

    /// Reads one byte from the `0x400`-byte script variable buffer (`0` if unset/out of bounds).
    #[must_use]
    pub fn story_var_u8(&self, offset: usize) -> u8 {
        if offset >= STORY_VARS_LEN {
            return 0;
        }
        self.story_vars.get(offset).copied().unwrap_or(0)
    }

    /// Writes one byte to the `0x400`-byte script variable buffer.
    pub fn set_story_var_u8(&mut self, offset: usize, value: u8) {
        if offset >= STORY_VARS_LEN {
            return;
        }
        if self.story_vars.len() < STORY_VARS_LEN {
            self.story_vars.resize(STORY_VARS_LEN, 0);
        }
        self.story_vars[offset] = value;
    }

    /// Reads a little-endian `u16` from `offset..offset + 2` in `story_vars`.
    #[must_use]
    pub fn story_var_u16(&self, offset: usize) -> u16 {
        u16::from_le_bytes([self.story_var_u8(offset), self.story_var_u8(offset + 1)])
    }

    /// Writes a little-endian `u16` to `offset..offset + 2` in `story_vars`.
    pub fn set_story_var_u16(&mut self, offset: usize, value: u16) {
        if offset + 1 >= STORY_VARS_LEN {
            return;
        }
        let bytes = value.to_le_bytes();
        self.set_story_var_u8(offset, bytes[0]);
        self.set_story_var_u8(offset + 1, bytes[1]);
    }

    /// Reads bit `bit` (`0..8`) of byte `offset` in `story_vars`.
    #[must_use]
    pub fn story_flag(&self, offset: usize, bit: u8) -> bool {
        bit < 8 && (self.story_var_u8(offset) & (1u8 << bit)) != 0
    }

    /// Sets or clears bit `bit` (`0..8`) of byte `offset` in `story_vars`.
    pub fn set_story_flag(&mut self, offset: usize, bit: u8, value: bool) {
        if bit >= 8 || offset >= STORY_VARS_LEN {
            return;
        }
        let cur = self.story_var_u8(offset);
        let next = if value {
            cur | (1u8 << bit)
        } else {
            cur & !(1u8 << bit)
        };
        self.set_story_var_u8(offset, next);
    }

    /// Claims rewards from all completed Pelipper / mailbox missions into `bag` and `self`.
    pub fn claim_mission_rewards(
        &mut self,
        bag: &mut Bag,
    ) -> Vec<crate::campaign_missions::MissionReward> {
        let mut board = std::mem::take(&mut self.missions);
        let rewards = board.claim_rewards(bag, self);
        self.missions = board;
        rewards
    }

    /// Copies updated stats, EXP, IQ, moves, and held items from an active dungeon team back to
    /// matching roster members (`active_slot == Some(slot)`).
    pub(crate) fn sync_from_dungeon(&mut self, team: &[Monster], held: &[Item]) {
        for (slot_idx, m) in team.iter().enumerate() {
            let Some(member) = self
                .roster
                .iter_mut()
                .find(|r| r.active_slot == Some(slot_idx as u8))
            else {
                continue;
            };
            member.level = m.info.level;
            member.exp = m.info.exp;
            member.iq = m.info.iq.clamp(0, IQ_CAP);
            member.iq_skills |= m.info.iq_skills | derive_iq_skills(member.iq);
            member.hp = m.info.max_hp;
            member.max_hp = m.info.max_hp;
            member.attack = m.info.attack;
            member.defence = m.info.defence;
            member.moves = m.info.moves;
            member.held_item = held.get(slot_idx).copied().unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iq_skill_derivation_and_add_iq_unlock_expected_bits() {
        assert_eq!(derive_iq_skills(0), 0);
        let iq50 = derive_iq_skills(50);
        assert_ne!(iq50 & (1 << 23), 0);
        assert_ne!(iq50 & (1 << 8), 0);
        assert_ne!(iq50 & (1 << 3), 0);
        assert_ne!(iq50 & (1 << 9), 0);
        assert_eq!(iq50 & (1 << 1), 0);

        let iq350 = derive_iq_skills(350);
        for bit in [1, 3, 4, 5, 6, 8, 9, 10, 11, 12, 13, 17, 18, 23] {
            assert_ne!(iq350 & (1 << bit), 0, "bit {bit} expected at IQ 350");
        }

        let mut member = RosterMember {
            iq: 90,
            ..RosterMember::default()
        };
        member.add_iq(1500);
        assert_eq!(member.iq, IQ_CAP);
        assert_ne!(member.iq_skills & (1 << 13), 0);
    }

    #[test]
    fn roster_recruitment_active_team_and_luminous_cave_evolution_work() {
        let mut prog = Progression::new();
        let starter = RosterMember {
            species: 1,
            level: 5,
            hp: 25,
            max_hp: 25,
            attack: [10, 11],
            defence: [8, 9],
            iq: 15,
            ..RosterMember::default()
        };
        assert!(prog.recruit(starter, None));
        assert!(prog.set_active_team(&[0]));
        assert_eq!(prog.active_team().len(), 1);
        assert!(prog.active_team()[0].is_team_leader);
        assert_ne!(prog.active_team()[0].iq_skills & (1 << 3), 0);

        // Recruitment with missing friend area is refused until unlocked.
        let recruit = RosterMember {
            species: 25,
            level: 7,
            hp: 30,
            max_hp: 30,
            ..RosterMember::default()
        };
        assert!(!prog.recruit(recruit.clone(), Some(4)));
        prog.set_friend_area(4, true);
        assert!(prog.owns_friend_area(4));
        assert!(prog.recruit(recruit, Some(4)));

        // Active team rejects duplicates or out-of-range indices without mutating.
        assert!(!prog.set_active_team(&[0, 0]));
        assert!(prog.set_active_team(&[1, 0]));
        assert_eq!(prog.active_team()[0].species, 25);
        assert!(prog.active_team()[0].is_team_leader);
        assert!(!prog.roster[0].is_team_leader);

        // Evolution updates species and adds stat bonuses.
        assert!(prog.evolve(0, 2, 10, [3, 4], [2, 1]));
        assert_eq!(prog.roster[0].species, 2);
        assert_eq!(prog.roster[0].max_hp, 35);
        assert_eq!(prog.roster[0].attack, [13, 15]);
    }

    #[test]
    fn kangaskhan_storage_felicity_bank_and_story_vars_enforce_caps() {
        let mut prog = Progression::empty();
        assert_eq!(prog.deposit_item(12, 995), 995);
        assert_eq!(prog.deposit_item(12, 20), 4);
        assert_eq!(prog.storage_count(12), STORAGE_ITEM_CAP);
        assert_eq!(prog.withdraw_item(12, 500), 500);
        assert_eq!(prog.storage_count(12), 499);

        let mut bag = Bag {
            slots: [Item::default(); crate::items::BAG_SLOTS],
            money: 1500,
        };
        assert_eq!(prog.deposit_money(&mut bag, 1000), 1000);
        assert_eq!((bag.money, prog.savings), (500, 1000));
        assert_eq!(prog.withdraw_money(&mut bag, 400), 400);
        assert_eq!((bag.money, prog.savings), (900, 600));

        prog.set_story_var_u8(0, 7);
        prog.set_story_var_u16(0x10, 0x1234);
        prog.set_story_flag(0x20, 5, true);
        assert_eq!(prog.story_var_u8(0), 7);
        assert_eq!(prog.story_var_u16(0x10), 0x1234);
        assert!(prog.story_flag(0x20, 5));
        prog.set_story_flag(0x20, 5, false);
        assert!(!prog.story_flag(0x20, 5));
    }
}
