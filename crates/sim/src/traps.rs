//! Traps (`docs/re/items.md`, P5): trap entities from the spawn marks, who a trap springs on,
//! and the effects of the decoded ids.
//!
//! A trap is a floor object of entity type 2 with a two-byte record: the id and the side that
//! laid it (`by`, record byte 1), plus the seen flag (entity `+0x20`). [`place_traps`] is
//! `PlaceRandomTraps` (`02198824`): one trap per tile with the trap mark (spawn `0x4`), id 6 on a
//! tile that also has the warp mark (`0x40`), else a weighted id from `PickRandomTrapId`
//! (`02138C68`). A placed trap has `by` 0, or 2 and seen for the wonder tile (id `0x11`). The
//! step trigger is `02165B00` (leader) and `02187420` (every other monster), see
//! [`Dungeon::step_on_trap`]; the dispatcher is `02197D88`.
//!
//! Effects decoded here: 2 (sticky), `0xB` (seal), `0xF` (PP), `0x10` and `0x13` (damage).
//!
//! # Shortcuts
//!
//! - Placement: `02198824` scans x from 0 to 0x37 (inner loop) and y from 0 to 0x1F (outer
//!   loop), which is the row-by-row order used here. The id roll is
//!   `DungeonRandInt(0x2710)` against cumulative weights (`roll <= weight`, zero weights
//!   skipped, fallback `0x10`), the item picker's form: the bound is assumed
//!   (`DAT_ov_0001__02138cc0` was not read). With no weights given ([`TrapTables::weights`]
//!   empty) no trap is placed and nothing is drawn, so floors that were built without trap
//!   tables keep their draws. The weight table (`mapparam` trap list) is taken from the caller;
//!   the cap on trap entities is not modelled.
//! - Not placed: fixed-room traps (`02152FAC`), traps laid by a move (`0215FEEC`) and
//!   `021983F8` reuse. Floor entry is the only writer.
//! - The see-traps effect (`021805B0(e, 0x13)`, which reveals a trap instead of firing) is not
//!   modelled: nobody has it. A trap is seen only when it fires or is wonder tile.
//! - The avoid roll (`02197D88`): for any monster target (leader, partner, wild) and id other
//!   than `0x11`, one `DungeonRandInt(100)` is drawn (the caller flag `a4` is 1 on every path).
//!   It comes before the Trap Scarf test (held item `0x1C`), and the scarf avoids for any
//!   monster. A roll under 15 avoids only when the old seen flag was clear
//!   (`gDungeon+0x15FA7` is taken as 0). The seen flag is set before the test, so an avoided
//!   trap is seen.
//! - `0217BB20` (`info+8`) and the post-effect `02183BB4` are not read, so not run. The sprung
//!   message is not modelled.
//! - A team member that a leader swap moves onto a tile does not spring a trap there.
//! - Damage (ids `0x10`, `0x13`): `DealDamageToEntity_Async` is reduced to the HP loss, with no
//!   draw of its own; the damage values sit behind pointer slots the notes do not read, so they
//!   come from [`TrapTables`] (0 by default). A wild monster taken to 0 HP stays on the floor:
//!   the faint is not run (a wild turn is mid-loop).
//! - Sticky (id 2): the guard `021432E8(m, 0xE)` is not read and is taken as passing, and the
//!   bag pick is read as the bag slots that hold an item and are not sticky (the note says
//!   "bit 1", 1-based as in P7). Any team member's trap sticks an item of the team bag; a wild
//!   monster has none. No candidate draws nothing.
//! - Seal (id `0xB`): the guard `02180870(user, t, 1)` is not read and is taken as 0. Byte 1 bit
//!   0 of a move slot is the sealed bit; no candidate draws nothing.
//! - PP (id `0xF`): the tail call `02175C34` is not read.
//! - Id 0 (launcher), 1 (mud), 3 (grimy), 4 (summon), 5 and `0x1B` (pitfall), 6 (warp), 7
//!   (gust), 8 (spin), 9 (sleep), 0xA (slow), 0xC (poison), 0xD and 0xE (explosions), `0x11`
//!   (wonder tile), `0x12` (items to monsters), `0x14` to `0x1A` (empty in the game): springing
//!   one marks it seen and does nothing, with no draw. Ids 4 and `0x12` would consume the trap;
//!   here they stay.

use serde::{Deserialize, Serialize};

use crate::floor::{
    self, Floor, HEIGHT, NO_ROOM, TERRAIN_FLOOR, TERRAIN_IMPASSABLE_WALL, TERRAIN_TYPE_MASK, WIDTH,
};
use crate::items::{FLAG_SHOP, FLAG_STICKY, Item, NOSTICK_CAP, PECHA_SCARF, PERSIM_BAND};
use crate::rng::DungeonRng;
use crate::state::{DIRECTIONS, Dungeon, MoveSlot};
use crate::status::{self, Inflict};
use crate::targeting::Slot;

/// Trap ids in a floor's weight list.
pub const TRAP_IDS: usize = 20;

/// The trap mark in a tile's spawn word (`SPAWN_TRAP`, `docs/re/structs.md`).
const SPAWN_TRAP: u16 = 0x4;
/// The warp mark: the tile gets trap id 6 (`SPAWN_WARP_TILE`).
const SPAWN_WARP: u16 = 0x40;
/// The id roll's bound (the item picker's, see the module shortcuts).
const ROLL: i32 = 0x2710;
/// The id `PickRandomTrapId` falls back to.
const FALLBACK_ID: u8 = 0x10;

/// Trap ids (`0..=0x13` in `ov_0001::02197D88`).
pub mod id {
    pub const TRIP: u8 = 0;
    pub const MUD: u8 = 1;
    pub const STICKY: u8 = 2;
    pub const GRIMY: u8 = 3;
    pub const SUMMON: u8 = 4;
    pub const PITFALL: u8 = 5;
    pub const WARP: u8 = 6;
    pub const GUST: u8 = 7;
    pub const SPIN: u8 = 8;
    pub const SLUMBER: u8 = 9;
    pub const SLOW: u8 = 0xA;
    pub const SEAL: u8 = 0xB;
    pub const POISON: u8 = 0xC;
    pub const SELFDESTRUCT: u8 = 0xD;
    pub const EXPLOSION: u8 = 0xE;
    pub const PP: u8 = 0xF;
    /// Damage trap (Red's chestnut) [red-hypothesis].
    pub const DAMAGE: u8 = 0x10;
    pub const WONDER: u8 = 0x11;
    pub const MONSTER: u8 = 0x12;
    /// Spike trap [red-hypothesis].
    pub const SPIKE: u8 = 0x13;
    pub const PITFALL_TRIGGERED: u8 = 0x1B;
}

/// Who laid the trap (record byte 1): natural, a team member, or a wild monster.
pub mod by {
    pub const NATURAL: u8 = 0;
    pub const TEAM: u8 = 1;
    pub const WILD: u8 = 2;
}

/// The held item that always avoids a trap (Trap Scarf [red-hypothesis]).
pub const TRAP_SCARF: u8 = 0x1C;
/// The avoid roll's bound and threshold (`02197D88`).
const AVOID_BOUND: i32 = 100;
const AVOID_UNDER: i32 = 15;

/// One trap entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trap {
    /// Record byte 0.
    pub id: u8,
    /// The tile (entity `+4`, `+6`).
    pub pos: (i16, i16),
    /// Record byte 1: who laid it (see [`by`]).
    pub by: u8,
    /// Entity `+0x20`: the trap has been seen.
    pub seen: bool,
}

/// What the traps of a run need from the ROM: the id weights of the floor and the damage
/// numbers. The game reads them per floor from `mapparam` and two pointer slots; the sim takes
/// one set for the run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrapTables {
    /// The floor's cumulative weights, one per trap id (see [`TRAP_IDS`]). Empty: no traps are
    /// placed.
    pub weights: Vec<u16>,
    /// The damage of id `0x10` (`s16 *PTR_021AA084`).
    pub damage: i16,
    /// The damage of id `0x13` (`s16 *PTR_021AA0A8`).
    pub spike_damage: i16,
    /// Optional per-floor cumulative trap weights indexed by `floor_number - 1`.
    #[serde(default)]
    pub floor_weights: Vec<Vec<u16>>,
}

impl TrapTables {
    /// Returns the cumulative trap weights for 1-based `floor_number`, falling back to `weights`.
    #[must_use]
    pub fn weights_for_floor(&self, floor_number: u32) -> &[u16] {
        let idx = usize::try_from(floor_number.saturating_sub(1)).unwrap_or(0);
        self.floor_weights
            .get(idx)
            .filter(|w| !w.is_empty())
            .map_or(&self.weights, Vec::as_slice)
    }
}

/// The traps of a floor and the tables they use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrapState {
    pub(crate) list: Vec<Trap>,
    pub(crate) tables: TrapTables,
}

/// `PickRandomTrapId` (`02138C68`): one roll, the first id with a non-zero cumulative weight at
/// or above it, else [`FALLBACK_ID`].
fn pick_id_from(weights: &[u16], rng: &mut DungeonRng) -> u8 {
    let roll = rng.int(ROLL);
    weights
        .iter()
        .take(TRAP_IDS)
        .position(|&w| w != 0 && roll <= i32::from(w))
        .and_then(|i| u8::try_from(i).ok())
        .unwrap_or(FALLBACK_ID)
}

#[cfg(test)]
fn pick_id(tables: &TrapTables, rng: &mut DungeonRng) -> u8 {
    pick_id_from(&tables.weights, rng)
}

/// `PlaceRandomTraps` (`02198824`): the traps of a floor just generated, read from the spawn
/// marks (call before the visibility reset clears them, and before the floor items).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn place_traps(floor: &Floor, tables: &TrapTables, rng: &mut DungeonRng) -> Vec<Trap> {
    place_traps_for_floor(floor, tables, 1, rng)
}

pub(crate) fn place_traps_for_floor(
    floor: &Floor,
    tables: &TrapTables,
    floor_number: u32,
    rng: &mut DungeonRng,
) -> Vec<Trap> {
    let mut list = Vec::new();
    let weights = tables.weights_for_floor(floor_number);
    if weights.is_empty() {
        return list;
    }
    for y in 0..floor::HEIGHT as i32 {
        for x in 0..floor::WIDTH as i32 {
            let Some(tile) = floor.tile(x, y) else {
                continue;
            };
            let marks = tile.spawn_or_visibility;
            if marks & SPAWN_TRAP == 0 {
                continue;
            }
            let id = if marks & SPAWN_WARP != 0 {
                id::WARP
            } else {
                pick_id_from(weights, rng)
            };
            let wonder = id == id::WONDER;
            list.push(Trap {
                id,
                pos: (x as i16, y as i16),
                by: if wonder { by::WILD } else { by::NATURAL },
                seen: wonder,
            });
        }
    }
    list
}

/// Whether a trap laid by `by` springs on a monster (`02165B00` for the leader, `02187420` for
/// the others): the leader on side 0 or 2; a team partner on side 0 once seen, or side 2; a wild
/// monster on side 1. See the table in `docs/re/items.md`, P5b.
const fn springs_on(slot: Slot, by: u8, seen: bool) -> bool {
    match slot {
        Slot::Team(0) => by == self::by::NATURAL || by == self::by::WILD,
        Slot::Team(_) => (by == self::by::NATURAL && seen) || by == self::by::WILD,
        Slot::Wild(_) => by == self::by::TEAM,
    }
}

impl Dungeon {
    /// The traps of the floor.
    #[must_use]
    pub fn traps(&self) -> &[Trap] {
        &self.traps.list
    }

    /// The trap on `pos`, if any.
    #[must_use]
    pub fn trap_at(&self, pos: (i16, i16)) -> Option<&Trap> {
        self.traps.list.iter().find(|t| t.pos == pos)
    }

    /// A monster has stepped onto its tile: springs the trap there when the rule allows
    /// (`02165B00`, `02187420`), through the dispatcher `02197D88(entity, pos, 0, 1)`. Returns
    /// the id of the trap that took effect; `None` when there is no trap, it does not spring on
    /// this monster, or the monster avoided it.
    pub(crate) fn step_on_trap(&mut self, slot: Slot) -> Option<u8> {
        let pos = match slot {
            Slot::Team(i) => self.team.get(i)?.pos,
            Slot::Wild(i) => self.wild.get(i)?.pos,
        };
        let index = self.traps.list.iter().position(|t| t.pos == pos)?;
        let trap = self.traps.list[index];
        if !springs_on(slot, trap.by, trap.seen) {
            return None;
        }
        // `02197D88` saves the old seen flag, sets it, then tests the avoid: an avoided trap is
        // seen afterwards. The roll is drawn for every monster, before the scarf test.
        self.traps.list[index].seen = true;
        if trap.id != id::WONDER {
            let roll = self.rng.int(AVOID_BOUND);
            let scarf = self.held_item_id(slot).is_some_and(|h| h == TRAP_SCARF);
            let sees_invisible = match slot {
                Slot::Team(0) => self.leader_sees_invisible(),
                Slot::Team(i) => {
                    self.team
                        .get(i)
                        .is_some_and(|m| m.info.status.blinker == crate::status::EYEDROPS)
                        || self.held_item_id(slot) == Some(crate::items::GOGGLE_SPECS)
                }
                Slot::Wild(_) => false,
            };
            if scarf || (roll < AVOID_UNDER && !trap.seen && !sees_invisible) {
                return None;
            }
        }
        self.trap_effect(trap.id, index, slot);
        Some(trap.id)
    }

    /// The id of the item a monster holds, if any: the team's held slots; wild monsters hold
    /// none here.
    fn held_item_id(&self, slot: Slot) -> Option<u8> {
        match slot {
            Slot::Team(i) => self.items.held.get(i).filter(|h| h.exists()).map(|h| h.id),
            Slot::Wild(_) => None,
        }
    }

    /// The switch of `02197D88`.
    fn trap_effect(&mut self, trap: u8, index: usize, slot: Slot) {
        match trap {
            id::TRIP => self.trip_trap(slot),
            id::MUD => self.mud_trap(slot),
            id::STICKY => self.sticky_trap(slot),
            id::GRIMY => self.grimy_trap(),
            id::SUMMON => self.summon_trap(index),
            id::PITFALL | id::PITFALL_TRIGGERED => self.pitfall_trap(index, slot),
            id::WARP => self.warp_monster(slot),
            id::GUST => self.gust_trap(slot),
            id::SPIN => self.spin_trap(slot),
            id::SLUMBER => self.slumber_trap(slot),
            id::SLOW => self.slow_trap(slot),
            id::SEAL => self.seal_trap(slot),
            id::POISON => self.poison_trap(slot),
            id::SELFDESTRUCT => self.explosion_trap(index, 1, None),
            id::EXPLOSION => self.explosion_trap(index, 2, Some(40)),
            id::PP => self.pp_trap(slot),
            id::DAMAGE => self.trap_damage(slot, self.traps.tables.damage),
            id::WONDER => self.wonder_trap(slot),
            id::MONSTER => self.monster_trap(index),
            id::SPIKE => self.trap_damage(slot, self.traps.tables.spike_damage),
            _ => {}
        }
    }

    fn trap_inflict(&mut self, slot: Slot, kind: Inflict) {
        let same = slot == Slot::Team(0);
        let base = match slot {
            Slot::Team(_) => self.leader_speed,
            Slot::Wild(_) => status::WILD_BASE_STAGE,
        };
        let held = self.held_of(slot);
        let mut rng = self.rng;
        if let Some(info) = self.info_mut(slot) {
            status::inflict(kind, &mut rng, info, same, base, held);
        }
        self.rng = rng;
    }

    /// `02196F84`: drops `slot`'s held item on an adjacent open tile (or underfoot if none).
    fn trip_trap(&mut self, slot: Slot) {
        let Slot::Team(member) = slot else {
            return;
        };
        let item = self.items.held.get(member).copied().unwrap_or_default();
        if !item.exists() {
            return;
        }
        let pos = self.team[member].pos;
        self.items.held[member] = Item::default();
        let drop_pos = DIRECTIONS
            .iter()
            .map(|d| {
                let (dx, dy) = d.delta();
                (pos.0 + dx as i16, pos.1 + dy as i16)
            })
            .find(|&p| {
                self.floor
                    .tile(i32::from(p.0), i32::from(p.1))
                    .is_some_and(|t| t.terrain & TERRAIN_TYPE_MASK == TERRAIN_FLOOR)
                    && !self.occupied(p.0, p.1)
                    && self.items.slot_at(p).is_none()
            })
            .unwrap_or(pos);
        self.items.spawn_on(drop_pos, item, false);
    }

    /// `02197CB8`: lowers one random offensive or defensive stage by 1.
    fn mud_trap(&mut self, slot: Slot) {
        let stat = self.rng.int(4);
        if let Some(info) = self.info_mut(slot) {
            match stat {
                0 => info.offensive_stages[0] = (info.offensive_stages[0] - 1).max(0),
                1 => info.offensive_stages[1] = (info.offensive_stages[1] - 1).max(0),
                2 => info.defensive_stages[0] = (info.defensive_stages[0] - 1).max(0),
                _ => info.defensive_stages[1] = (info.defensive_stages[1] - 1).max(0),
            }
        }
    }

    /// `02197AF8`: one bag item that exists and is not sticky becomes sticky (unless Nostick Cap).
    fn sticky_trap(&mut self, slot: Slot) {
        if matches!(slot, Slot::Wild(_)) || self.held_of(slot).holds(NOSTICK_CAP) {
            return;
        }
        let candidates: Vec<usize> = self
            .items
            .bag
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.exists() && !s.sticky())
            .map(|(i, _)| i)
            .collect();
        let Some(n) = i32::try_from(candidates.len()).ok().filter(|&n| n > 0) else {
            return;
        };
        let pick = usize::try_from(self.rng.int(n)).unwrap_or(0);
        if let Some(&i) = candidates.get(pick) {
            self.items.bag.slots[i].flags |= FLAG_STICKY;
        }
    }

    /// `02197828`: turns one random food-category bag item into Grimy Food (`0x54`).
    fn grimy_trap(&mut self) {
        let candidates: Vec<usize> = self
            .items
            .bag
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.exists() && self.items.tables.category(s.id) == 2)
            .map(|(i, _)| i)
            .collect();
        let Some(n) = i32::try_from(candidates.len()).ok().filter(|&n| n > 0) else {
            return;
        };
        let pick = usize::try_from(self.rng.int(n)).unwrap_or(0);
        if let Some(&i) = candidates.get(pick) {
            self.items.bag.slots[i].id = 0x54;
        }
    }

    /// `0219752C`: spawns 1..=3 wild monsters nearby and consumes the trap.
    fn summon_trap(&mut self, index: usize) {
        let pos = self.traps.list[index].pos;
        let count = usize::try_from(self.rng.int(3) + 1).unwrap_or(1);
        let mut tiles = Vec::new();
        for dy in -2i16..=2 {
            for dx in -2i16..=2 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let p = (pos.0 + dx, pos.1 + dy);
                if self
                    .floor
                    .tile(i32::from(p.0), i32::from(p.1))
                    .is_some_and(|t| t.terrain & TERRAIN_TYPE_MASK == TERRAIN_FLOOR)
                    && !self.occupied(p.0, p.1)
                {
                    tiles.push(p);
                }
            }
        }
        for p in tiles.into_iter().take(count) {
            self.spawn_wild_at(p);
        }
        self.traps.list.remove(index);
    }

    /// `02197684`: leader queues next-floor descent; non-leader takes 5 HP. Removes the trap.
    fn pitfall_trap(&mut self, index: usize, slot: Slot) {
        if slot == Slot::Team(0) {
            self.stairs_pending = true;
        } else {
            self.trap_damage(slot, 5);
        }
        self.traps.list.remove(index);
    }

    /// `021972B4`: pushes `slot` up to 10 open tiles in a random direction.
    fn gust_trap(&mut self, slot: Slot) {
        let dir_idx = usize::try_from(self.rng.int(8)).unwrap_or(0);
        let (dx, dy) = DIRECTIONS[dir_idx % DIRECTIONS.len()].delta();
        self.push_in_direction(slot, dx as i16, dy as i16, 10);
    }

    fn spin_trap(&mut self, slot: Slot) {
        if !self.held_of(slot).holds(PERSIM_BAND) {
            self.trap_inflict(slot, Inflict::Confuse);
        }
    }

    fn slumber_trap(&mut self, slot: Slot) {
        self.trap_inflict(slot, Inflict::Sleep);
    }

    fn slow_trap(&mut self, slot: Slot) {
        self.trap_inflict(slot, Inflict::SpeedDown);
    }

    fn poison_trap(&mut self, slot: Slot) {
        if !self.held_of(slot).holds(PECHA_SCARF) {
            self.trap_inflict(slot, Inflict::Poison);
        }
    }

    /// `021979FC`/`021979CC`: blasts walls within `radius` into floor and damages nearby monsters.
    fn explosion_trap(&mut self, index: usize, radius: i16, fixed_damage: Option<i16>) {
        let center = self.traps.list[index].pos;
        let x0 = (center.0 - radius).max(1);
        let x1 = (center.0 + radius).min(WIDTH as i16 - 2);
        let y0 = (center.1 - radius).max(1);
        let y1 = (center.1 + radius).min(HEIGHT as i16 - 2);
        for y in y0..=y1 {
            for x in x0..=x1 {
                if let Some(tile) = self.floor.tile_mut(i32::from(x), i32::from(y))
                    && tile.terrain & TERRAIN_IMPASSABLE_WALL == 0
                    && tile.terrain & TERRAIN_TYPE_MASK == 0
                {
                    tile.terrain = (tile.terrain & !TERRAIN_TYPE_MASK) | TERRAIN_FLOOR;
                }
            }
        }
        let in_blast = |pos: (i16, i16)| {
            (pos.0 - center.0).abs() <= radius && (pos.1 - center.1).abs() <= radius
        };
        for m in self.team.iter_mut().chain(self.wild.iter_mut()) {
            if in_blast(m.pos) {
                let dmg = fixed_damage.unwrap_or_else(|| (m.info.hp / 2).max(1));
                m.info.hp = m.info.hp.saturating_sub(dmg).max(0);
            }
        }
        self.traps.list.remove(index);
    }

    /// `02197404`: Wonder Tile resets any lowered stat stages (`< 10`) on `slot` back to 10.
    fn wonder_trap(&mut self, slot: Slot) {
        if let Some(info) = self.info_mut(slot) {
            for s in &mut info.offensive_stages {
                if *s < 10 {
                    *s = 10;
                }
            }
            for s in &mut info.defensive_stages {
                if *s < 10 {
                    *s = 10;
                }
            }
            if info.accuracy_stage < 10 {
                info.accuracy_stage = 10;
            }
            if info.evasion_stage < 10 {
                info.evasion_stage = 10;
            }
        }
    }

    /// `0219706C`: converts non-shop floor items in the room (or radius 2) to wild monsters.
    fn monster_trap(&mut self, index: usize) {
        let center = self.traps.list[index].pos;
        let room = self
            .floor
            .tile(i32::from(center.0), i32::from(center.1))
            .map_or(NO_ROOM, |t| t.room);
        let victims: Vec<(usize, (i16, i16))> = self
            .items
            .floor
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| {
                let fi = slot.as_ref()?;
                if fi.item.flags & FLAG_SHOP != 0 || self.occupied(fi.pos.0, fi.pos.1) {
                    return None;
                }
                let in_area = if room != NO_ROOM {
                    self.floor
                        .tile(i32::from(fi.pos.0), i32::from(fi.pos.1))
                        .is_some_and(|t| t.room == room)
                } else {
                    (fi.pos.0 - center.0).abs() <= 2 && (fi.pos.1 - center.1).abs() <= 2
                };
                in_area.then_some((i, fi.pos))
            })
            .collect();
        for (slot_idx, pos) in victims {
            self.items.remove_on(slot_idx, false);
            self.spawn_wild_at(pos);
        }
        self.traps.list.remove(index);
    }

    /// `021972E8`: one move slot that holds a move and is not sealed gets sealed, picked by
    /// `DungeonRandInt(n)`.
    fn seal_trap(&mut self, slot: Slot) {
        let Some(info) = self.info_of(slot) else {
            return;
        };
        let candidates: Vec<usize> = info
            .moves
            .iter()
            .enumerate()
            .filter(|(_, m)| m.flags & MoveSlot::HOLDS_MOVE != 0 && m.flags2 & MOVE_SEALED == 0)
            .map(|(i, _)| i)
            .collect();
        let Some(n) = i32::try_from(candidates.len()).ok().filter(|&n| n > 0) else {
            return;
        };
        let pick = usize::try_from(self.rng.int(n)).unwrap_or(0);
        if let (Some(&i), Some(info)) = (candidates.get(pick), self.info_mut(slot)) {
            info.moves[i].flags2 |= MOVE_SEALED;
        }
    }

    /// `02197414`: one move that holds a move and has PP loses all of it, picked by
    /// `DungeonRandInt(n)`.
    fn pp_trap(&mut self, slot: Slot) {
        let Some(info) = self.info_of(slot) else {
            return;
        };
        let candidates: Vec<usize> = info
            .moves
            .iter()
            .enumerate()
            .filter(|(_, m)| m.flags & MoveSlot::HOLDS_MOVE != 0 && m.pp != 0)
            .map(|(i, _)| i)
            .collect();
        let Some(n) = i32::try_from(candidates.len()).ok().filter(|&n| n > 0) else {
            return;
        };
        let pick = usize::try_from(self.rng.int(n)).unwrap_or(0);
        if let (Some(&i), Some(info)) = (candidates.get(pick), self.info_mut(slot)) {
            info.moves[i].pp = 0;
        }
    }

    /// Ids `0x10` and `0x13`: `DealDamageToEntity_Async` as the HP loss.
    fn trap_damage(&mut self, slot: Slot, damage: i16) {
        if let Some(info) = self.info_mut(slot) {
            info.hp = info.hp.saturating_sub(damage.max(0)).max(0);
        }
    }
}

/// Byte 1 bit 0 of a move slot: sealed.
const MOVE_SEALED: u8 = 0x01;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::tests::battle_with;
    use crate::combat::tests::move_of;
    use crate::floor::TERRAIN_FLOOR;
    use crate::items::Item;
    use crate::state::GameState;

    /// A floor with the leader at (5, 5), a wild monster at (9, 9), and an ally (slot 1) at
    /// (7, 7), all on floor tiles.
    fn setup() -> GameState {
        let mut g = battle_with(&move_of(0x9A, 40, 1, [100; 3], 0));
        let d = g.dungeon_mut().unwrap();
        for y in 1..12 {
            for x in 1..12 {
                d.floor.tile_mut(x, y).unwrap().terrain = TERRAIN_FLOOR;
            }
        }
        d.wild.truncate(1);
        let mut ally = d.team[0].clone();
        ally.info.is_team_leader = false;
        ally.pos = (7, 7);
        d.team.push(ally);
        d.team[0].pos = (5, 5);
        d.wild[0].pos = (9, 9);
        // The first avoid roll is 50 or more, so a trap fires unless a test says otherwise.
        d.rng = DungeonRng::new(quiet_seed());
        g
    }

    /// A seed whose first `DungeonRandInt(100)` is not under the avoid threshold.
    fn quiet_seed() -> u32 {
        (0..10_000)
            .find(|&s| DungeonRng::new(s).int(100) >= AVOID_UNDER)
            .unwrap()
    }

    /// `rng` after the avoid roll, as a model of the draws that follow it.
    fn after_roll(rng: DungeonRng) -> DungeonRng {
        let mut m = rng;
        m.int(AVOID_BOUND);
        m
    }

    fn lay(g: &mut GameState, id: u8, pos: (i16, i16), by: u8, seen: bool) {
        g.dungeon_mut()
            .unwrap()
            .traps
            .list
            .push(Trap { id, pos, by, seen });
    }

    fn d(g: &mut GameState) -> &mut Dungeon {
        g.dungeon_mut().unwrap()
    }

    /// How many draws `act` makes on the floor generator, by replaying single steps.
    fn counted(g: &mut GameState, act: impl FnOnce(&mut Dungeon)) -> u32 {
        let before = d(g).rng;
        act(d(g));
        let after = d(g).rng.state();
        let mut probe = before;
        let mut n = 0;
        while probe.state() != after && n < 64 {
            probe.next_u16();
            n += 1;
        }
        assert!(n < 64, "more than 64 draws");
        n
    }

    #[test]
    fn placement_reads_the_marks_and_draws_one_roll_per_random_trap() {
        let mut g = setup();
        let tables = TrapTables {
            weights: {
                let mut w = vec![0; TRAP_IDS];
                w[0xB] = 10_000;
                w
            },
            ..TrapTables::default()
        };
        let floor = &mut d(&mut g).floor;
        for (x, y, m) in [
            (3, 2, SPAWN_TRAP),
            (8, 2, SPAWN_TRAP | SPAWN_WARP),
            (2, 4, SPAWN_TRAP),
        ] {
            floor.tile_mut(x, y).unwrap().spawn_or_visibility = m;
        }
        let floor = d(&mut g).floor.clone();
        let mut rng = DungeonRng::new(99);
        let start = rng;
        let list = place_traps(&floor, &tables, &mut rng);
        // Row by row: y = 2 (x = 3, then the warp tile at x = 8), then y = 4.
        let ids: Vec<(u8, (i16, i16))> = list.iter().map(|t| (t.id, t.pos)).collect();
        assert_eq!(ids, [(0xB, (3, 2)), (id::WARP, (8, 2)), (0xB, (2, 4))]);
        // Two rolls: the warp tile draws nothing.
        let mut model = start;
        model.int(ROLL);
        model.int(ROLL);
        assert_eq!(rng.state(), model.state());
        assert!(list.iter().all(|t| t.by == by::NATURAL && !t.seen));
    }

    #[test]
    fn the_id_roll_is_cumulative_skips_zero_weights_and_falls_back() {
        let mut weights = vec![0; TRAP_IDS];
        weights[3] = 3000;
        weights[0x11] = 10_000;
        let tables = TrapTables {
            weights,
            ..TrapTables::default()
        };
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0..200 {
            let mut rng = DungeonRng::new(seed);
            let mut probe = rng;
            let roll = probe.int(ROLL);
            let picked = pick_id(&tables, &mut rng);
            assert_eq!(picked, if roll <= 3000 { 3 } else { 0x11 });
            seen.insert(picked);
        }
        assert_eq!(seen.len(), 2);
        // No weight reaches the roll: the fallback.
        let low = TrapTables {
            weights: vec![1; TRAP_IDS],
            ..TrapTables::default()
        };
        let mut rng = DungeonRng::new(5);
        let mut probe = rng;
        if probe.int(ROLL) > 1 {
            assert_eq!(pick_id(&low, &mut rng), FALLBACK_ID);
        }
    }

    #[test]
    fn a_wonder_tile_is_placed_seen_and_laid_by_a_wild_monster() {
        let mut g = setup();
        let mut weights = vec![0; TRAP_IDS];
        weights[0x11] = 10_000;
        let tables = TrapTables {
            weights,
            ..TrapTables::default()
        };
        d(&mut g).floor.tile_mut(4, 4).unwrap().spawn_or_visibility = SPAWN_TRAP;
        let floor = d(&mut g).floor.clone();
        let list = place_traps(&floor, &tables, &mut DungeonRng::new(1));
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].id, list[0].by, list[0].seen),
            (id::WONDER, by::WILD, true)
        );
    }

    #[test]
    fn no_tables_place_no_trap_and_draw_nothing() {
        let mut g = setup();
        d(&mut g).floor.tile_mut(4, 4).unwrap().spawn_or_visibility = SPAWN_TRAP;
        let floor = d(&mut g).floor.clone();
        let mut rng = DungeonRng::new(1);
        let state = rng.state();
        assert!(place_traps(&floor, &TrapTables::default(), &mut rng).is_empty());
        assert_eq!(rng.state(), state);
    }

    #[test]
    fn a_floor_entered_with_tables_places_its_marked_traps() {
        let mut g = setup();
        let mut weights = vec![0; TRAP_IDS];
        weights[0xF] = 10_000;
        let tables = TrapTables {
            weights,
            ..TrapTables::default()
        };
        let mut floor = d(&mut g).floor.clone();
        floor.tile_mut(6, 6).unwrap().spawn_or_visibility = SPAWN_TRAP;
        let team = d(&mut g).team.clone();
        let mut state = GameState::new(7).with_trap_tables(tables);
        state.enter_dungeon(floor, team, 0, &[]).unwrap();
        let dungeon = state.dungeon().unwrap();
        assert_eq!(dungeon.traps().len(), 1);
        assert_eq!(dungeon.trap_at((6, 6)).map(|t| t.id), Some(id::PP));
        // The marks were cleared with the floor reset, and the trap stays.
        let snap = GameState::restore_with(&state.snapshot(), &state.resume()).unwrap();
        assert_eq!(snap.dungeon().unwrap().traps(), dungeon.traps());
    }

    #[test]
    fn who_springs_what_follows_the_side_table() {
        // Rows: (by, seen) -> leader, partner, wild.
        let rows = [
            (by::NATURAL, false, [true, false, false]),
            (by::NATURAL, true, [true, true, false]),
            (by::TEAM, false, [false, false, true]),
            (by::TEAM, true, [false, false, true]),
            (by::WILD, false, [true, true, false]),
            (by::WILD, true, [true, true, false]),
        ];
        for (b, seen, want) in rows {
            let got = [Slot::Team(0), Slot::Team(1), Slot::Wild(0)].map(|s| springs_on(s, b, seen));
            assert_eq!(got, want, "by {b} seen {seen}");
        }
    }

    #[test]
    fn the_leader_springs_an_unseen_natural_trap_and_sets_it_seen_with_one_draw() {
        let mut g = setup();
        lay(&mut g, id::DAMAGE, (5, 5), by::NATURAL, false);
        d(&mut g).traps.tables.damage = 7;
        let hp = d(&mut g).team[0].info.hp;
        let n = counted(&mut g, |dd| {
            assert_eq!(dd.step_on_trap(Slot::Team(0)), Some(id::DAMAGE));
        });
        assert_eq!(n, 1, "the avoid roll");
        assert_eq!(d(&mut g).team[0].info.hp, hp - 7);
        assert!(d(&mut g).trap_at((5, 5)).unwrap().seen);
    }

    #[test]
    fn a_trap_laid_by_the_team_does_not_spring_on_the_leader_or_a_partner() {
        let mut g = setup();
        lay(&mut g, id::DAMAGE, (5, 5), by::TEAM, true);
        lay(&mut g, id::DAMAGE, (7, 7), by::TEAM, true);
        d(&mut g).traps.tables.damage = 7;
        assert_eq!(d(&mut g).step_on_trap(Slot::Team(0)), None);
        assert_eq!(d(&mut g).step_on_trap(Slot::Team(1)), None);
        let l = &d(&mut g).team[0].info;
        assert_eq!(l.hp, l.max_hp);
    }

    #[test]
    fn a_partner_springs_a_natural_trap_only_once_it_is_seen() {
        let mut g = setup();
        lay(&mut g, id::DAMAGE, (7, 7), by::NATURAL, false);
        d(&mut g).traps.tables.damage = 3;
        assert_eq!(d(&mut g).step_on_trap(Slot::Team(1)), None);
        d(&mut g).traps.list[0].seen = true;
        let hp = d(&mut g).team[1].info.hp;
        assert_eq!(d(&mut g).step_on_trap(Slot::Team(1)), Some(id::DAMAGE));
        assert_eq!(d(&mut g).team[1].info.hp, hp - 3);
    }

    #[test]
    fn a_wild_monster_springs_a_team_trap_after_one_avoid_roll() {
        let mut g = setup();
        d(&mut g).rng = DungeonRng::new(7);
        lay(&mut g, id::SPIKE, (9, 9), by::TEAM, false);
        d(&mut g).traps.tables.spike_damage = 10;
        let mut model = d(&mut g).rng;
        let roll = model.int(100);
        let hp = d(&mut g).wild[0].info.hp;
        let n = counted(&mut g, |dd| {
            dd.step_on_trap(Slot::Wild(0));
        });
        assert_eq!(n, 1, "one DungeonRandInt(100)");
        if roll < AVOID_UNDER {
            assert_eq!(d(&mut g).wild[0].info.hp, hp);
            assert!(
                d(&mut g).trap_at((9, 9)).unwrap().seen,
                "an avoided trap is seen too"
            );
        } else {
            assert_eq!(d(&mut g).wild[0].info.hp, hp - 10);
        }
    }

    #[test]
    fn the_avoid_roll_is_drawn_for_a_seen_trap_but_only_counts_for_an_unseen_one() {
        // Find a seed whose first roll is under 15, then check seen and unseen traps.
        let seed = (0..10_000)
            .find(|&s| DungeonRng::new(s).int(100) < AVOID_UNDER)
            .unwrap();
        for (seen, hurt) in [(false, false), (true, true)] {
            let mut g = setup();
            d(&mut g).rng = DungeonRng::new(seed);
            lay(&mut g, id::SPIKE, (9, 9), by::TEAM, seen);
            d(&mut g).traps.tables.spike_damage = 10;
            let hp = d(&mut g).wild[0].info.hp;
            let fired = d(&mut g).step_on_trap(Slot::Wild(0));
            assert_eq!(fired.is_some(), hurt);
            assert_eq!(
                d(&mut g).rng.state(),
                after_roll(DungeonRng::new(seed)).state()
            );
            assert_eq!(d(&mut g).wild[0].info.hp < hp, hurt);
        }
    }

    #[test]
    fn the_wonder_tile_skips_the_avoid_roll() {
        let seed = (0..10_000)
            .find(|&s| DungeonRng::new(s).int(100) < AVOID_UNDER)
            .unwrap();
        let mut g = setup();
        d(&mut g).rng = DungeonRng::new(seed);
        // Laid by the team so a wild monster springs it; the wonder id never rolls.
        lay(&mut g, id::WONDER, (9, 9), by::TEAM, false);
        let state = d(&mut g).rng.state();
        assert_eq!(d(&mut g).step_on_trap(Slot::Wild(0)), Some(id::WONDER));
        assert_eq!(d(&mut g).rng.state(), state);
    }

    #[test]
    fn a_trap_scarf_avoids_after_the_avoid_roll_is_drawn() {
        let mut g = setup();
        d(&mut g).items.held[0] = Item::new(TRAP_SCARF, 1);
        lay(&mut g, id::DAMAGE, (5, 5), by::NATURAL, false);
        d(&mut g).traps.tables.damage = 7;
        let model = after_roll(d(&mut g).rng);
        assert_eq!(d(&mut g).step_on_trap(Slot::Team(0)), None);
        assert_eq!(d(&mut g).rng.state(), model.state(), "the roll comes first");
        assert!(d(&mut g).trap_at((5, 5)).unwrap().seen);
        let l = &d(&mut g).team[0].info;
        assert_eq!(l.hp, l.max_hp);
    }

    #[test]
    fn no_trap_underfoot_does_nothing() {
        let mut g = setup();
        assert_eq!(d(&mut g).step_on_trap(Slot::Team(0)), None);
    }

    #[test]
    fn the_sticky_trap_picks_one_bag_item_with_one_draw() {
        let mut g = setup();
        d(&mut g).items.bag.slots[0] = Item::new(1, 1);
        d(&mut g).items.bag.slots[1] = Item {
            flags: crate::items::FLAG_EXISTS | FLAG_STICKY,
            qty: 1,
            id: 2,
        };
        d(&mut g).items.bag.slots[2] = Item::new(3, 1);
        lay(&mut g, id::STICKY, (5, 5), by::NATURAL, false);
        // Two candidates (slots 0 and 2).
        let mut model = after_roll(d(&mut g).rng);
        let pick = model.int(2);
        let n = counted(&mut g, |dd| {
            dd.step_on_trap(Slot::Team(0));
        });
        assert_eq!(n, 2, "avoid roll and the pick");
        let slots = d(&mut g).items.bag.slots;
        let target = if pick == 0 { 0 } else { 2 };
        assert!(slots[target].sticky());
        assert!(slots[1].sticky());
        assert_eq!(slots.iter().filter(|s| s.sticky()).count(), 2);
    }

    #[test]
    fn the_sticky_trap_with_no_candidate_draws_nothing() {
        let mut g = setup();
        d(&mut g).items.bag.slots = [Item::default(); crate::items::BAG_SLOTS];
        lay(&mut g, id::STICKY, (5, 5), by::NATURAL, false);
        let n = counted(&mut g, |dd| {
            dd.step_on_trap(Slot::Team(0));
        });
        assert_eq!(n, 1, "the avoid roll only");
    }

    fn moves_of(d: &mut Dungeon, n: usize, pp: u8) {
        for (i, m) in d.team[0].info.moves.iter_mut().enumerate() {
            *m = if i < n {
                MoveSlot {
                    flags: MoveSlot::HOLDS_MOVE,
                    flags2: 0,
                    id: 1,
                    pp,
                    ginseng: 0,
                }
            } else {
                MoveSlot::default()
            };
        }
    }

    #[test]
    fn the_seal_trap_seals_one_more_slot_per_firing_with_one_draw() {
        let mut g = setup();
        moves_of(d(&mut g), 3, 5);
        lay(&mut g, id::SEAL, (5, 5), by::NATURAL, false);
        for expected in [1, 2, 3] {
            let n = counted(&mut g, |dd| {
                dd.step_on_trap(Slot::Team(0));
            });
            // The first firing draws the roll, the later ones too (seen traps still roll).
            assert_eq!(n, 2);
            let sealed = d(&mut g).team[0]
                .info
                .moves
                .iter()
                .filter(|m| m.flags2 & MOVE_SEALED != 0)
                .count();
            assert_eq!(sealed, expected);
        }
        // All sealed: no candidate, only the avoid roll.
        let n = counted(&mut g, |dd| {
            dd.step_on_trap(Slot::Team(0));
        });
        assert_eq!(n, 1);
    }

    #[test]
    fn the_seal_trap_picks_the_slot_the_roll_names() {
        let mut g = setup();
        moves_of(d(&mut g), 4, 5);
        d(&mut g).team[0].info.moves[0].flags2 = MOVE_SEALED;
        lay(&mut g, id::SEAL, (5, 5), by::NATURAL, false);
        let mut model = after_roll(d(&mut g).rng);
        let pick = usize::try_from(model.int(3)).unwrap();
        d(&mut g).step_on_trap(Slot::Team(0));
        let sealed: Vec<usize> = (0..4)
            .filter(|&i| d(&mut g).team[0].info.moves[i].flags2 & MOVE_SEALED != 0)
            .collect();
        assert_eq!(sealed, [0, 1 + pick]);
    }

    #[test]
    fn the_pp_trap_empties_one_move_with_pp_and_skips_empty_ones() {
        let mut g = setup();
        moves_of(d(&mut g), 3, 5);
        d(&mut g).team[0].info.moves[0].pp = 0;
        lay(&mut g, id::PP, (5, 5), by::NATURAL, false);
        let mut model = after_roll(d(&mut g).rng);
        let pick = usize::try_from(model.int(2)).unwrap();
        let n = counted(&mut g, |dd| {
            dd.step_on_trap(Slot::Team(0));
        });
        assert_eq!(n, 2, "avoid roll and the pick");
        let pp: Vec<u8> = d(&mut g).team[0].info.moves.iter().map(|m| m.pp).collect();
        let mut want = [0, 5, 5, 0];
        want[1 + pick] = 0;
        assert_eq!(pp, want);
        // No move with PP left: only the avoid roll.
        d(&mut g).step_on_trap(Slot::Team(0));
        let n = counted(&mut g, |dd| {
            dd.step_on_trap(Slot::Team(0));
        });
        assert_eq!(n, 1);
    }

    #[test]
    fn the_damage_and_spike_traps_use_their_own_numbers_and_draw_only_the_roll() {
        for (trap, damage, spike) in [(id::DAMAGE, 9, 2), (id::SPIKE, 2, 9)] {
            let mut g = setup();
            d(&mut g).traps.tables.damage = damage;
            d(&mut g).traps.tables.spike_damage = spike;
            lay(&mut g, trap, (5, 5), by::NATURAL, false);
            let hp = d(&mut g).team[0].info.hp;
            let n = counted(&mut g, |dd| {
                dd.step_on_trap(Slot::Team(0));
            });
            assert_eq!(n, 1);
            assert_eq!(d(&mut g).team[0].info.hp, hp - 9);
        }
    }

    #[test]
    fn trap_damage_stops_at_0_hp() {
        let mut g = setup();
        d(&mut g).traps.tables.spike_damage = 500;
        lay(&mut g, id::SPIKE, (5, 5), by::NATURAL, false);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert_eq!(d(&mut g).team[0].info.hp, 0);
    }

    #[test]
    fn an_undecoded_id_marks_the_trap_seen_and_changes_nothing_else() {
        for trap in 0x14..=0x1A {
            let mut g = setup();
            d(&mut g).traps.tables.damage = 9;
            lay(&mut g, trap, (5, 5), by::WILD, false);
            let before = d(&mut g).team[0].clone();
            let bag = d(&mut g).items.bag;
            let n = counted(&mut g, |dd| {
                assert_eq!(dd.step_on_trap(Slot::Team(0)), Some(trap));
            });
            assert_eq!(n, u32::from(trap != id::WONDER), "id {trap:#x}");
            assert_eq!(d(&mut g).team[0], before, "id {trap:#x}");
            assert_eq!(d(&mut g).items.bag, bag);
            assert!(d(&mut g).trap_at((5, 5)).unwrap().seen);
            assert_eq!(d(&mut g).traps().len(), 1, "no trap is consumed");
        }
    }

    #[test]
    fn a_leader_step_springs_the_trap_underfoot() {
        use crate::command::{Command, Direction};
        let mut g = setup();
        lay(&mut g, id::DAMAGE, (5, 6), by::NATURAL, false);
        d(&mut g).traps.tables.damage = 4;
        d(&mut g).wild.clear();
        let hp = d(&mut g).team[0].info.hp;
        g.step(Command::Move(Direction::Down));
        assert_eq!(d(&mut g).team[0].pos, (5, 6));
        assert_eq!(d(&mut g).team[0].info.hp, hp - 4);
        assert!(d(&mut g).trap_at((5, 6)).unwrap().seen);
    }

    #[test]
    fn remaining_traps_apply_effects_and_consume_when_needed() {
        // TRIP drops held item; NOSTICK_CAP protects Sticky Trap.
        let mut g = setup();
        d(&mut g).items.held[0] = Item::new(0x10, 1);
        lay(&mut g, id::TRIP, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert!(!d(&mut g).items.held[0].exists());
        assert_eq!(d(&mut g).items.floor.iter().flatten().count(), 1);

        let mut g = setup();
        d(&mut g).items.held[0] = Item::new(NOSTICK_CAP, 1);
        d(&mut g).items.bag.slots[0] = Item::new(0x20, 1);
        lay(&mut g, id::STICKY, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert!(!d(&mut g).items.bag.slots[0].sticky());

        // GRIMY converts a food-category bag item to 0x54.
        let mut g = setup();
        let mut cats = vec![0; 256];
        cats[0x52] = 2;
        d(&mut g).items.tables.categories = cats;
        d(&mut g).items.bag.slots[0] = Item::new(0x52, 1);
        lay(&mut g, id::GRIMY, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert_eq!(d(&mut g).items.bag.slots[0].id, 0x54);

        // MUD drops one offensive or defensive stage; WONDER restores lowered stages.
        let mut g = setup();
        lay(&mut g, id::MUD, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        let l = &d(&mut g).team[0].info;
        assert!(l.offensive_stages.contains(&9) || l.defensive_stages.contains(&9));
        d(&mut g).team[0].info.accuracy_stage = 6;
        lay(&mut g, id::WONDER, (6, 6), by::WILD, true);
        d(&mut g).team[0].pos = (6, 6);
        d(&mut g).step_on_trap(Slot::Team(0));
        let l = &d(&mut g).team[0].info;
        assert_eq!(l.offensive_stages, [10, 10]);
        assert_eq!(l.defensive_stages, [10, 10]);
        assert_eq!(l.accuracy_stage, 10);

        // SPIN (+ Persim Band), SLUMBER, SLOW, POISON (+ Pecha Scarf).
        let mut g = setup();
        d(&mut g).items.held[0] = Item::new(PERSIM_BAND, 1);
        lay(&mut g, id::SPIN, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert!(!d(&mut g).team[0].info.is_confused());
        d(&mut g).items.held[0] = Item::default();
        d(&mut g).step_on_trap(Slot::Team(0));
        assert!(d(&mut g).team[0].info.is_confused());

        let mut g = setup();
        lay(&mut g, id::SLUMBER, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert!(d(&mut g).team[0].info.is_asleep());

        let mut g = setup();
        lay(&mut g, id::SLOW, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert!(d(&mut g).team[0].info.speed_down.iter().any(|&c| c > 0));

        let mut g = setup();
        d(&mut g).items.held[0] = Item::new(PECHA_SCARF, 1);
        lay(&mut g, id::POISON, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert_ne!(d(&mut g).team[0].info.status.burn_class, status::POISON);
        d(&mut g).items.held[0] = Item::default();
        d(&mut g).step_on_trap(Slot::Team(0));
        assert_eq!(d(&mut g).team[0].info.status.burn_class, status::POISON);

        // EXPLOSION breaks walls, hurts nearby monsters, and is consumed; SUMMON & POKEMON consume.
        let mut g = setup();
        d(&mut g).floor.tile_mut(4, 5).unwrap().terrain = 0;
        lay(&mut g, id::EXPLOSION, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert_eq!(d(&mut g).team[0].info.hp, 60);
        assert_eq!(
            d(&mut g).floor.tile(4, 5).unwrap().terrain & TERRAIN_TYPE_MASK,
            TERRAIN_FLOOR
        );
        assert!(d(&mut g).traps().is_empty());

        let mut g = setup();
        d(&mut g).wild.clear();
        lay(&mut g, id::SUMMON, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert!(!d(&mut g).wild.is_empty());
        assert!(d(&mut g).traps().is_empty());

        let mut g = setup();
        d(&mut g).wild.clear();
        d(&mut g).items.spawn_on((6, 5), Item::new(0x37, 1), false);
        lay(&mut g, id::MONSTER, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert_eq!(d(&mut g).wild.len(), 1);
        assert_eq!(d(&mut g).wild[0].pos, (6, 5));
        assert_eq!(d(&mut g).items.floor.iter().flatten().count(), 0);
        assert!(d(&mut g).traps().is_empty());

        // PITFALL queues next floor and consumes trap; WARP & GUST move leader.
        let mut g = setup();
        lay(&mut g, id::PITFALL, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert!(d(&mut g).stairs_pending());
        assert!(d(&mut g).traps().is_empty());

        let mut g = setup();
        lay(&mut g, id::GUST, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert_ne!(d(&mut g).team[0].pos, (5, 5));

        let mut g = setup();
        lay(&mut g, id::WARP, (5, 5), by::WILD, true);
        d(&mut g).step_on_trap(Slot::Team(0));
        assert_ne!(d(&mut g).team[0].pos, (5, 5));

        // Per-floor trap weights override default weights.
        let tables = TrapTables {
            weights: vec![10_000; TRAP_IDS],
            floor_weights: vec![vec![], {
                let mut w = vec![0; TRAP_IDS];
                w[id::WARP as usize] = 10_000;
                w
            }],
            ..TrapTables::default()
        };
        assert_eq!(tables.weights_for_floor(1), tables.weights.as_slice());
        assert_eq!(tables.weights_for_floor(2)[id::WARP as usize], 10_000);
    }
}
