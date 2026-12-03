//! Simulation state of one run, and the one entry point that changes it.
//!
//! The state holds every random generator the sim owns (the global one, the floor-seed
//! preseed generator and the current floor's generator), the floor map, and the monsters.
//! Monsters live in two `Vec`s, the team and the wild monsters, in game slot order, so
//! nothing depends on hash order. Field names and offsets follow `docs/re/structs.md`
//! (the entity and entity-info tables, and the dungeon struct). Fields the notes do not
//! record are left out, not guessed: the item and trap entities, the statuses of
//! a monster, the weather and the floor properties. The turn-loop state is the fractional-turn
//! counter, the leader's speed stage and its pending end-of-turns ([`crate::turn`]). The `turn`
//! counter is the sim's own, not a game field.
//!
//! [`GameState::step`] is the only way a command changes the state. Integer math only.

use serde::{Deserialize, Serialize};

use rescue_data::dungeon::{FLOOR_PROPERTIES, MapParam, MonsterSpawn};
use rescue_data::moves::{Learnset, Move};
use rescue_data::species::{LevelData, Species};

use crate::ai::{AiSnapshot, AiState};
use crate::combat::CombatData;
use crate::command::{Blocked, Command, Direction, Outcome};
use crate::floor::{self, Floor, HEIGHT, Room, Tile, WIDTH};
use crate::floor_gen::{GenState, PortedSteps, UNSET, generate_floor, properties_from_record};
use crate::items::{
    BAG_SLOTS, Bag, FLOOR_ITEM_SLOTS, FloorItem, Item, ItemState, ItemTables, ItemsSnapshot,
    SwapSource, spawn_floor_items_for_floor,
};
use crate::missions::{JobRecord, MissionType};
use crate::progression::Progression;
use crate::rng::{DungeonPreseed, DungeonRng, GlobalRng};
use crate::shop::{ShopSnapshot, ShopState};
use crate::status::{self, Status};
use crate::story::StoryState;
use crate::targeting::Slot;
use crate::throw::{ThrowParams, ThrowResult, ThrowSource};
use crate::traps::{Trap, TrapState, TrapTables, place_traps_for_floor};
use crate::turn::{FRACTIONAL_TURNS, MAX_SPEED_STAGE, WeatherState};

/// Team slots: `teamPokemon[4]` (`+0x11314`).
pub const TEAM_SLOTS: usize = 4;
/// Wild slots: `wildPokemon[16]` (`+0x11324`).
pub const WILD_SLOTS: usize = 16;
/// The monster-house room of a floor with none (`+0x34AC`; the name is a red-hypothesis).
pub const NO_MONSTER_HOUSE: u8 = 0xFF;

/// Why a state could not be built or restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateError {
    /// More team members than [`TEAM_SLOTS`].
    TeamTooLarge(usize),
    /// More wild monsters than [`WILD_SLOTS`].
    WildTooLarge(usize),
    /// A snapshot's tile list is not `WIDTH * HEIGHT` tiles long.
    BadTileCount(usize),
    /// A snapshot records more floors than [`MAX_RESTORED_FLOORS`] to replay.
    TooManyFloors(u32),
    /// A resume lists more floor item slots than [`FLOOR_ITEM_SLOTS`].
    BadItemCount(usize),
    /// A resume's AI part does not fit the restored team and wild list: `field` holds the
    /// offending `index` (or length) against the bound `len`.
    BadAiState {
        field: &'static str,
        index: usize,
        len: usize,
    },
}

/// The generator steps the game takes between a floor's seed and `GenerateFloor`'s entry
/// (`docs/re/rng.md`, "Per-floor seed"): 1 draw in `RunDungeon_Async` and 9 in the spawn list
/// `0217AA14`. The 9 are not ported, so the count is fixed; the trace harness uses the same 10.
// shortcut: the 10 draws are counted, not modelled; the spawn-list draws (9 on floors 1 to 3)
// need their own port before a floor's layout matches a retail floor past the first.
pub const FLOOR_ENTRY_STEPS: u32 = 10;

/// One floor's properties record as `mapparam` stores it (`FLOOR_PROPERTIES` bytes). Raw bytes
/// keep the state serializable; [`properties_from_record`] reads the fields.
pub type FloorRecord = [u8; FLOOR_PROPERTIES];

/// Resolves `dungeon` into its `(mapparam group index, optional floor cap)`. Dojo mazes
/// (`0x4B..=0x61`) read group `0x34` and cap at 5 entries (placeholder 0 + 4 floors).
const fn mapparam_group(dungeon: u8) -> (usize, Option<usize>) {
    match dungeon {
        0x4B..=0x61 => (0x34, Some(5)),
        _ => (dungeon as usize, None),
    }
}

/// The floor records of dungeon `dungeon` in `map`, indexed by the floor number the game uses
/// (the `mapparam` floor index). Entry 0 is the placeholder Red keeps there, so the length is
/// the floor count the loop compares against (`docs/re/turns.md`, "Floor loop exit").
#[must_use]
pub fn floor_records(map: &MapParam, dungeon: u8) -> Option<Vec<FloorRecord>> {
    let (group, cap) = mapparam_group(dungeon);
    let entries = map.dungeons.get(group)?;
    let count = cap.map_or(entries.len(), |c| entries.len().min(c));
    entries[..count]
        .iter()
        .map(|entry| {
            map.floor_properties
                .get(usize::from(entry.properties))
                .copied()
        })
        .collect()
}

/// The per-floor monster spawn lists of dungeon `dungeon` in `map`, aligned with [`floor_records`].
#[must_use]
pub fn dungeon_spawns(map: &MapParam, dungeon: u8) -> Option<Vec<Vec<MonsterSpawn>>> {
    let (group, cap) = mapparam_group(dungeon);
    let entries = map.dungeons.get(group)?;
    let count = cap.map_or(entries.len(), |c| entries.len().min(c));
    Some(
        entries[..count]
            .iter()
            .map(|entry| {
                map.monster_spawns
                    .get(usize::from(entry.monsters))
                    .cloned()
                    .unwrap_or_default()
            })
            .collect(),
    )
}

/// Pre-extracted ROM species data needed to spawn wild monsters with real stats, learnsets,
/// types, abilities, regeneration speed, and movement speed in `crates/sim`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WildSpeciesSpec {
    pub base_hp: u16,
    pub base_attack: [u16; 2],
    pub base_defense: [u16; 2],
    pub types: [u8; 2],
    pub abilities: [u8; 2],
    pub movement_speed: i32,
    pub regen_speed: u8,
    /// `(move_id, required_level, base_pp)` pairs in level-up stream order.
    pub learnset: Vec<(u16, u8, u8)>,
    /// `(hp, atk, spa, def, spd)` per-level stat gains from `LevelData`.
    #[serde(default)]
    pub level_gains: Vec<(u16, u8, u8, u8, u8)>,
}

impl WildSpeciesSpec {
    /// Builds a [`WildSpeciesSpec`] from `rescue-data` species, learnset, move, and level records.
    #[must_use]
    pub fn from_data(
        species: &Species,
        learnset: Option<&Learnset>,
        moves: &[Move],
        levels: &[LevelData],
    ) -> Self {
        let learnset = learnset
            .map(|ls| {
                ls.level_up
                    .iter()
                    .map(|&(id, lvl)| {
                        let pp = moves.get(usize::from(id)).map_or(10, |m| m.base_pp);
                        (id, lvl, pp)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let level_gains = levels
            .iter()
            .map(|l| (l.hp, l.attack[0], l.attack[1], l.defense[0], l.defense[1]))
            .collect();
        Self {
            base_hp: species.base_hp,
            base_attack: species.base_attack,
            base_defense: species.base_defense,
            types: species.types,
            abilities: species.abilities,
            movement_speed: species.movement_speed,
            regen_speed: species.regen_speed,
            learnset,
            level_gains,
        }
    }
}

/// Picks a spawn entry from `spawns` via `RandInt(10_000)` (`021388D4`).
pub(crate) fn pick_weighted_spawn(
    spawns: &[MonsterSpawn],
    rng: &mut DungeonRng,
) -> Option<(u16, u8)> {
    let roll = rng.int(10_000);
    let mut weighted = spawns.iter().filter(|s| s.weights[0] != 0);
    let first = weighted.next()?;
    let picked = if roll <= i32::from(first.weights[0]) {
        first
    } else {
        weighted
            .find(|s| roll <= i32::from(s.weights[0]))
            .unwrap_or(first)
    };
    Some((picked.species, picked.level.max(1)))
}

/// The wild monsters of a floor being entered (`enter_dungeon`): one on each enemy spawn mark.
fn wild_monsters(
    floor: &Floor,
    spawns: &[MonsterSpawn],
    catalog: &[WildSpeciesSpec],
) -> Vec<Monster> {
    let Some(&spawn) = spawns.first() else {
        return Vec::new();
    };
    floor::enemy_spawn_spots(floor)
        .into_iter()
        .take(WILD_SLOTS)
        .map(|pos| wild_monster_from_catalog(spawn.species, spawn.level, pos, catalog))
        .collect()
}

/// One wild monster of `species` at `pos`: uses `catalog` when present (`base_hp > 0`), else
/// falls back to the stand-in stats in [`wild_monster`].
pub(crate) fn wild_monster_from_catalog(
    species: u16,
    level: u8,
    pos: (i16, i16),
    catalog: &[WildSpeciesSpec],
) -> Monster {
    let Some(spec) = catalog.get(usize::from(species)).filter(|s| s.base_hp > 0) else {
        return wild_monster(species, level, pos);
    };
    let mut hp = i32::from(spec.base_hp);
    let mut atk0 = i32::from(spec.base_attack[0]);
    let mut atk1 = i32::from(spec.base_attack[1]);
    let mut def0 = i32::from(spec.base_defense[0]);
    let mut def1 = i32::from(spec.base_defense[1]);
    for &(ghp, ga0, ga1, gd0, gd1) in spec.level_gains.iter().take(usize::from(level)).skip(1) {
        hp += i32::from(ghp);
        atk0 += i32::from(ga0);
        atk1 += i32::from(ga1);
        def0 += i32::from(gd0);
        def1 += i32::from(gd1);
    }
    let hp = i16::try_from(hp.clamp(1, 999)).unwrap_or(999);
    let clamp_u8 = |v: i32| u8::try_from(v.clamp(1, 255)).unwrap_or(255);
    let eligible: Vec<(u16, u8)> = spec
        .learnset
        .iter()
        .filter(|&&(_, req, _)| req <= level)
        .map(|&(id, _, pp)| (id, pp))
        .collect();
    let start = eligible.len().saturating_sub(4);
    let mut moves = [MoveSlot::default(); 4];
    for (slot, &(id, pp)) in eligible[start..].iter().enumerate() {
        moves[slot] = MoveSlot {
            flags: MoveSlot::HOLDS_MOVE,
            flags2: 0,
            id,
            pp,
            ginseng: 0,
        };
    }
    let mut monster = wild_monster(species, level, pos);
    monster.info.hp = hp;
    monster.info.max_hp = hp;
    monster.info.attack = [clamp_u8(atk0), clamp_u8(atk1)];
    monster.info.defence = [clamp_u8(def0), clamp_u8(def1)];
    monster.info.types = spec.types;
    monster.info.abilities = spec.abilities;
    monster.info.regen_speed = spec.regen_speed;
    monster.info.moves = moves;
    monster
}

/// One wild monster of `species` at `pos`, with the stand-in stats (see [`wild_monsters`]). Also
/// what the per-turn spawn creates (`crate::turn`).
pub(crate) fn wild_monster(species: u16, level: u8, pos: (i16, i16)) -> Monster {
    Monster {
        pos,
        visible: true,
        info: EntityInfo {
            species,
            apparent_species: species,
            not_team_member: true,
            is_team_leader: false,
            level,
            iq: 0,
            hp: 50,
            max_hp: 50,
            attack: [10, 10],
            defence: [5, 5],
            offensive_stages: [10, 10],
            defensive_stages: [10, 10],
            accuracy_stage: 10,
            evasion_stage: 10,
            types: [0, 0],
            abilities: [0, 0],
            moves: [MoveSlot::default(); 4],
            speed_up: [0; 5],
            speed_down: [0; 5],
            direction: 0,
            belly: 0,
            belly_empty: false,
            regen_acc: 0,
            status: Default::default(),
            regen_speed: 0,
            exp: 0,
            exp_gained: 0,
            iq_skills: 0,
            bide_move_slot: 0,
            exposed: false,
        },
    }
}

/// The most floors a snapshot may record. Restoring the preseed generator replays one step
/// per floor, so the bound keeps a crafted snapshot from running long.
pub const MAX_RESTORED_FLOORS: u32 = 1 << 16;

/// The entity-info fields the notes record (`docs/re/structs.md`, "Entity info"). The
/// offset is the Blue offset from `entity + 0x70`. Left out: the held item, the skill bits, the
/// AI target, the decoy and curse state and every status but the nine of the first dungeon (see
/// [`crate::status`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityInfo {
    /// `+0x02`: species id.
    pub species: u16,
    /// `+0x04`: apparent species.
    pub apparent_species: u16,
    /// `+0x06`: non-zero for a monster that is not a team member (a wild one).
    pub not_team_member: bool,
    /// `+0x07`: non-zero for the team leader.
    pub is_team_leader: bool,
    /// `+0x09`: level.
    pub level: u8,
    /// `+0x0C`: IQ (s16).
    pub iq: i16,
    /// `+0x0E`: current HP.
    pub hp: i16,
    /// `+0x10`: maximum HP.
    pub max_hp: i16,
    /// `+0x14`: base attack for each split (u8 pair).
    pub attack: [u8; 2],
    /// `+0x16`: base defence for each split (u8 pair).
    pub defence: [u8; 2],
    /// `+0x1C`: offensive stages for each split (s16 pair). A stage is an index 0 to 20 into
    /// the stage table, clamped by the game; 10 is neutral.
    pub offensive_stages: [i16; 2],
    /// `+0x20`: defensive stages for each split (s16 pair), as `offensive_stages`.
    pub defensive_stages: [i16; 2],
    /// `+0x24`: the attacker's accuracy stage (s16), as `offensive_stages`.
    pub accuracy_stage: i16,
    /// `+0x26`: the target's evasion stage (s16), as `offensive_stages`.
    pub evasion_stage: i16,
    /// `+0x56` and `+0x57`: the species' two types (0 is none). Set from [`Species::types`].
    pub types: [u8; 2],
    /// `+0x58` and `+0x59`: the species' two abilities. Set from [`Species::abilities`].
    pub abilities: [u8; 2],
    /// `+0xF4`: the four move slots, six bytes each.
    pub moves: [MoveSlot; 4],
    /// `+0xE4` to `+0xE8`: the five speed-up counters (turns left, 0 when free). Each nonzero
    /// one adds 1 to the speed stage (`CalcSpeedStage`).
    // shortcut: no first-dungeon move sets a speed-up counter, so only the caller sets one; the
    // tick counts both kinds down (`EntityInfo::tick_status`).
    pub speed_up: [u8; 5],
    /// `+0xE9` to `+0xED`: the five speed-down counters, as `speed_up`. Each nonzero one
    /// takes 1 from the speed stage.
    pub speed_down: [u8; 5],
    /// `+0x44`: facing direction (the game's direction index).
    pub direction: u8,
    /// `+0x10E` (whole) and `+0x110` (thousandths) read as one value in thousandths: 100 000
    /// is 100.000, the belly a floor starts with. Only the leader's belly is decreased.
    pub belly: i32,
    /// `+0x118`: `bellyEmpty`. Set by the end-of-turn when the belly is 0, cleared at its start;
    /// while it is set, HP regeneration is skipped.
    pub belly_empty: bool,
    /// `+0x1C4`: the HP regeneration accumulator (s16).
    pub regen_acc: i16,
    /// The species regeneration speed: `Species::regen_speed` in `rescue-data` (already shifted
    /// left by one). Read for team members only; clamped to 30 to 500 when used.
    pub regen_speed: u8,
    /// `+0x18`: the EXP total. The sim adds each award here (`combat`, "Experience"). The game's
    /// writer of this field is not located (`docs/re/combat.md`, "Defeat in the sim (#422)").
    // shortcut: the total is raised by the award itself, not by the game's writer of `+0x18`.
    #[serde(default)]
    pub exp: i32,
    /// `+0x1C8`: the EXP gained by the awards (`AddExpPoints` adds its delta here).
    // shortcut: the reset of `+0x1C8` is not modelled, as its writer is not located: the sim
    // keeps the sum of every award.
    #[serde(default)]
    pub exp_gained: i32,
    /// The statuses of the first dungeon (`+0x99` to `+0xC5`, see [`crate::status`]).
    #[serde(default)]
    pub status: Status,
    /// `+0x87`: enabled IQ skills bitmask (`021805B0`, `docs/re/ai.md`).
    #[serde(default)]
    pub iq_skills: u32,
    /// `+0xB0`: slot index (0 to 3) used by the bide/charge block (`docs/re/ai.md`).
    #[serde(default)]
    pub bide_move_slot: u8,
    /// `+0xD2`: Ghost exposed flag (`0x600` AI target check, `docs/re/ai.md`).
    #[serde(default)]
    pub exposed: bool,
}

/// One move slot of a monster: the six bytes at `info + 0xF4 + 6 * slot` (`docs/re/combat.md`,
/// "PP", #419 P3). Field names are ours; the byte layout is the game's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveSlot {
    /// Byte 0. Bit 0 is set when the slot holds a move (the game's test in its use loop).
    pub flags: u8,
    /// Byte 1. Bit 3 (`0x08`) is the use mark: set when the move is used, and the PP is taken
    /// at the end of the action (see [`crate::combat`]).
    pub flags2: u8,
    /// Bytes 2 and 3: the move ID, a [`rescue_data::moves::Move`] index.
    pub id: u16,
    /// Byte 4: the current PP. The maximum is the move's base PP.
    pub pp: u8,
    /// Byte 5: the Ginseng upgrade level.
    pub ginseng: u8,
}

impl MoveSlot {
    /// Bit 0 of [`flags`](Self::flags): the slot holds a move.
    pub const HOLDS_MOVE: u8 = 1;
    /// Bit 1 of [`flags`](Self::flags): the slot is linked to the previous slot.
    pub const LINKED: u8 = 0x02;
    /// Bit 4 of [`flags`](Self::flags): the last move used (Encore check).
    pub const LAST_USED: u8 = 0x10;
    /// Bit 5 of [`flags`](Self::flags): the move is disabled (`02159D8C`).
    pub const DISABLED: u8 = 0x20;
    /// Bit 0 of [`flags2`](Self::flags2): the move is sealed (`02159E58`).
    pub const SEALED: u8 = 0x01;
    /// Bit 3 of [`flags2`](Self::flags2): the move was used and its PP is still to be taken.
    pub const USE_MARK: u8 = 0x08;

    /// A slot holding `mv` at full PP.
    #[must_use]
    pub fn new(mv: &Move) -> Self {
        Self {
            flags: Self::HOLDS_MOVE,
            flags2: 0,
            id: mv.id,
            pp: mv.base_pp,
            ginseng: 0,
        }
    }
}

impl EntityInfo {
    /// Copies the species' types and abilities into the info (`+0x56` to `+0x59`), as the game
    /// does when it spawns a monster (`docs/re/combat.md`, "Abilities", P6).
    pub fn apply_species(&mut self, species: &Species) {
        self.types = species.types;
        self.abilities = species.abilities;
    }

    /// Whether the monster has ability `id` in either of its two slots (the game's
    /// `AbilityIsActive` test on the pair).
    #[must_use]
    pub fn has_ability(&self, id: u8) -> bool {
        self.abilities.contains(&id)
    }

    /// Whether IQ skill bit `bit` is enabled in [`Self::iq_skills`] (`021805B0`).
    #[must_use]
    pub(crate) const fn has_iq_skill(&self, bit: u8) -> bool {
        bit < 32 && (self.iq_skills & (1u32 << bit)) != 0
    }
}

/// One monster: the entity's position and visibility, and its info.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monster {
    /// `+0x04`, `+0x06`: map position (`x`, `y`).
    pub pos: (i16, i16),
    /// `+0x20`: visible on the map.
    pub visible: bool,
    /// `+0x70`: the info record.
    pub info: EntityInfo,
}

/// A mission target placed on the current dungeon floor (`ov_0001::0219D980`, `02179E2C`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionFloorTarget {
    pub species: u16,
    pub pos: (i16, i16),
    pub mission_type: MissionType,
    pub target_item: u8,
}

/// The dungeon state of one floor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dungeon {
    /// The floor map.
    pub(crate) floor: Floor,
    /// The floor's generator (`gDungeonRngState`).
    pub(crate) rng: DungeonRng,
    /// The team, in slot order; slot 0 is the leader.
    pub(crate) team: Vec<Monster>,
    /// The wild monsters, in slot order.
    pub(crate) wild: Vec<Monster>,
    /// The sim's turn counter: one per command that takes a turn.
    pub(crate) turn: u32,
    /// `fractionalTurn` (`dungeon+0x650`): the next fractional turn to run, 0 to 23.
    pub(crate) fractional_turn: u8,
    /// The leader's end-of-turns still waiting for a weather step (one per move or wait that
    /// has not reached its weather step yet). See [`crate::turn`].
    pub(crate) pending_end_of_turns: u8,
    /// The leader's species movement speed (`FUN_020023A8`, `monster_md` `+0xC`), the base term
    /// of `CalcSpeedStage`. Given at dungeon entry.
    pub(crate) leader_speed: i32,
    /// A speed stage the caller observed, 0 to 4, set by [`GameState::set_speed_stage`]. `None`
    /// computes the stage from `leader_speed` and the leader's counters.
    pub(crate) speed_stage: Option<u8>,
    /// `+0x34AA`: the Kecleon shop pass ran on this floor.
    shop_pass: bool,
    /// `+0x34AC`: the monster-house room, or [`NO_MONSTER_HOUSE`].
    monster_house_room: u8,
    /// `+0xC0B8`, `+0xC0BA`: the leader's start, `None` when the game stores -1.
    player_spawn: Option<(i16, i16)>,
    /// `+0xC0BC`, `+0xC0BE`: the stairs spawn, `None` when the game stores -1.
    stairs_spawn: Option<(i16, i16)>,
    /// `dungeon+1`: the leader stands on stairs and its next input takes them (see
    /// [`crate::turn`]).
    pub(crate) stairs_pending: bool,
    /// `+0x15FA1`: the darkness setting `D` of the floor (`props +0x16 & 3`), read by the
    /// corridor range (see [`crate::visibility`]). 0 is a lit floor.
    pub(crate) darkness: u8,
    /// `+0xC117`: the Mud Sport turns left, 0 when none is active. Set by the sport's use and
    /// ticked once per gated turn (see [`crate::turn`]).
    pub(crate) mud_sport: u8,
    /// `+0xC118`: the Water Sport turns left, 0 when none is active (as [`Self::mud_sport`]).
    pub(crate) water_sport: u8,
    /// Per-floor weather timers and active weather (`+0xC105..+0xC116`).
    pub(crate) weather: WeatherState,
    /// The floor's monster spawn list (the table at `+0x2F9C`, entries of 8 bytes), read by the
    /// per-turn spawn (see [`crate::turn`]). Empty when the caller gave none.
    pub(crate) spawns: Vec<MonsterSpawn>,
    /// `+0x652`: fractional-turn spawn steps since the last spawn attempt (s16).
    pub(crate) spawn_counter: i16,
    /// `+0x654`: `enemyDensity`; 0 stops the per-turn spawn. From floor-properties byte `+0x06`.
    // shortcut: the byte is taken as is; the game's writer of `+0x654` is not located.
    pub(crate) enemy_density: u8,
    /// The monsters' AI records and the team's position trails (see [`crate::ai`]).
    pub(crate) ai: AiState,
    /// The bag, the held items and the floor items (see [`crate::items`]).
    pub(crate) items: ItemState,
    /// The Kecleon shop's state (see [`crate::shop`]).
    pub(crate) shop: ShopState,
    /// The floor's traps and their tables (see [`crate::traps`]).
    pub(crate) traps: TrapState,
    /// Optional ROM species catalog for real wild stats, learnsets, and movement speeds.
    pub(crate) species_catalog: Vec<WildSpeciesSpec>,
    /// Active mission targets spawned on this floor.
    pub(crate) mission_targets: Vec<MissionFloorTarget>,
}

impl Dungeon {
    /// Returns the base movement speed stage (`0..=4`) of wild `species` from `species_catalog`,
    /// defaulting to [`status::WILD_BASE_STAGE`] when no entry is loaded.
    #[must_use]
    pub(crate) fn wild_base_speed(&self, species: u16) -> i32 {
        self.species_catalog
            .get(usize::from(species))
            .filter(|s| s.base_hp > 0)
            .map_or(status::WILD_BASE_STAGE, |s| s.movement_speed.clamp(0, 4))
    }
    /// The floor map.
    #[must_use]
    pub const fn floor(&self) -> &Floor {
        &self.floor
    }

    /// The floor's generator.
    #[must_use]
    pub const fn rng(&self) -> &DungeonRng {
        &self.rng
    }

    /// The team, slot 0 first (the leader).
    #[must_use]
    pub fn team(&self) -> &[Monster] {
        &self.team
    }

    /// The wild monsters, in slot order.
    #[must_use]
    pub fn wild(&self) -> &[Monster] {
        &self.wild
    }

    /// The turn counter.
    #[must_use]
    pub const fn turn(&self) -> u32 {
        self.turn
    }

    /// The next fractional turn to run, 0 to 23 (`dungeon+0x650`).
    #[must_use]
    pub const fn fractional_turn(&self) -> u8 {
        self.fractional_turn
    }

    /// The speed stage the caller set, or `None` when it is computed (see
    /// [`GameState::set_speed_stage`]).
    #[must_use]
    pub const fn speed_stage(&self) -> Option<u8> {
        self.speed_stage
    }

    /// Whether the Kecleon shop pass ran on this floor (`+0x34AA`).
    #[must_use]
    pub const fn shop_pass(&self) -> bool {
        self.shop_pass
    }

    /// The monster-house room, or [`NO_MONSTER_HOUSE`] (`+0x34AC`).
    #[must_use]
    pub const fn monster_house_room(&self) -> u8 {
        self.monster_house_room
    }

    /// The leader's start (`+0xC0B8`), `None` when unset.
    #[must_use]
    pub const fn player_spawn(&self) -> Option<(i16, i16)> {
        self.player_spawn
    }

    /// The stairs spawn (`+0xC0BC`), `None` when unset.
    #[must_use]
    pub const fn stairs_spawn(&self) -> Option<(i16, i16)> {
        self.stairs_spawn
    }

    /// Current resolved weather (`+0xC106`).
    #[must_use]
    pub const fn weather(&self) -> u8 {
        self.weather.current
    }

    /// Sets weather `kind` for `turns` turns (`0x7F` = no end).
    pub fn set_weather(&mut self, kind: u8, turns: u8) {
        self.weather.set(kind, turns);
    }

    /// Whether the leader's next input takes the stairs it stands on (`dungeon+1`).
    #[must_use]
    pub const fn stairs_pending(&self) -> bool {
        self.stairs_pending
    }

    /// Darkness setting `D` (`0..=3`) of the current floor.
    #[must_use]
    pub const fn darkness(&self) -> u8 {
        self.darkness
    }

    /// Active mission targets spawned on this floor.
    #[must_use]
    pub fn mission_targets(&self) -> &[MissionFloorTarget] {
        &self.mission_targets
    }
}

impl Dungeon {
    /// The monster standing on (`x`, `y`), if any: team or wild.
    pub(crate) fn occupied(&self, x: i16, y: i16) -> bool {
        self.team
            .iter()
            .chain(self.wild.iter())
            .any(|m| m.pos == (x, y))
    }

    /// The tile the leader would step to in `dir`, or the reason it cannot. This is the regular
    /// mobility rule (`docs/re/turns.md`, `CanMoveInDirection` and the walkable-neighbour
    /// masks): the target must be NORMAL terrain, and a diagonal step needs both orthogonal
    /// neighbours to be open, so it never cuts a wall corner. Other mobility classes (water,
    /// lava, crevice) and the status and held-item overrides are not modelled, so the leader
    /// moves as a regular monster. Checks only; the caller moves the leader.
    fn leader_target(&self, dir: Direction) -> Result<(i16, i16), Blocked> {
        let Some(leader) = self.team.first() else {
            return Err(Blocked::NoLeader);
        };
        let (lx, ly) = (i32::from(leader.pos.0), i32::from(leader.pos.1));
        let (dx, dy) = dir.delta();
        let (x, y) = (lx + dx, ly + dy);
        let Some(tile) = self.floor.tile(x, y) else {
            return Err(Blocked::OutOfBounds);
        };
        if tile.terrain & floor::TERRAIN_IMPASSABLE_WALL != 0 {
            return Err(Blocked::Wall);
        }
        // The map is at most 56 by 32, so the tile test above keeps both coordinates small.
        let target = (x as i16, y as i16);
        // A team ally on the target is swapped with if `02165C80` allows (see `move_leader`);
        // any other monster (or an unswappable ally) blocks.
        if let Some(ally) = self.team.iter().skip(1).find(|m| m.pos == target) {
            if !can_swap_with(leader, ally) {
                return Err(Blocked::Occupied);
            }
        } else if self.occupied(target.0, target.1) {
            return Err(Blocked::Occupied);
        }
        if tile.terrain & floor::TERRAIN_TYPE_MASK != TERRAIN_NORMAL {
            return Err(Blocked::Terrain);
        }
        if !self.corner_open(lx, ly, dx, dy) {
            return Err(Blocked::CornerCut);
        }
        Ok(target)
    }

    /// Whether a step from `(x, y)` by `(dx, dy)` cuts no wall corner. A cardinal step has no
    /// corner. A diagonal one needs both orthogonal neighbours open: not a wall, and a type other
    /// than 0, so a wall or the map edge on either side blocks it. Shared by
    /// [`Self::leader_target`] and the executor's facing candidate (`crate::targeting`).
    pub(crate) fn corner_open(&self, x: i32, y: i32, dx: i32, dy: i32) -> bool {
        if dx == 0 || dy == 0 {
            return true;
        }
        let open = |xx: i32, yy: i32| {
            self.floor.tile(xx, yy).is_some_and(|t| {
                t.terrain & floor::TERRAIN_IMPASSABLE_WALL == 0
                    && t.terrain & floor::TERRAIN_TYPE_MASK != 0
            })
        };
        open(x + dx, y) && open(x, y + dy)
    }
}

/// The eight directions in the game's table order (`Direction` declaration order).
pub(crate) const DIRECTIONS: [Direction; 8] = [
    Direction::Down,
    Direction::DownRight,
    Direction::Right,
    Direction::UpRight,
    Direction::Up,
    Direction::UpLeft,
    Direction::Left,
    Direction::DownLeft,
];

/// The game's index (0 to 7) of `dir` in [`DIRECTIONS`].
fn index_of(dir: Direction) -> usize {
    DIRECTIONS.iter().position(|&d| d == dir).unwrap_or(0)
}

/// The direction `steps` places round the table from `dir` (7 is one step back).
fn turned(dir: Direction, steps: usize) -> Direction {
    DIRECTIONS[(index_of(dir) + steps) % DIRECTIONS.len()]
}

/// The natural-junction terrain bit (`0x8`), a room tile the run stops on (`docs/re/turns.md`,
/// "Run continuation checks", check 5; the name is the note's).
const TERRAIN_NATURAL_JUNCTION: u16 = 0x8;

/// Whether the leader and `ally` satisfy the status preconditions of `FUN_ov_0001__02165C80`
/// (`docs/re/turns.md`, "Swap flags").
fn can_swap_with(leader: &Monster, ally: &Monster) -> bool {
    let ok = |m: &Monster| {
        let s = &m.info.status;
        !matches!(s.frozen, 1 | 2 | 3 | 4 | 5 | 7)
            && s.cringe != status::CONFUSED
            && matches!(s.sleep, 0 | 2 | 4)
    };
    ok(leader) && ok(ally) && !matches!(ally.info.status.enraged, 2..=10)
}

impl Dungeon {
    /// Whether the leader is still up (the team is empty in no running dungeon).
    pub(crate) fn leader_alive(&self) -> bool {
        self.team.first().is_none_or(|l| l.info.hp > 0)
    }

    /// Moves the leader onto `target` in one leader turn. A team ally on `target` swaps places
    /// with the leader and faces back, `(dir + 4) & 7` (`docs/re/turns.md`, "Swap flags").
    // shortcut: the status, confusion, sleep and bide preconditions of `FUN_02165C80` are checked
    // in `leader_target`, while the walk check `02181264`, the Yes/No prompt `021822DC` and the
    // unconfirmed `1 << 5` normal-swap flag (`docs/re/turns.md`, hypothesis) are not modelled.
    fn move_leader(
        &mut self,
        dir: Direction,
        target: (i16, i16),
        running: bool,
        data: Option<&CombatData<'_>>,
    ) {
        self.take_leader_turn(data, |d| {
            let Some(leader) = d.team.first_mut() else {
                return;
            };
            let from = leader.pos;
            leader.pos = target;
            if let Some(i) = (1..d.team.len()).find(|&i| d.team[i].pos == target) {
                let ally = &mut d.team[i];
                ally.pos = from;
                ally.info.direction = u8::try_from((index_of(dir) + 4) % 8).unwrap_or(0);
                // The swap sets `0x8000` on the ally; the swap pass in `take_leader_turn` clears it.
                d.ai.swapping.push(i);
            }
            // The step-on pickup (`02165B00`, from the move helper `0218766C`). Shop stock opens
            // the ground menu instead. `021441D8` picks up nothing while `info+0x46 == 0`, which
            // a run sets (a walk sets 1).
            if !d.shop_stepped_on(target) && !running {
                d.pickup(0);
            }
            // `0219635C`: the leave-with-debt check after the leader's step.
            d.shop_leader_moved();
            // The trap trigger of the same helper (`02165B00`).
            d.step_on_trap(Slot::Team(0));
        });
    }

    /// Runs the leader from the command's first step `first`, then takes each further step the
    /// run checks allow. A belly of 0 at input makes the command one step (`docs/re/turns.md`,
    /// "Run flag and belly test").
    fn run_leader(&mut self, dir: Direction, first: (i16, i16), data: Option<&CombatData<'_>>) {
        let running = self.team.first().is_some_and(|l| l.info.belly != 0);
        self.move_leader(dir, first, running, data);
        if !running {
            return;
        }
        // A wild monster's attack that defeats the leader ends the run.
        while let Some(next) = self.run_ahead(dir).filter(|_| self.leader_alive()) {
            self.move_leader(dir, next, true, data);
        }
    }

    /// The run continuation checks (`FUN_ov_0001__02165F78`, `docs/re/turns.md`, "Run
    /// continuation checks (#181 P1)"), in the game's order. Returns the tile ahead when the run
    /// goes on, and `None` when a stop condition holds.
    // shortcut: in check 8, `gDungeon+0x15FA7` is taken as 0 (only `trap.seen` stops); the other
    // StopRunning events (a monster's attack, a trap, a menu) are not modelled.
    fn run_ahead(&self, dir: Direction) -> Option<(i16, i16)> {
        let leader = self.team.first()?;
        let (lx, ly) = (i32::from(leader.pos.0), i32::from(leader.pos.1));
        let (dx, dy) = dir.delta();
        let at = |x: i32, y: i32| self.floor.tile(x, y);
        // The helper of `FUN_021821E4`: off the floor, a wall, or terrain that is not plain ground.
        let blocked = |x: i32, y: i32| {
            at(x, y).is_none_or(|t| {
                t.terrain & floor::TERRAIN_IMPASSABLE_WALL != 0
                    || t.terrain & floor::TERRAIN_TYPE_MASK != TERRAIN_NORMAL
            })
        };
        let monster_at = |x: i32, y: i32| {
            i16::try_from(x)
                .ok()
                .zip(i16::try_from(y).ok())
                .is_some_and(|(x, y)| self.occupied(x, y))
        };
        let neighbor = |steps: usize| {
            let (ddx, ddy) = turned(dir, steps).delta();
            i16::try_from(lx + ddx)
                .ok()
                .zip(i16::try_from(ly + ddy).ok())
        };
        let (ax, ay) = (lx + dx, ly + dy);
        let own = at(lx, ly)?;
        let ahead = at(ax, ay)?;
        // The stairs action waits for the leader's next input, and a belly at 0 stops a run.
        if leader.info.belly_empty || self.stairs_pending {
            return None;
        }
        // Check 2: an object (item or trap) on the leader's own tile.
        if self.floor_item_at(leader.pos).is_some() || self.trap_at(leader.pos).is_some() {
            return None;
        }
        // Check 3: the leader's own tile is plain ground.
        if blocked(lx, ly) {
            return None;
        }
        // Check 4: the tile ahead has no monster and the regular step to it is allowed.
        if monster_at(ax, ay) || self.leader_target(dir).is_err() {
            return None;
        }
        // Check 5: from a corridor into a room, or on a natural junction in a room.
        if own.room == floor::NO_ROOM {
            if ahead.room != floor::NO_ROOM {
                return None;
            }
        } else if own.terrain & TERRAIN_NATURAL_JUNCTION != 0 {
            return None;
        }
        // Check 6: a monster or stairs on the three tiles ahead (dir - 1, dir, dir + 1).
        for steps in [7, 0, 1] {
            let (ex, ey) = {
                let (ddx, ddy) = turned(dir, steps).delta();
                (lx + ddx, ly + ddy)
            };
            if monster_at(ex, ey)
                || at(ex, ey).is_some_and(|t| t.terrain & floor::TERRAIN_STAIRS != 0)
            {
                return None;
            }
        }
        // Check 7: an item in the 3 by 3 scan, excluding the three behind (dir + 3 ..= dir + 5).
        // The leader's own tile was already checked in check 2.
        for steps in [6, 7, 0, 1, 2] {
            if neighbor(steps).is_some_and(|pos| self.floor_item_at(pos).is_some()) {
                return None;
            }
        }
        // Check 8: a visible trap (`trap+0x20` nonzero, or `leader_sees_invisible`) in the cross
        // tiles (cardinal heading) or the full 3 by 3 (diagonal heading).
        let sees_invisible = self.leader_sees_invisible();
        let trap_steps: &[usize] = if dx == 0 || dy == 0 {
            &[0, 2, 4, 6]
        } else {
            &[0, 1, 2, 3, 4, 5, 6, 7]
        };
        if trap_steps.iter().any(|&steps| {
            neighbor(steps)
                .is_some_and(|pos| self.trap_at(pos).is_some_and(|t| t.seen || sees_invisible))
        }) {
            return None;
        }
        // Check 9: an open cardinal neighbour that is not behind the leader is in another room.
        for side in [
            Direction::Down,
            Direction::Right,
            Direction::Up,
            Direction::Left,
        ] {
            if side == turned(dir, 4) {
                continue;
            }
            let (sx, sy) = side.delta();
            let (nx, ny) = (lx + sx, ly + sy);
            if own.room != floor::NO_ROOM
                && !blocked(nx, ny)
                && at(nx, ny).is_some_and(|t| t.room != own.room)
            {
                return None;
            }
        }
        // Check 10: on a straight run, an open tile beside the leader with a blocked corner (ahead
        // or behind, on that side) is a side opening.
        if dx == 0 || dy == 0 {
            for sign in [1, -1] {
                let (px, py) = (dy * sign, dx * sign);
                if !blocked(lx + px, ly + py)
                    && (blocked(ax + px, ay + py) || blocked(lx - dx + px, ly - dy + py))
                {
                    return None;
                }
            }
        }
        // Check 11: the run goes on, onto the tile ahead.
        i16::try_from(ax).ok().zip(i16::try_from(ay).ok())
    }
}

impl Dungeon {
    /// The leader's speed stage for the gate: the caller's stage if one was set, else
    /// [`Self::calc_speed_stage`].
    pub(crate) fn leader_stage(&self) -> u8 {
        self.speed_stage.unwrap_or_else(|| self.calc_speed_stage())
    }

    /// `CalcSpeedStage` (`ov_0001::02181E58`) for the leader: the species movement speed, plus
    /// one per nonzero speed-up counter, minus one per nonzero speed-down counter, clamped to 0
    /// to 4.
    fn calc_speed_stage(&self) -> u8 {
        // shortcut: the terms that need state the sim does not have are left out: the +1 for
        // snow on an ice type needs the weather (`FUN_02195C48`); the +1 for Deoxys in Speed form
        // (apparent species 419) needs its constant, which the export does not resolve; the +1
        // for a Kecleon that stole (species 380, not a team member, `gDungeon+0x65E`) needs the
        // stolen-item flag. Each goes in with its slice. The paralysis -1 is in `status`.
        match self.team.first() {
            Some(leader) => status::speed_stage(&leader.info, self.leader_speed),
            None => u8::try_from(self.leader_speed.clamp(0, i32::from(MAX_SPEED_STAGE)))
                .unwrap_or(MAX_SPEED_STAGE),
        }
    }
}

/// Terrain type of ordinary ground, the only type a regular monster may stand on.
const TERRAIN_NORMAL: u16 = floor::TERRAIN_FLOOR;

/// A spawn position as the game stores it: `None` for the unset `(-1, -1)`.
fn spawn_or_none(pos: (i16, i16)) -> Option<(i16, i16)> {
    (pos != UNSET).then_some(pos)
}

/// Places a team on a new floor: the leader on the floor's start (pair A), and each other member
/// on the first open tile in map order that no member stands on.
// shortcut: the game's placement of the other members is not ported, so the first free open tile
// stands in for it.
fn place_team(team: &mut [Monster], floor: &Floor, start: (i16, i16)) {
    let mut taken = Vec::with_capacity(team.len());
    if let Some(leader) = team.first_mut() {
        leader.pos = start;
        taken.push(start);
    }
    for member in team.iter_mut().skip(1) {
        let free = (0..HEIGHT)
            .flat_map(|y| (0..WIDTH).map(move |x| (x as i16, y as i16)))
            .find(|&(x, y)| {
                !taken.contains(&(x, y))
                    && floor.tile(i32::from(x), i32::from(y)).is_some_and(|t| {
                        t.terrain & floor::TERRAIN_IMPASSABLE_WALL == 0
                            && t.terrain & floor::TERRAIN_TYPE_MASK == TERRAIN_NORMAL
                    })
            });
        if let Some(spot) = free {
            member.pos = spot;
            taken.push(spot);
        }
    }
}

/// What one call of the state's apply path does: a command, or an item action that has no
/// [`Command`] yet.
pub(crate) enum Input {
    Command(Command),
    /// Drop bag slot (`02173CCC`).
    Drop(u8),
    /// Swap the floor item underfoot with a bag slot or the held item (`02173A48`).
    Swap(SwapSource),
    /// Buy the shop stock under the leader from the ground menu (`docs/re/items.md`, P6).
    Buy,
}

/// Everything the sim owns for one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameState {
    /// The global generator (`sPRNGState`).
    global: GlobalRng,
    /// The seed the preseed generator was made from.
    run_seed: u32,
    /// How many floors have been entered; each drew one floor seed from the preseed generator.
    floors_entered: u32,
    /// Produces each floor's seed (`gDungeonRngPreseedState`), made from [`Self::run_seed`]
    /// and advanced once per floor entered.
    preseed: DungeonPreseed,
    /// The current dungeon, if one is loaded.
    dungeon: Option<Dungeon>,
    /// The run's dungeon, one record per floor number, placeholder first (see
    /// [`floor_records`]). Set at construction with [`GameState::with_floors`]. Its length is the
    /// floor count: the stairs of the last floor clear the dungeon.
    // shortcut: the count is the length of the mapparam floor list, not the ARM9 count from
    // `FUN_020061D8` (`docs/re/turns.md`, hypothesis). The two are compared on the byte table at
    // `DAT_02006200` before the count is trusted.
    floors: Vec<FloorRecord>,
    /// `Species::chance_asleep` by species ID, for the spawn's sleep roll (see
    /// [`GameState::with_species_sleep_chances`]); a species past the end reads 0.
    chance_asleep: Vec<u8>,
    /// The team bag and money while no dungeon is loaded; a loaded dungeon holds the live one
    /// and this one is empty.
    bag: Bag,
    /// The item tables and setup of the run (see [`GameState::with_item_tables`]).
    item_tables: ItemTables,
    /// The trap weights and damages of the run (see [`GameState::with_trap_tables`]).
    trap_tables: TrapTables,
    /// Optional ROM species specs for wild monster stats, learnsets, and speeds.
    species_catalog: Vec<WildSpeciesSpec>,
    /// Optional per-floor monster spawn lists indexed by 1-based floor number.
    floor_spawns: Vec<Vec<MonsterSpawn>>,
    /// Optional ROM `fixedmap` and `fixed` table bytes for fixed/boss rooms.
    fixed_map: Vec<u8>,
    fixed_table: Vec<u8>,
    /// Out-of-dungeon progression state (roster, friend areas, storage, savings, story vars).
    progression: Progression,
    /// Persistent story variables, flags, rescue rank, and job store.
    story: StoryState,
}

impl GameState {
    /// A run seeded from one value: the global generator takes `seed` as its state, and the
    /// preseed generator takes the same value. Seeding both generators from one value is a
    /// sim choice, not the game's seeding (the game seeds the global generator from the
    /// console's six bytes and the preseed from the run). No dungeon is loaded.
    #[must_use]
    pub fn new(seed: u32) -> Self {
        Self {
            global: GlobalRng::from_state(seed),
            run_seed: seed,
            floors_entered: 0,
            preseed: DungeonPreseed::new(seed),
            dungeon: None,
            floors: Vec::new(),
            chance_asleep: Vec::new(),
            bag: Bag {
                slots: [Item {
                    flags: 0,
                    qty: 0,
                    id: 0,
                }; crate::items::BAG_SLOTS],
                money: 0,
            },
            item_tables: ItemTables::new(),
            trap_tables: TrapTables {
                weights: Vec::new(),
                damage: 0,
                spike_damage: 0,
                floor_weights: Vec::new(),
            },
            species_catalog: Vec::new(),
            floor_spawns: Vec::new(),
            fixed_map: Vec::new(),
            fixed_table: Vec::new(),
            progression: Progression::empty(),
            story: StoryState::default(),
        }
    }

    /// The run with its trap tables (the floor's id weights and the two damage numbers), given
    /// before the first floor is entered. With no weights no trap is placed (see
    /// [`crate::traps`]).
    #[must_use]
    pub fn with_trap_tables(mut self, tables: TrapTables) -> Self {
        if let Some(d) = self.dungeon.as_mut() {
            d.traps.tables = tables.clone();
        }
        self.trap_tables = tables;
        self
    }

    /// The run with its item tables (picker rows, categories, money values, sticky chance, the
    /// `+0x64C` bag gate), given before the first floor is entered. A floor already loaded takes
    /// them too, but its items are already placed.
    #[must_use]
    pub fn with_item_tables(mut self, tables: ItemTables) -> Self {
        if let Some(d) = self.dungeon.as_mut() {
            d.items.tables = tables.clone();
        }
        self.item_tables = tables;
        self
    }

    /// The team bag and money.
    #[must_use]
    pub fn bag(&self) -> &Bag {
        self.dungeon.as_ref().map_or(&self.bag, |d| &d.items.bag)
    }

    /// Mutable access to the team bag and money.
    pub fn bag_mut(&mut self) -> &mut Bag {
        self.dungeon
            .as_mut()
            .map_or(&mut self.bag, |d| &mut d.items.bag)
    }

    /// Persistent story variables, flags, rank, and job store.
    #[must_use]
    pub fn story(&self) -> &StoryState {
        &self.story
    }

    /// Mutable access to the persistent story state.
    pub fn story_mut(&mut self) -> &mut StoryState {
        &mut self.story
    }

    /// Mutable access to the global RNG (`sPRNGState`).
    pub fn global_rng_mut(&mut self) -> &mut GlobalRng {
        &mut self.global
    }

    /// Attaches a [`StoryState`] to the run.
    #[must_use]
    pub fn with_story(mut self, story: StoryState) -> Self {
        self.story = story;
        self
    }

    /// Spawns level-1 mission target monsters for any `Taken` jobs matching `(dungeon_id, floor_num)`
    /// (`ov_0001::0219D980`, `ov_0001::02179E2C`).
    pub fn spawn_taken_mission_targets(&mut self, dungeon_id: u8, floor_num: u8) {
        let jobs = self.story.jobs.taken_jobs_for_floor(dungeon_id, floor_num);
        let Some(dungeon) = self.dungeon.as_mut() else {
            return;
        };
        for job in jobs {
            if matches!(job.mission_type, MissionType::FindItem) {
                continue;
            }
            if dungeon
                .mission_targets
                .iter()
                .any(|t| t.species == job.target_species)
            {
                continue;
            }
            if let Some(pos) = pick_mission_spawn_tile(dungeon) {
                spawn_target_monster(dungeon, &job, pos);
            }
        }
    }

    /// Completes an adjacent mission target on `(dungeon_id, floor_num)` (`0219D5B4` / `0219D8E8`).
    /// For `DeliverItem` jobs, requires and removes `target_item` from the bag.
    pub fn rescue_adjacent_target(&mut self, dungeon_id: u8, floor_num: u8) -> bool {
        let Some(dungeon) = self.dungeon.as_mut() else {
            return false;
        };
        let Some(leader_pos) = dungeon.team.first().map(|l| l.pos) else {
            return false;
        };
        let Some(idx) = dungeon.mission_targets.iter().position(|t| {
            (t.pos.0 - leader_pos.0).abs() <= 1 && (t.pos.1 - leader_pos.1).abs() <= 1
        }) else {
            return false;
        };
        let target = dungeon.mission_targets[idx];
        if matches!(target.mission_type, MissionType::DeliverItem) {
            let Some(slot) = dungeon
                .items
                .bag
                .slots
                .iter()
                .position(|s| s.exists() && s.id == target.target_item)
            else {
                return false;
            };
            dungeon.items.bag.slots[slot] = Item::default();
            dungeon.items.bag.compact();
        }
        dungeon.mission_targets.remove(idx);
        if let Some(w_idx) = dungeon
            .wild
            .iter()
            .position(|w| w.pos == target.pos && w.info.species == target.species)
        {
            dungeon.wild.remove(w_idx);
        }
        self.story
            .jobs
            .mark_target_completed(dungeon_id, floor_num, target.species)
            > 0
    }

    /// Drops bag slot `slot` of the leader on its tile (action 8, `02173CCC`). It takes the
    /// leader's turn. Refusals change nothing (see [`Blocked`]).
    pub fn drop_item(&mut self, slot: u8) -> Outcome {
        self.apply_input(Input::Drop(slot), None)
    }

    /// Swaps the floor item underfoot with `source`, a bag slot or the held item (action 0x0A,
    /// `02173A48`). It takes the leader's turn. Refusals change nothing (see [`Blocked`]).
    pub fn swap_floor_item(&mut self, source: SwapSource) -> Outcome {
        self.apply_input(Input::Swap(source), None)
    }

    /// Gives bag slot `bag_slot` to `team_slot`, swapping with that member's currently held item.
    pub fn give_item(&mut self, bag_slot: u8, team_slot: usize) -> Outcome {
        let Some(d) = self.dungeon.as_mut() else {
            return Outcome::Blocked(Blocked::NoDungeon);
        };
        let slot = usize::from(bag_slot);
        if slot >= BAG_SLOTS || team_slot >= d.team.len() {
            return Outcome::Blocked(Blocked::NoItem);
        }
        if !d.items.bag.slots[slot].exists() {
            return Outcome::Blocked(Blocked::NoItem);
        }
        std::mem::swap(&mut d.items.bag.slots[slot], &mut d.items.held[team_slot]);
        Outcome::Applied
    }

    /// Toggles `MoveSlot::LINKED` on leader move slot `slot` (`1..4`) when both `slot - 1` and
    /// `slot` hold valid moves; returns the new linked state.
    pub fn toggle_move_link(&mut self, slot: usize) -> bool {
        let Some(d) = self.dungeon.as_mut() else {
            return false;
        };
        if !(1..4).contains(&slot) {
            return false;
        }
        let Some(leader) = d.team.first_mut() else {
            return false;
        };
        if (leader.info.moves[slot - 1].flags & MoveSlot::HOLDS_MOVE) == 0
            || (leader.info.moves[slot].flags & MoveSlot::HOLDS_MOVE) == 0
        {
            return false;
        }
        leader.info.moves[slot].flags ^= MoveSlot::LINKED;
        (leader.info.moves[slot].flags & MoveSlot::LINKED) != 0
    }

    /// Throws the leader's bag slot `slot`, or a team member's held item (actions `0x0B`, `0x27`,
    /// `0x41` and the AI's `0x24`, `021732C4`). It takes the leader's turn when the leader
    /// throws. See [`crate::throw`].
    // shortcut: the pending stairs menu is not answered (the command is a throw, not the confirm).
    pub fn throw_item(
        &mut self,
        source: ThrowSource,
        direction: Direction,
        arc_target: Option<(i16, i16)>,
        params: &ThrowParams,
        data: &CombatData<'_>,
    ) -> ThrowResult {
        let Some(dungeon) = self.dungeon.as_mut() else {
            return ThrowResult::Blocked(Blocked::NoDungeon);
        };
        let result = dungeon.throw_item(source, direction, arc_target, params, data);
        // A thrown item that defeats the leader ends the run, as a defeat in any other turn.
        self.after_turn(Outcome::Applied);
        result
    }

    /// The run with the species' sleep chances (`Species::chance_asleep`, indexed by species
    /// ID), given before any command. It may follow [`GameState::in_dungeon_with_spawns`] or
    /// [`GameState::restore`]: the current floor takes the table too, and later floors inherit
    /// it. A natural spawn is asleep with that chance; without the table no spawn sleeps.
    #[must_use]
    pub fn with_species_sleep_chances(mut self, chances: Vec<u8>) -> Self {
        if let Some(d) = self.dungeon.as_mut() {
            d.ai.chance_asleep.clone_from(&chances);
        }
        self.chance_asleep = chances;
        self
    }

    /// The run with its dungeon's floor records (see [`floor_records`]), given before any
    /// command. Without them the floor count is 0, so the first stairs clear the dungeon.
    #[must_use]
    pub fn with_floors(mut self, floors: Vec<FloorRecord>) -> Self {
        self.floors = floors;
        self
    }

    /// Sets the species catalog used for real wild monster stats, learnsets, and speeds.
    #[must_use]
    pub fn with_species_catalog(mut self, catalog: Vec<WildSpeciesSpec>) -> Self {
        if let Some(d) = self.dungeon.as_mut() {
            d.species_catalog = catalog.clone();
        }
        self.species_catalog = catalog;
        self
    }

    /// Sets per-floor monster spawn lists (aligned with [`floor_records`]).
    #[must_use]
    pub fn with_floor_spawns(mut self, floor_spawns: Vec<Vec<MonsterSpawn>>) -> Self {
        self.floor_spawns = floor_spawns;
        self
    }

    /// Sets the fixed-room binary blobs (`fixedmap` and `fixed` table) used by [`generate_floor`].
    #[must_use]
    pub fn with_fixed_room_data(mut self, fixed_map: Vec<u8>, fixed_table: Vec<u8>) -> Self {
        self.fixed_map = fixed_map;
        self.fixed_table = fixed_table;
        self
    }

    /// Out-of-dungeon progression state.
    #[must_use]
    pub const fn progression(&self) -> &Progression {
        &self.progression
    }

    /// Mutable access to out-of-dungeon progression state.
    pub fn progression_mut(&mut self) -> &mut Progression {
        &mut self.progression
    }

    /// Attaches out-of-dungeon [`Progression`] state.
    #[must_use]
    pub fn with_progression(mut self, progression: Progression) -> Self {
        self.progression = progression;
        self
    }

    /// The floor records of the run's dungeon.
    #[must_use]
    pub fn floors(&self) -> &[FloorRecord] {
        &self.floors
    }

    /// A run with a floor loaded: [`GameState::new`] with `seed`, then the floor. The floor's
    /// seed comes from the preseed generator, and the floor gets its own generator. Fails if
    /// the team is too large. `leader_speed` is the leader's species movement speed
    /// (`rescue_data::Species::movement_speed`), the base of the leader's speed stage.
    pub fn in_dungeon(
        seed: u32,
        floor: Floor,
        team: Vec<Monster>,
        leader_speed: i32,
    ) -> Result<Self, StateError> {
        Self::in_dungeon_with_spawns(seed, floor, team, leader_speed, &[])
    }

    /// [`GameState::in_dungeon`] with the floor's monster spawn list. Its enemy spawn marks
    /// become the wild monsters on entry (see [`wild_monsters`]); `spawns` empty leaves none.
    pub fn in_dungeon_with_spawns(
        seed: u32,
        floor: Floor,
        team: Vec<Monster>,
        leader_speed: i32,
        spawns: &[MonsterSpawn],
    ) -> Result<Self, StateError> {
        let mut state = Self::new(seed);
        state.enter_dungeon(floor, team, leader_speed, spawns)?;
        Ok(state)
    }

    /// [`GameState::in_dungeon_with_spawns`] with the dungeon's floor records (see
    /// [`floor_records`]) in place before the first floor is entered, so that floor takes its
    /// darkness and monster density from its record.
    pub fn in_dungeon_with_floors(
        seed: u32,
        floors: Vec<FloorRecord>,
        floor: Floor,
        team: Vec<Monster>,
        leader_speed: i32,
        spawns: &[MonsterSpawn],
    ) -> Result<Self, StateError> {
        let mut state = Self::new(seed);
        state.floors = floors;
        state.enter_dungeon(floor, team, leader_speed, spawns)?;
        Ok(state)
    }

    /// The global generator.
    #[must_use]
    pub const fn global(&self) -> &GlobalRng {
        &self.global
    }

    /// The seed the preseed generator was made from.
    #[must_use]
    pub const fn run_seed(&self) -> u32 {
        self.run_seed
    }

    /// How many floors have been entered.
    #[must_use]
    pub const fn floors_entered(&self) -> u32 {
        self.floors_entered
    }

    /// The current dungeon, if one is loaded.
    #[must_use]
    pub const fn dungeon(&self) -> Option<&Dungeon> {
        self.dungeon.as_ref()
    }

    /// The current dungeon, mutably. Crate-internal: the tests place wild monsters with it, and
    /// the shop answers its prompts with it.
    pub(crate) fn dungeon_mut(&mut self) -> Option<&mut Dungeon> {
        self.dungeon.as_mut()
    }

    /// The AI state of a floor just entered, holding the run's species sleep chances.
    fn new_ai(&self) -> AiState {
        let mut ai = AiState::default();
        ai.chance_asleep.clone_from(&self.chance_asleep);
        ai
    }

    /// Enters a floor (see [`GameState::in_dungeon`]). Crate-private: a floor is entered only by
    /// the constructor or through the state's own rules. The floor's darkness comes from its
    /// record (floor number `floors_entered`, see [`floor_records`]); with no record it is lit.
    pub(crate) fn enter_dungeon(
        &mut self,
        mut floor: Floor,
        team: Vec<Monster>,
        leader_speed: i32,
        spawns: &[MonsterSpawn],
    ) -> Result<(), StateError> {
        if team.len() > TEAM_SLOTS {
            return Err(StateError::TeamTooLarge(team.len()));
        }
        let floor_no = self.floors_entered.saturating_add(1);
        let effective_spawns = if spawns.is_empty() {
            self.floor_spawns
                .get(usize::try_from(floor_no).unwrap_or(0))
                .map_or(&[][..], Vec::as_slice)
        } else {
            spawns
        };
        // The spawn marks share the tile word with the visibility bits, which `enter_floor`
        // clears: the wild monsters are read from the marks first.
        let wild = wild_monsters(&floor, effective_spawns, &self.species_catalog);
        let floor_seed = self.preseed.next_floor_seed();
        let mut rng = DungeonRng::new(floor_seed);
        // The traps come from the trap marks (`02198824`) and draw before the items do.
        let traps = place_traps_for_floor(&floor, &self.trap_tables, floor_no, &mut rng);
        // The floor items come from the item marks, which `enter_floor` clears, and draw from the
        // floor's generator (`02144714`).
        let mut items = spawn_floor_items_for_floor(&floor, &self.item_tables, floor_no, &mut rng);
        // The bag moves into the dungeon for the floor's length (see `drop_dungeon`).
        items.bag = std::mem::take(&mut self.bag);
        crate::visibility::enter_floor(&mut floor);
        self.floors_entered = self.floors_entered.saturating_add(1);
        let darkness = self.darkness_of_floor(self.floors_entered);
        self.dungeon = Some(Dungeon {
            floor,
            rng,
            team,
            wild,
            turn: 0,
            fractional_turn: 0,
            pending_end_of_turns: 0,
            leader_speed,
            speed_stage: None,
            shop_pass: false,
            monster_house_room: NO_MONSTER_HOUSE,
            player_spawn: None,
            stairs_spawn: None,
            stairs_pending: false,
            darkness,
            mud_sport: 0,
            water_sport: 0,
            weather: WeatherState::default(),
            spawns: effective_spawns.to_vec(),
            spawn_counter: 0,
            enemy_density: self.density_of_floor(self.floors_entered),
            ai: self.new_ai(),
            items,
            shop: ShopState::default(),
            traps: TrapState {
                list: traps,
                tables: self.trap_tables.clone(),
            },
            species_catalog: self.species_catalog.clone(),
            mission_targets: Vec::new(),
        });
        if let Some(dungeon) = self.dungeon.as_mut() {
            dungeon.seed_wild_ai(true);
            let shop_level = spawns.first().map_or(1, |s| s.level);
            dungeon.spawn_floor_shopkeeper(shop_level);
        }
        // The arrival reveal (`docs/re/visibility.md`, P2): the leader's start is seen at once.
        if let Some(dungeon) = self.dungeon.as_mut() {
            dungeon.reveal_from_leader();
        }
        Ok(())
    }

    /// The darkness setting of floor number `floor` in the run's records (0 when there is no
    /// record for it, which is a lit floor).
    fn darkness_of_floor(&self, floor: u32) -> u8 {
        usize::try_from(floor)
            .ok()
            .and_then(|index| self.floors.get(index))
            .map_or(0, crate::visibility::darkness)
    }

    /// The monster density (floor-properties byte `+0x06`) of floor number `floor` in the run's
    /// records, 0 when there is no record.
    fn density_of_floor(&self, floor: u32) -> u8 {
        usize::try_from(floor)
            .ok()
            .and_then(|index| self.floors.get(index))
            .map_or(0, |record| record[0x06])
    }

    /// Sets the leader's speed stage to one the caller observed (clamped to 0 to 4). The
    /// trace harness sets each row's stage this way. Without it, the stage is computed from the
    /// species speed and the counters, as `CalcSpeedStage` does. Does nothing when no dungeon
    /// is loaded.
    pub fn set_speed_stage(&mut self, stage: u8) {
        if let Some(dungeon) = self.dungeon.as_mut() {
            dungeon.speed_stage = Some(stage.min(MAX_SPEED_STAGE));
        }
    }

    /// Applies one input command. The only entry point that changes the state.
    ///
    /// Movement and waiting take the leader's turn: the clock runs fractional turns until the
    /// leader's speed stage gives it one, then the command takes effect (see [`crate::turn`]).
    /// A refused move changes nothing and takes no time. While the leader's stairs flag is set,
    /// the command is the answer to the stairs menu: the floor changes ([`Outcome::NextFloor`],
    /// or [`Outcome::DungeonCleared`] on the last floor). A drop or a swap is
    /// [`GameState::drop_item`] or [`GameState::swap_floor_item`]. Other items and menus are
    /// valid input and return [`Outcome::NotModelled`]. A move command (`UseMove`) and an attack
    /// (`Attack`) run only through [`GameState::step_with`], with the combat tables.
    pub fn step(&mut self, command: Command) -> Outcome {
        self.apply(command, None)
    }

    /// [`step`](Self::step) with the combat tables and the move table. A move command
    /// (`UseMove`) and an attack (`Attack`) run their damage here; without the tables they are
    /// not modelled (see [`crate::combat`]).
    pub fn step_with(&mut self, command: Command, data: &CombatData<'_>) -> Outcome {
        self.apply(command, Some(data))
    }

    fn apply(&mut self, command: Command, data: Option<&CombatData<'_>>) -> Outcome {
        self.apply_input(Input::Command(command), data)
    }

    pub(crate) fn apply_input(&mut self, input: Input, data: Option<&CombatData<'_>>) -> Outcome {
        // The stairs menu answers the leader's next input: confirm is given, so any command
        // takes the stairs (menus are not modelled).
        if self.dungeon.as_ref().is_some_and(|d| d.stairs_pending) {
            return self.take_stairs();
        }
        let Some(dungeon) = self.dungeon.as_mut() else {
            return Outcome::Blocked(Blocked::NoDungeon);
        };
        // The ground menu is answered by the next input only (`02168774` writes -1 back).
        let menu = dungeon.shop.pending_menu.take();
        // A sleeper does not act (`0217FD78`): whatever the command, the turn passes.
        // The sleep countdown runs in the turn's leader tick, so the sleeper wakes in time.
        let asleep = dungeon.team.first().is_some_and(|l| l.info.is_asleep());
        let command = match input {
            Input::Command(command) => command,
            Input::Drop(_) | Input::Swap(_) if asleep => {
                dungeon.take_leader_turn(data, |_| {});
                return Outcome::Applied;
            }
            Input::Drop(slot) => {
                return match dungeon.drop_check(slot) {
                    Ok(()) => {
                        dungeon.take_leader_turn(data, |d| d.drop_apply(slot));
                        self.after_turn(Outcome::Applied)
                    }
                    Err(blocked) => Outcome::Blocked(blocked),
                };
            }
            Input::Swap(source) => {
                return match dungeon.swap_check(source) {
                    Ok(()) => {
                        dungeon.take_leader_turn(data, |d| d.swap_apply(source));
                        self.after_turn(Outcome::Applied)
                    }
                    Err(blocked) => Outcome::Blocked(blocked),
                };
            }
            Input::Buy if asleep => {
                dungeon.take_leader_turn(data, |_| {});
                return Outcome::Applied;
            }
            Input::Buy => {
                return match dungeon.shop_buy_check(menu) {
                    Ok(()) => {
                        dungeon.take_leader_turn(data, Dungeon::shop_buy);
                        self.after_turn(Outcome::Applied)
                    }
                    Err(blocked) => Outcome::Blocked(blocked),
                };
            }
        };
        let outcome = match command {
            Command::Drop { slot } => return self.apply_input(Input::Drop(slot), data),
            Command::Swap(source) => return self.apply_input(Input::Swap(source), data),
            _ if asleep => {
                dungeon.take_leader_turn(data, |_| {});
                Outcome::Applied
            }
            Command::Move(dir) => match dungeon.leader_target(dir) {
                Ok(target) => {
                    dungeon.move_leader(dir, target, false, data);
                    Outcome::Applied
                }
                Err(blocked) => Outcome::Blocked(blocked),
            },
            Command::Run(dir) => match dungeon.leader_target(dir) {
                Ok(target) => {
                    dungeon.run_leader(dir, target, data);
                    Outcome::Applied
                }
                Err(blocked) => Outcome::Blocked(blocked),
            },
            Command::Wait => {
                dungeon.take_leader_turn(data, |_| {});
                Outcome::Applied
            }
            Command::UseMove { slot, direction } => match data {
                Some(data) => dungeon.use_move(slot, direction, data),
                None => Outcome::NotModelled,
            },
            Command::Attack(dir) => match data {
                Some(data) => dungeon.regular_attack(dir, data),
                None => Outcome::NotModelled,
            },
            Command::UseItem { slot } => dungeon.use_item_command(slot, data),
            Command::Menu(_) => Outcome::NotModelled,
        };
        self.after_turn(outcome)
    }

    /// The end of a command: a wild monster's attack can defeat the leader in the turn the
    /// command took, and that ends the run (the dungeon is dropped, as the cleared one is).
    fn after_turn(&mut self, outcome: Outcome) -> Outcome {
        let outcome = match (&outcome, self.dungeon.as_ref()) {
            (Outcome::Applied, Some(d)) if !d.leader_alive() => Outcome::LeaderDefeated,
            _ => outcome,
        };
        if outcome == Outcome::LeaderDefeated {
            self.drop_dungeon();
        }
        outcome
    }

    /// Unloads the dungeon; syncs active roster members and returns the bag to the run.
    fn drop_dungeon(&mut self) {
        if let Some(d) = self.dungeon.take() {
            self.progression.sync_from_dungeon(&d.team, &d.items.held);
            self.bag = d.items.bag;
        }
    }

    /// The stairs action: the next floor is loaded, or the dungeon is cleared when the next floor
    /// number is not below the floor count. Nothing changes unless the next floor is placed.
    fn take_stairs(&mut self) -> Outcome {
        let Some(mut leaving) = self.dungeon.clone() else {
            return Outcome::Blocked(Blocked::NoDungeon);
        };
        // Floor numbers are 1-based and the list holds the placeholder at index 0, so floor
        // `floors_entered + 1` is the next one (`docs/re/turns.md`, "Floor loop exit").
        let next = self.floors_entered.saturating_add(1);
        let Some(record) = usize::try_from(next)
            .ok()
            .and_then(|index| self.floors.get(index))
        else {
            self.drop_dungeon();
            return Outcome::DungeonCleared;
        };
        // The leaving floor's end effects come first: they are part of the stairs turn, and the
        // team carries their result.
        leaving.leave_floor_by_stairs();

        // The next floor's seed is the next step of the run's preseed chain. Its generator takes
        // the fixed draws before `GenerateFloor` (`FLOOR_ENTRY_STEPS`).
        let mut preseed = self.preseed;
        let mut rng = DungeonRng::new(preseed.next_floor_seed());
        for _ in 0..FLOOR_ENTRY_STEPS {
            rng.next_u16();
        }
        let mut floor = Floor::new();
        let mut g = GenState {
            fixed_room: if self.fixed_map.is_empty() {
                0
            } else {
                i16::from(record[0x12])
            },
            ..GenState::default()
        };
        let mut steps = PortedSteps {
            fixed_map: self.fixed_map.clone(),
            fixed_table: self.fixed_table.clone(),
            tileset: record[2],
            ..PortedSteps::default()
        };
        let _ = generate_floor(
            &properties_from_record(record),
            false,
            &mut floor,
            &mut rng,
            &mut g,
            &mut steps,
            false,
        );
        let spawn_tile = steps.fixed_out.player_spawn.unwrap_or(g.stairs_a);
        if spawn_tile == UNSET {
            return Outcome::NotModelled;
        }
        let next_spawns = self
            .floor_spawns
            .get(usize::try_from(next).unwrap_or(0))
            .cloned()
            .unwrap_or_else(|| leaving.spawns.clone());
        let mut traps = place_traps_for_floor(&floor, &self.trap_tables, next, &mut rng);
        let mut items = spawn_floor_items_for_floor(&floor, &self.item_tables, next, &mut rng);
        items.bag = leaving.items.bag;
        items.held = leaving.items.held;
        let mut wild = Vec::new();
        if !steps.fixed_out.spawns.is_empty() {
            for spawn in &steps.fixed_out.spawns {
                match *spawn {
                    floor::FixedSpawn::Item {
                        id,
                        x,
                        y,
                        qty,
                        flags,
                    } => {
                        let mut item = Item::new(id, u8::try_from(qty.max(1)).unwrap_or(1));
                        item.flags |= flags;
                        items.spawn_on((x, y), item, false);
                    }
                    floor::FixedSpawn::Trap { id, x, y, .. } => {
                        traps.push(Trap {
                            id,
                            pos: (x, y),
                            by: crate::traps::by::WILD,
                            seen: true,
                        });
                    }
                    floor::FixedSpawn::Monster { id, x, y, .. }
                        if id != 0x1A5 && id > 0 && wild.len() < WILD_SLOTS =>
                    {
                        let sp = id as u16;
                        let lvl = next_spawns
                            .iter()
                            .find(|s| s.species == sp)
                            .map_or(10, |s| s.level.max(1));
                        wild.push(wild_monster_from_catalog(
                            sp,
                            lvl,
                            (x, y),
                            &self.species_catalog,
                        ));
                    }
                    _ => {}
                }
            }
        } else if !self.floor_spawns.is_empty() && !next_spawns.is_empty() {
            for pos in floor::enemy_spawn_spots(&floor)
                .into_iter()
                .take(WILD_SLOTS)
            {
                if let Some((sp, lvl)) = pick_weighted_spawn(&next_spawns, &mut rng) {
                    wild.push(wild_monster_from_catalog(
                        sp,
                        lvl,
                        pos,
                        &self.species_catalog,
                    ));
                }
            }
        }
        crate::visibility::enter_floor(&mut floor);
        place_team(&mut leaving.team, &floor, spawn_tile);
        self.preseed = preseed;
        self.floors_entered = next;
        let darkness = self.darkness_of_floor(next);
        let floor_spawns_loaded = !self.floor_spawns.is_empty();
        self.dungeon = Some(Dungeon {
            floor,
            rng,
            team: leaving.team,
            wild,
            turn: 0,
            fractional_turn: 0,
            pending_end_of_turns: 0,
            leader_speed: leaving.leader_speed,
            speed_stage: leaving.speed_stage,
            shop_pass: false,
            monster_house_room: NO_MONSTER_HOUSE,
            player_spawn: spawn_or_none(spawn_tile),
            stairs_spawn: spawn_or_none(g.stairs_b),
            stairs_pending: false,
            darkness,
            mud_sport: 0,
            water_sport: 0,
            weather: WeatherState::default(),
            spawns: if floor_spawns_loaded {
                next_spawns
            } else {
                Vec::new()
            },
            spawn_counter: 0,
            enemy_density: self.density_of_floor(self.floors_entered),
            ai: self.new_ai(),
            items,
            shop: ShopState::default(),
            traps: TrapState {
                list: traps,
                tables: self.trap_tables.clone(),
            },
            species_catalog: self.species_catalog.clone(),
            mission_targets: Vec::new(),
        });
        if let Some(dungeon) = self.dungeon.as_mut() {
            dungeon.spawn_floor_shopkeeper(1);
            dungeon.reveal_from_leader();
        }
        Outcome::NextFloor
    }

    /// A serde snapshot of the whole state.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            global: self.global.state(),
            run_seed: self.run_seed,
            floors_entered: self.floors_entered,
            floors: self.floors.clone(),
            dungeon: self.dungeon.as_ref().map(|d| DungeonSnapshot {
                rng: d.rng.state(),
                floor: FloorSnapshot::capture(&d.floor),
                team: d.team.clone(),
                wild: d.wild.clone(),
                turn: d.turn,
                fractional_turn: d.fractional_turn,
                pending_end_of_turns: d.pending_end_of_turns,
                leader_speed: d.leader_speed,
                speed_stage: d.speed_stage,
                shop_pass: d.shop_pass,
                monster_house_room: d.monster_house_room,
                player_spawn: d.player_spawn,
                stairs_spawn: d.stairs_spawn,
                stairs_pending: d.stairs_pending,
                darkness: d.darkness,
                items: ItemsSnapshot {
                    bag: d.items.bag,
                    held: d.items.held,
                    floor: d.items.floor.clone(),
                    num_items: d.items.num_items,
                },
            }),
        }
    }

    /// What [`GameState::snapshot`] leaves out (see [`Resume`]).
    #[must_use]
    pub fn resume(&self) -> Resume {
        Resume {
            chance_asleep: self.chance_asleep.clone(),
            dungeon: self.dungeon.as_ref().map(|d| DungeonResume {
                mud_sport: d.mud_sport,
                water_sport: d.water_sport,
                weather: d.weather,
                spawns: d
                    .spawns
                    .iter()
                    .map(|s| (s.species, s.level, s.weights))
                    .collect(),
                spawn_counter: d.spawn_counter,
                enemy_density: d.enemy_density,
                ai: d.ai.capture(d.wild.len()),
                held: d.items.held,
                floor_items: d.items.floor.clone(),
                num_items: d.items.num_items,
                traps: d.traps.list.clone(),
                mission_targets: d.mission_targets.clone(),
                shop: ShopSnapshot::capture(d),
                shop_centre: d.floor.shop_centre,
            }),
            items: ItemsResume {
                bag: *self.bag(),
                tables: self.item_tables.clone(),
                traps: self.trap_tables.clone(),
            },
            species_catalog: self.species_catalog.clone(),
            floor_spawns: self
                .floor_spawns
                .iter()
                .map(|list| {
                    list.iter()
                        .map(|s| (s.species, s.level, s.weights))
                        .collect()
                })
                .collect(),
            fixed_map: self.fixed_map.clone(),
            fixed_table: self.fixed_table.clone(),
            progression: self.progression.clone(),
            story: self.story.clone(),
        }
    }

    /// [`GameState::restore`], then the state a [`Resume`] holds, so the run continues as if
    /// it had not stopped. A resume without a dungeon part leaves the restored floor as
    /// `restore` made it.
    pub fn restore_with(snapshot: &Snapshot, resume: &Resume) -> Result<Self, StateError> {
        let mut state = Self::restore(snapshot)?;
        if let Some(r) = resume.dungeon.as_ref()
            && r.floor_items.len() > FLOOR_ITEM_SLOTS
        {
            return Err(StateError::BadItemCount(r.floor_items.len()));
        }
        state.chance_asleep.clone_from(&resume.chance_asleep);
        state.species_catalog.clone_from(&resume.species_catalog);
        state.floor_spawns = resume
            .floor_spawns
            .iter()
            .map(|list| {
                list.iter()
                    .map(|&(species, level, weights)| MonsterSpawn {
                        species,
                        level,
                        weights,
                    })
                    .collect()
            })
            .collect();
        state.fixed_map.clone_from(&resume.fixed_map);
        state.fixed_table.clone_from(&resume.fixed_table);
        state.progression.clone_from(&resume.progression);
        let mut bag = resume.items.bag;
        bag.money = bag.money.clamp(0, crate::items::MONEY_CAP);
        state.item_tables = resume.items.tables.clone();
        state.trap_tables = resume.items.traps.clone();
        state.story = resume.story.clone();
        match state.dungeon.as_mut() {
            Some(d) => {
                d.items.bag = bag;
                d.items.tables = resume.items.tables.clone();
                d.traps.tables = resume.items.traps.clone();
                d.species_catalog.clone_from(&resume.species_catalog);
            }
            None => state.bag = bag,
        }
        if let (Some(d), Some(r)) = (state.dungeon.as_mut(), resume.dungeon.as_ref()) {
            d.mud_sport = r.mud_sport;
            d.water_sport = r.water_sport;
            d.weather = r.weather;
            d.spawns = r
                .spawns
                .iter()
                .map(|&(species, level, weights)| MonsterSpawn {
                    species,
                    level,
                    weights,
                })
                .collect();
            d.spawn_counter = r.spawn_counter;
            d.enemy_density = r.enemy_density;
            AiState::check_snapshot(&r.ai, d.team.len(), d.wild.len())?;
            d.ai = AiState::from_snapshot(&r.ai, resume.chance_asleep.clone());
            d.items.held = r.held;
            let mut floor_items = r.floor_items.clone();
            floor_items.resize(FLOOR_ITEM_SLOTS, None);
            d.items.floor = floor_items;
            let high = d
                .items
                .floor
                .iter()
                .rposition(Option::is_some)
                .map_or(0, |i| i + 1);
            let high = u16::try_from(high).unwrap_or(0);
            d.items.num_items = r.num_items.max(high).min(FLOOR_ITEM_SLOTS as u16);
            d.traps.list = r
                .traps
                .iter()
                .copied()
                .filter(|t| {
                    d.floor
                        .tile(i32::from(t.pos.0), i32::from(t.pos.1))
                        .is_some()
                })
                .collect();
            d.mission_targets = r.mission_targets.clone();
            r.shop.apply_to(d);
            d.floor.shop_centre = r.shop_centre;
        }
        Ok(state)
    }

    /// Rebuilds a state from a snapshot. Checks the sizes and the generator states, and
    /// fails rather than guess.
    pub fn restore(snapshot: &Snapshot) -> Result<Self, StateError> {
        if snapshot.floors_entered > MAX_RESTORED_FLOORS {
            return Err(StateError::TooManyFloors(snapshot.floors_entered));
        }
        // The preseed generator's state is not always a value `new` accepts (its step does not
        // keep the 24-bit, odd form), so it is rebuilt by replaying one step per floor.
        let mut preseed = DungeonPreseed::new(snapshot.run_seed);
        for _ in 0..snapshot.floors_entered {
            preseed.next_floor_seed();
        }
        let dungeon = match &snapshot.dungeon {
            None => None,
            Some(d) => {
                if d.team.len() > TEAM_SLOTS {
                    return Err(StateError::TeamTooLarge(d.team.len()));
                }
                if d.wild.len() > WILD_SLOTS {
                    return Err(StateError::WildTooLarge(d.wild.len()));
                }
                let mut dungeon = Dungeon {
                    floor: d.floor.restore()?,
                    rng: DungeonRng::from_state(d.rng),
                    team: d.team.clone(),
                    wild: d.wild.clone(),
                    turn: d.turn,
                    // Clamped as the sim keeps them, so a crafted snapshot cannot index past
                    // the speed table or the 24 fractional turns.
                    fractional_turn: d.fractional_turn % FRACTIONAL_TURNS,
                    pending_end_of_turns: d.pending_end_of_turns,
                    leader_speed: d.leader_speed,
                    speed_stage: d.speed_stage.map(|s| s.min(MAX_SPEED_STAGE)),
                    shop_pass: d.shop_pass,
                    monster_house_room: d.monster_house_room,
                    player_spawn: d.player_spawn,
                    stairs_spawn: d.stairs_spawn,
                    stairs_pending: d.stairs_pending,
                    // Clamped to the two bits the setting uses.
                    darkness: d.darkness & 3,
                    // Not in `Snapshot` (the harness builds it); `restore_with` sets these
                    // from a `Resume`. Plain `restore` leaves no sport active (#421).
                    mud_sport: 0,
                    water_sport: 0,
                    weather: WeatherState::default(),
                    // As the sport timers: plain `restore` has no spawn list, so the floor
                    // spawns nothing (#451); `restore_with` brings it back.
                    spawns: Vec::new(),
                    spawn_counter: 0,
                    enemy_density: 0,
                    ai: AiState::default(),
                    items: ItemState::from_snapshot(&d.items)?,
                    shop: ShopState::default(),
                    // As the items: `restore_with` brings the traps back.
                    traps: TrapState::default(),
                    species_catalog: Vec::new(),
                    mission_targets: Vec::new(),
                };
                // shortcut: plain `restore` has no AI records, so every restored wild monster gets
                // the floor-generation record without the draws (see `seed_wild_ai`; the game's
                // step is in docs/re/ai.md, "Initial wild AI records"), right only for a
                // snapshot taken before the wild monsters' first turn (the harness's row 1).
                dungeon.seed_wild_ai(false);
                Some(dungeon)
            }
        };
        Ok(Self {
            global: GlobalRng::from_state(snapshot.global),
            run_seed: snapshot.run_seed,
            floors_entered: snapshot.floors_entered,
            preseed,
            dungeon,
            floors: snapshot.floors.clone(),
            // shortcut: the snapshot holds no species table, so a restored run has no sleep
            // chances until `with_species_sleep_chances` is called on it (that covers the
            // restored floor too).
            chance_asleep: Vec::new(),
            bag: Bag::default(),
            item_tables: ItemTables::new(),
            trap_tables: TrapTables {
                weights: Vec::new(),
                damage: 0,
                spike_damage: 0,
                floor_weights: Vec::new(),
            },
            species_catalog: Vec::new(),
            floor_spawns: Vec::new(),
            fixed_map: Vec::new(),
            fixed_table: Vec::new(),
            progression: Progression::empty(),
            story: StoryState::default(),
        })
    }
}

/// What [`Snapshot`] leaves out and a save must keep to continue a run exactly (#535): the
/// floor's spawn state, the sport timers, the AI records and the species sleep chances.
/// [`Snapshot`] stays as the trace harness builds it; the save stores this beside it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    /// `Species::chance_asleep` by species ID (see [`GameState::with_species_sleep_chances`]).
    pub chance_asleep: Vec<u8>,
    /// The current floor's extra state, `None` when no dungeon is loaded.
    pub dungeon: Option<DungeonResume>,
    /// The team bag and the item tables of the run. Absent in older resumes: an empty bag.
    #[serde(default)]
    pub items: ItemsResume,
    /// Optional ROM species catalog for real wild stats/learnsets/speeds.
    #[serde(default)]
    pub species_catalog: Vec<WildSpeciesSpec>,
    /// Optional per-floor monster spawn lists.
    #[serde(default)]
    pub floor_spawns: Vec<Vec<(u16, u8, [i16; 2])>>,
    /// Optional ROM fixed-room data.
    #[serde(default)]
    pub fixed_map: Vec<u8>,
    #[serde(default)]
    pub fixed_table: Vec<u8>,
    /// Out-of-dungeon progression state.
    #[serde(default)]
    pub progression: Progression,
    /// Persistent story state, script variables, rescue rank and job store.
    #[serde(default)]
    pub story: StoryState,
}

/// The run-wide item state of [`Resume`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemsResume {
    pub bag: Bag,
    pub tables: ItemTables,
    /// The run's trap tables. Absent in older resumes: no traps are placed.
    #[serde(default)]
    pub traps: TrapTables,
}

/// The floor part of [`Resume`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DungeonResume {
    pub mud_sport: u8,
    pub water_sport: u8,
    #[serde(default)]
    pub weather: WeatherState,
    /// The spawn list as (species, level, weights); `MonsterSpawn` has no serde.
    pub spawns: Vec<(u16, u8, [i16; 2])>,
    pub spawn_counter: i16,
    pub enemy_density: u8,
    pub ai: AiSnapshot,
    /// The held item of each team slot.
    #[serde(default)]
    pub held: [Item; TEAM_SLOTS],
    /// The 64 floor item slots (fewer are padded with empty ones).
    #[serde(default)]
    pub floor_items: Vec<Option<FloorItem>>,
    /// `numItems`, the floor item high-water mark.
    #[serde(default)]
    pub num_items: u16,
    /// The floor's traps.
    #[serde(default)]
    pub traps: Vec<Trap>,
    /// Active mission targets spawned on this floor.
    #[serde(default)]
    pub mission_targets: Vec<MissionFloorTarget>,
    /// The shop state and totals.
    #[serde(default)]
    pub shop: ShopSnapshot,
    /// The generated shop centre, if any.
    #[serde(default)]
    pub shop_centre: Option<(i16, i16)>,
}

/// One tile, as a snapshot: the fields of [`Tile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileSnapshot {
    pub terrain: u16,
    pub spawn_or_visibility: u16,
    pub graphics_variant: u8,
    pub room: u8,
    pub walkable_neighbors: [u8; 4],
    pub unk_e: u16,
}

impl From<Tile> for TileSnapshot {
    fn from(t: Tile) -> Self {
        Self {
            terrain: t.terrain,
            spawn_or_visibility: t.spawn_or_visibility,
            graphics_variant: t.graphics_variant,
            room: t.room,
            walkable_neighbors: t.walkable_neighbors,
            unk_e: t.unk_e,
        }
    }
}

impl From<TileSnapshot> for Tile {
    fn from(t: TileSnapshot) -> Self {
        Self {
            terrain: t.terrain,
            spawn_or_visibility: t.spawn_or_visibility,
            graphics_variant: t.graphics_variant,
            room: t.room,
            walkable_neighbors: t.walkable_neighbors,
            unk_e: t.unk_e,
        }
    }
}

/// A floor as a snapshot: its tiles row by row, the stairs and the room table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FloorSnapshot {
    pub tiles: Vec<TileSnapshot>,
    pub stairs: Option<(i16, i16)>,
    /// The room table (see [`Room`]). Absent in older snapshots: none.
    #[serde(default)]
    pub rooms: Vec<Room>,
}

impl FloorSnapshot {
    fn capture(floor: &Floor) -> Self {
        let mut tiles = Vec::with_capacity(WIDTH * HEIGHT);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if let Some(t) = floor.tile(x as i32, y as i32) {
                    tiles.push(TileSnapshot::from(*t));
                }
            }
        }
        Self {
            tiles,
            stairs: floor.stairs,
            rooms: floor.rooms().to_vec(),
        }
    }

    fn restore(&self) -> Result<Floor, StateError> {
        if self.tiles.len() != WIDTH * HEIGHT {
            return Err(StateError::BadTileCount(self.tiles.len()));
        }
        let mut floor = Floor::new();
        let mut tiles = self.tiles.iter().copied();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if let (Some(slot), Some(t)) = (floor.tile_mut(x as i32, y as i32), tiles.next()) {
                    *slot = Tile::from(t);
                }
            }
        }
        floor.stairs = self.stairs;
        floor.rooms.clone_from(&self.rooms);
        Ok(floor)
    }
}

/// A dungeon as a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DungeonSnapshot {
    pub rng: u32,
    pub floor: FloorSnapshot,
    pub team: Vec<Monster>,
    pub wild: Vec<Monster>,
    pub turn: u32,
    /// `fractionalTurn`, 0 to 23. Restore takes it modulo 24.
    pub fractional_turn: u8,
    /// The leader's end-of-turns waiting for a weather step.
    pub pending_end_of_turns: u8,
    /// The leader's species movement speed, the base of its speed stage.
    pub leader_speed: i32,
    /// The stage the caller set, or `None` to compute it. Restore clamps it to 0 to 4.
    pub speed_stage: Option<u8>,
    pub shop_pass: bool,
    pub monster_house_room: u8,
    pub player_spawn: Option<(i16, i16)>,
    pub stairs_spawn: Option<(i16, i16)>,
    /// `dungeon+1`: the leader's next input takes the stairs. Absent in older snapshots: false.
    #[serde(default)]
    pub stairs_pending: bool,
    /// The darkness setting, 0 to 3 (see [`crate::visibility`]). Absent in older snapshots: 0.
    #[serde(default)]
    pub darkness: u8,
    /// The bag and money, the held items and the floor items (see [`ItemsSnapshot`]). Absent in
    /// older snapshots: empty. [`GameState::restore_with`] still takes the run's items from its
    /// [`Resume`], which holds the same values.
    #[serde(default)]
    pub items: ItemsSnapshot,
}

/// A whole run as a snapshot: the generator states and the dungeon, if any.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub global: u32,
    pub run_seed: u32,
    pub floors_entered: u32,
    pub dungeon: Option<DungeonSnapshot>,
    /// The run's floor records (see [`GameState::with_floors`]). Absent in older snapshots: none.
    #[serde(default)]
    pub floors: Vec<FloorRecord>,
}

fn pick_mission_spawn_tile(dungeon: &mut Dungeon) -> Option<(i16, i16)> {
    let start_x = dungeon.rng.int(WIDTH as i32) as usize;
    let start_y = dungeon.rng.int(HEIGHT as i32) as usize;
    for dy in 0..HEIGHT {
        for dx in 0..WIDTH {
            let x = ((start_x + dx) % WIDTH) as i16;
            let y = ((start_y + dy) % HEIGHT) as i16;
            let Some(tile) = dungeon.floor.tile(i32::from(x), i32::from(y)) else {
                continue;
            };
            if (tile.terrain & 3) != 1 || (tile.terrain & 0x10) != 0 {
                continue;
            }
            if dungeon.floor.stairs == Some((x, y)) {
                continue;
            }
            if dungeon.team.iter().any(|m| m.pos == (x, y))
                || dungeon.wild.iter().any(|m| m.pos == (x, y))
            {
                continue;
            }
            return Some((x, y));
        }
    }
    None
}

fn spawn_target_monster(dungeon: &mut Dungeon, job: &JobRecord, pos: (i16, i16)) {
    let target = Monster {
        pos,
        visible: true,
        info: EntityInfo {
            species: job.target_species,
            apparent_species: job.target_species,
            not_team_member: true,
            is_team_leader: false,
            level: 1,
            iq: 0,
            hp: 20,
            max_hp: 20,
            attack: [5, 5],
            defence: [5, 5],
            offensive_stages: [10, 10],
            defensive_stages: [10, 10],
            accuracy_stage: 10,
            evasion_stage: 10,
            types: [0, 0],
            abilities: [0, 0],
            moves: [MoveSlot::default(); 4],
            speed_up: [0; 5],
            speed_down: [0; 5],
            direction: 0,
            belly: 100_000,
            belly_empty: false,
            regen_acc: 0,
            regen_speed: 0,
            exp: 0,
            exp_gained: 0,
            status: Status::default(),
            iq_skills: 0,
            bide_move_slot: 0,
            exposed: false,
        },
    };
    dungeon.wild.push(target);
    dungeon.mission_targets.push(MissionFloorTarget {
        species: job.target_species,
        pos,
        mission_type: job.mission_type,
        target_item: job.target_item,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::MenuAction;
    use crate::floor::TERRAIN_FLOOR;
    use crate::items::spawn_floor_items;
    use crate::traps;
    use crate::visibility::{LIT_BIT, REVEALED_BIT};

    fn info(level: u8) -> EntityInfo {
        EntityInfo {
            species: 1,
            apparent_species: 1,
            not_team_member: false,
            is_team_leader: false,
            level,
            iq: 0,
            hp: 30,
            max_hp: 30,
            attack: [10, 10],
            defence: [5, 5],
            offensive_stages: [10, 10],
            defensive_stages: [10, 10],
            accuracy_stage: 10,
            evasion_stage: 10,
            types: [0, 0],
            abilities: [0, 0],
            moves: [MoveSlot::default(); 4],
            speed_up: [0; 5],
            speed_down: [0; 5],
            direction: 0,
            belly: 0,
            belly_empty: false,
            regen_acc: 0,
            status: Default::default(),
            regen_speed: 0,
            exp: 0,
            exp_gained: 0,
            iq_skills: 0,
            bide_move_slot: 0,
            exposed: false,
        }
    }

    fn monster(x: i16, y: i16, level: u8) -> Monster {
        Monster {
            pos: (x, y),
            visible: true,
            info: info(level),
        }
    }

    /// A floor of open ground.
    fn open_floor() -> Floor {
        let mut f = Floor::new();
        for y in 0..HEIGHT as i32 {
            for x in 0..WIDTH as i32 {
                if let Some(t) = f.tile_mut(x, y) {
                    t.terrain = TERRAIN_FLOOR;
                }
            }
        }
        f
    }

    /// A run with the leader at (5, 5) on open ground. The leader is the fastest stage, so
    /// every command takes its turn in the fractional turn it is given.
    fn run_with_leader(seed: u32) -> GameState {
        let mut g = GameState::new(seed);
        let mut leader = monster(5, 5, 8);
        leader.info.is_team_leader = true;
        g.enter_dungeon(open_floor(), vec![leader], 0, &[]).unwrap();
        g.set_speed_stage(MAX_SPEED_STAGE);
        g
    }

    /// [`run_with_leader`] with a full belly: the info helper leaves it at 0, and a run needs a
    /// belly that is not 0 (`docs/re/turns.md`, "Run flag and belly test").
    fn fed_run(seed: u32) -> GameState {
        let mut g = run_with_leader(seed);
        g.dungeon.as_mut().unwrap().team[0].info.belly = 100_000;
        g
    }

    fn leader_pos(g: &GameState) -> (i16, i16) {
        g.dungeon.as_ref().unwrap().team[0].pos
    }

    fn set_room(g: &mut GameState, x: i32, y: i32, room: u8) {
        let d = g.dungeon.as_mut().unwrap();
        d.floor.tile_mut(x, y).unwrap().room = room;
    }

    #[test]
    fn no_dungeon_blocks_every_command() {
        let mut g = GameState::new(1);
        assert_eq!(g.step(Command::Wait), Outcome::Blocked(Blocked::NoDungeon));
        assert_eq!(
            g.step(Command::Move(Direction::Right)),
            Outcome::Blocked(Blocked::NoDungeon)
        );
        assert!(g.dungeon.is_none());
    }

    #[test]
    fn move_steps_the_leader_and_takes_a_turn() {
        let mut g = run_with_leader(1);
        assert_eq!(g.step(Command::Move(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (6, 5));
        assert_eq!(g.dungeon.as_ref().unwrap().turn, 1);
        assert_eq!(g.step(Command::Move(Direction::DownLeft)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (5, 6));
    }

    #[test]
    fn a_wall_blocks_the_move_and_changes_nothing() {
        let mut g = run_with_leader(1);
        let before = g.clone();
        let d = g.dungeon.as_mut().unwrap();
        d.floor.tile_mut(6, 5).unwrap().terrain = floor::TERRAIN_IMPASSABLE_WALL;
        let before_wall = g.clone();
        assert_eq!(
            g.step(Command::Move(Direction::Right)),
            Outcome::Blocked(Blocked::Wall)
        );
        assert_eq!(g, before_wall);
        assert_ne!(g, before);
    }

    #[test]
    fn the_map_edge_blocks_the_move() {
        let mut g = GameState::new(1);
        let mut leader = monster(0, 0, 8);
        leader.info.is_team_leader = true;
        g.enter_dungeon(open_floor(), vec![leader], 0, &[]).unwrap();
        g.set_speed_stage(MAX_SPEED_STAGE);
        let before = g.clone();
        assert_eq!(
            g.step(Command::Move(Direction::UpLeft)),
            Outcome::Blocked(Blocked::OutOfBounds)
        );
        assert_eq!(g, before);
    }

    #[test]
    fn a_monster_blocks_the_move() {
        let mut g = run_with_leader(1);
        g.dungeon.as_mut().unwrap().wild.push(monster(6, 5, 3));
        let before = g.clone();
        assert_eq!(
            g.step(Command::Move(Direction::Right)),
            Outcome::Blocked(Blocked::Occupied)
        );
        assert_eq!(g, before);
    }

    #[test]
    fn a_run_goes_on_until_a_wall_is_ahead() {
        let mut g = fed_run(1);
        set_terrain(&mut g, 9, 5, floor::TERRAIN_IMPASSABLE_WALL);
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (8, 5));
        assert_eq!(g.dungeon().unwrap().turn(), 3);
    }

    #[test]
    fn a_run_stops_at_a_monster_ahead() {
        let mut g = fed_run(1);
        g.dungeon.as_mut().unwrap().wild.push(monster(8, 5, 3));
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (7, 5));
    }

    #[test]
    fn a_run_stops_for_a_monster_beside_the_next_tile() {
        // (7, 4) is ahead and to the side of the leader at (6, 5): check 6.
        let mut g = fed_run(1);
        g.dungeon.as_mut().unwrap().wild.push(monster(7, 4, 3));
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (6, 5));
        assert_eq!(g.dungeon().unwrap().turn(), 1);
    }

    #[test]
    fn a_run_stops_before_stairs_in_reach() {
        let mut g = fed_run(1);
        set_terrain(&mut g, 8, 5, floor::TERRAIN_FLOOR | floor::TERRAIN_STAIRS);
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (7, 5));
    }

    #[test]
    fn a_run_stops_at_the_edge_of_a_room_from_a_corridor() {
        let mut g = fed_run(1);
        g.dungeon
            .as_mut()
            .unwrap()
            .floor
            .tile_mut(8, 5)
            .unwrap()
            .room = 0;
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (7, 5));
    }

    #[test]
    fn a_run_stops_on_a_natural_junction_in_a_room() {
        // Check 5: the room tile at (6, 5) carries the natural-junction bit. The room block keeps
        // check 9 from firing there.
        let mut g = fed_run(1);
        for y in 4..=6 {
            for x in 4..=7 {
                set_room(&mut g, x, y, 0);
            }
        }
        set_terrain(
            &mut g,
            6,
            5,
            floor::TERRAIN_FLOOR | TERRAIN_NATURAL_JUNCTION,
        );
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (6, 5));
        assert_eq!(g.dungeon().unwrap().turn(), 1);
    }

    #[test]
    fn a_room_run_stops_beside_a_tile_of_another_room() {
        // Check 9: the leader in room 0 has an open cardinal neighbour below it in room 1, not
        // behind it, so the run stops. With that tile in room 0 the run goes on.
        let mut g = fed_run(1);
        for y in 4..=6 {
            for x in 4..=7 {
                set_room(&mut g, x, y, 0);
            }
        }
        set_room(&mut g, 5, 6, 1);
        assert_eq!(g.dungeon().unwrap().run_ahead(Direction::Right), None);
        set_room(&mut g, 5, 6, 0);
        assert_eq!(
            g.dungeon().unwrap().run_ahead(Direction::Right),
            Some((6, 5))
        );
    }

    #[test]
    fn a_corridor_run_stops_beside_a_side_opening() {
        // Check 10: the corridor on row 5 has a gap in its lower wall at (6, 6), with a wall at
        // the corner ahead, (7, 6). The first step lands on (6, 5), beside the gap, and the run
        // stops there. Checks 5 and 9 do not fire: the tiles are not in a room.
        let mut g = fed_run(1);
        for x in 5..=8 {
            set_terrain(&mut g, x, 4, floor::TERRAIN_IMPASSABLE_WALL);
        }
        for x in [5, 7, 8] {
            set_terrain(&mut g, x, 6, floor::TERRAIN_IMPASSABLE_WALL);
        }
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (6, 5));
        assert_eq!(g.dungeon().unwrap().turn(), 1);
    }

    #[test]
    fn a_run_does_not_continue_from_water_under_the_leader() {
        // Check 3: the leader's own tile must be plain ground. A step cannot reach water, so
        // `run_ahead` is called directly. With plain ground under the leader the run goes on.
        let mut g = fed_run(1);
        set_terrain(&mut g, 5, 5, 2);
        assert_eq!(g.dungeon().unwrap().run_ahead(Direction::Right), None);
        set_terrain(&mut g, 5, 5, TERRAIN_FLOOR);
        assert_eq!(
            g.dungeon().unwrap().run_ahead(Direction::Right),
            Some((6, 5))
        );
    }

    #[test]
    fn a_run_is_one_step_with_an_empty_belly() {
        let mut g = run_with_leader(1);
        g.dungeon.as_mut().unwrap().team[0].info.belly = 0;
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (6, 5));
        assert_eq!(g.dungeon().unwrap().turn(), 1);
    }

    #[test]
    fn a_run_stops_when_the_belly_runs_out() {
        // 0.2 of belly: the first step leaves 0.1, the second empties it and stops the run.
        let mut g = fed_run(1);
        g.set_speed_stage(1);
        g.dungeon.as_mut().unwrap().team[0].info.belly = 200;
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (7, 5));
        assert!(g.dungeon().unwrap().team()[0].info.belly_empty);
    }

    #[test]
    fn a_move_into_a_team_ally_swaps_places_and_the_ally_faces_back() {
        let mut g = run_with_leader(1);
        g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
        assert_eq!(g.step(Command::Move(Direction::Right)), Outcome::Applied);
        let team = g.dungeon().unwrap().team();
        assert_eq!((team[0].pos, team[1].pos), ((6, 5), (5, 5)));
        // Right is 2; (2 + 4) & 7 is 6, Left.
        assert_eq!(team[1].info.direction, 6);
        assert_eq!(g.dungeon().unwrap().turn(), 1);
    }

    #[test]
    fn a_leader_swap_costs_the_partner_one_end_of_turn_draw_and_no_move() {
        let mut g = run_with_leader(1);
        g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
        // The same turn with no partner: the swap pass's draw is the only difference.
        let mut alone = g.clone();
        alone.dungeon.as_mut().unwrap().team.truncate(1);
        assert_eq!(g.step(Command::Move(Direction::Right)), Outcome::Applied);
        assert_eq!(
            alone.step(Command::Move(Direction::Right)),
            Outcome::Applied
        );
        let (d, mut expected) = (g.dungeon().unwrap(), alone.dungeon().unwrap().rng);
        expected.int(100);
        assert_eq!(d.rng, expected);
        // On the leader's old tile, not moved again by the team loop that turn.
        assert_eq!(d.team()[1].pos, (5, 5));
    }

    #[test]
    fn a_team_ally_on_water_is_not_swapped_with() {
        let mut g = run_with_leader(1);
        g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
        set_terrain(&mut g, 6, 5, 2);
        let before = g.clone();
        assert_eq!(
            g.step(Command::Move(Direction::Right)),
            Outcome::Blocked(Blocked::Terrain)
        );
        assert_eq!(g, before);
    }

    #[test]
    fn a_run_stops_when_standing_on_an_item_or_trap() {
        // Check 2: stepping onto an item during a run does not pick it up, and check 2 stops
        // the run on that tile.
        let mut g = fed_run(1);
        g.dungeon
            .as_mut()
            .unwrap()
            .items
            .spawn((6, 5), Item::new(0x41, 1));
        assert_eq!(g.step(Command::Run(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (6, 5));
        assert!(g.dungeon().unwrap().floor_item_at((6, 5)).is_some());

        // An unseen trap on the leader's own tile also stops `run_ahead` via check 2.
        let mut trap_run = fed_run(1);
        trap_run
            .dungeon
            .as_mut()
            .unwrap()
            .traps
            .list
            .push(traps::Trap {
                id: traps::id::WONDER,
                pos: (5, 5),
                by: traps::by::NATURAL,
                seen: false,
            });
        assert_eq!(
            trap_run.dungeon().unwrap().run_ahead(Direction::Right),
            None
        );
    }

    #[test]
    fn a_run_stops_for_items_except_behind_the_leader() {
        // Check 7: items in the 5 non-behind directions (dir-2..=dir+2) stop `run_ahead`; items
        // on the 3 tiles behind (dir+3..=dir+5) do not.
        for steps in [6, 7, 0, 1, 2] {
            let mut g = fed_run(1);
            let (ddx, ddy) = turned(Direction::Right, steps).delta();
            let pos = (5 + ddx as i16, 5 + ddy as i16);
            g.dungeon
                .as_mut()
                .unwrap()
                .items
                .spawn(pos, Item::new(0x41, 1));
            assert_eq!(
                g.dungeon().unwrap().run_ahead(Direction::Right),
                None,
                "item at {pos:?} (steps={steps}) should stop run"
            );
        }
        for steps in [3, 4, 5] {
            let mut g = fed_run(1);
            let (ddx, ddy) = turned(Direction::Right, steps).delta();
            let pos = (5 + ddx as i16, 5 + ddy as i16);
            g.dungeon
                .as_mut()
                .unwrap()
                .items
                .spawn(pos, Item::new(0x41, 1));
            assert_eq!(
                g.dungeon().unwrap().run_ahead(Direction::Right),
                Some((6, 5)),
                "item behind at {pos:?} (steps={steps}) should not stop run"
            );
        }
    }

    #[test]
    fn a_run_checks_visible_traps_in_cross_or_full_neighborhood() {
        // Unseen traps never trigger check 8 (cardinal or diagonal).
        for pos in [(6, 5), (6, 4), (4, 6)] {
            let mut g = fed_run(1);
            g.dungeon.as_mut().unwrap().traps.list.push(traps::Trap {
                id: traps::id::WONDER,
                pos,
                by: traps::by::NATURAL,
                seen: false,
            });
            assert_eq!(
                g.dungeon().unwrap().run_ahead(Direction::Right),
                Some((6, 5))
            );
            assert_eq!(
                g.dungeon().unwrap().run_ahead(Direction::UpRight),
                Some((6, 4))
            );
        }

        // Cardinal heading: seen traps on cross tiles stop the run; corners do not.
        for pos in [(6, 5), (5, 4), (4, 5), (5, 6)] {
            let mut g = fed_run(1);
            g.dungeon.as_mut().unwrap().traps.list.push(traps::Trap {
                id: traps::id::WONDER,
                pos,
                by: traps::by::NATURAL,
                seen: true,
            });
            assert_eq!(
                g.dungeon().unwrap().run_ahead(Direction::Right),
                None,
                "seen cardinal trap at {pos:?} should stop cardinal run"
            );
        }
        for pos in [(6, 4), (6, 6), (4, 6), (4, 4)] {
            let mut g = fed_run(1);
            g.dungeon.as_mut().unwrap().traps.list.push(traps::Trap {
                id: traps::id::WONDER,
                pos,
                by: traps::by::NATURAL,
                seen: true,
            });
            assert_eq!(
                g.dungeon().unwrap().run_ahead(Direction::Right),
                Some((6, 5)),
                "seen corner trap at {pos:?} should not stop cardinal run"
            );
        }

        // Diagonal heading: seen traps on any of the 8 neighbors (including corners) stop the run.
        for steps in 0..8 {
            let mut g = fed_run(1);
            let (ddx, ddy) = turned(Direction::UpRight, steps).delta();
            let pos = (5 + ddx as i16, 5 + ddy as i16);
            g.dungeon.as_mut().unwrap().traps.list.push(traps::Trap {
                id: traps::id::WONDER,
                pos,
                by: traps::by::NATURAL,
                seen: true,
            });
            assert_eq!(
                g.dungeon().unwrap().run_ahead(Direction::UpRight),
                None,
                "seen trap at {pos:?} should stop diagonal run"
            );
        }
    }

    #[test]
    fn ally_swap_enforces_status_preconditions() {
        let check_blocked = |mutate: fn(&mut Monster, &mut Monster)| {
            let mut g = run_with_leader(1);
            g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
            let team = &mut g.dungeon.as_mut().unwrap().team;
            let (first, rest) = team.split_first_mut().unwrap();
            mutate(first, &mut rest[0]);
            let before = g.clone();
            assert_eq!(
                g.step(Command::Move(Direction::Right)),
                Outcome::Blocked(Blocked::Occupied)
            );
            assert_eq!(g, before);
        };
        let check_allowed = |mutate: fn(&mut Monster, &mut Monster)| {
            let mut g = run_with_leader(1);
            g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
            let team = &mut g.dungeon.as_mut().unwrap().team;
            let (first, rest) = team.split_first_mut().unwrap();
            mutate(first, &mut rest[0]);
            assert_eq!(g.step(Command::Move(Direction::Right)), Outcome::Applied);
            let team = g.dungeon().unwrap().team();
            assert_eq!((team[0].pos, team[1].pos), ((6, 5), (5, 5)));
        };

        // Sleep (`+0x99`): 1 blocks; 0, 2, 4 allow. A sleeping leader skips its command in
        // `apply_input` before `leader_target`, so check `leader_target` directly for the leader
        // and `step` for the ally.
        {
            let mut g = run_with_leader(1);
            g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
            g.dungeon.as_mut().unwrap().team[0].info.status.sleep = status::SLEEP;
            assert_eq!(
                g.dungeon().unwrap().leader_target(Direction::Right),
                Err(Blocked::Occupied)
            );
            for ok_sleep in [0, 2, 4] {
                g.dungeon.as_mut().unwrap().team[0].info.status.sleep = ok_sleep;
                assert_eq!(
                    g.dungeon().unwrap().leader_target(Direction::Right),
                    Ok((6, 5))
                );
            }
        }
        check_blocked(|_, a| a.info.status.sleep = status::SLEEP);
        check_allowed(|_, a| a.info.status.sleep = 2);
        check_allowed(|_, a| a.info.status.sleep = 4);

        // Confusion (`+0xAC == 2`): 2 blocks; 1 (flinch) allows.
        check_blocked(|l, _| l.info.status.cringe = status::CONFUSED);
        check_blocked(|_, a| a.info.status.cringe = status::CONFUSED);
        check_allowed(|l, a| {
            l.info.status.cringe = status::FLINCH;
            a.info.status.cringe = status::FLINCH;
        });

        // Frozen (`+0xA0`): 1, 2, 3, 4, 5, 7 block; 6 (petrified) allows.
        for code in [1, 2, 3, 4, 5, 7] {
            let mut g = run_with_leader(1);
            g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
            g.dungeon.as_mut().unwrap().team[0].info.status.frozen = code;
            assert_eq!(
                g.step(Command::Move(Direction::Right)),
                Outcome::Blocked(Blocked::Occupied),
                "leader frozen={code} should block swap"
            );

            let mut g = run_with_leader(1);
            g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
            g.dungeon.as_mut().unwrap().team[1].info.status.frozen = code;
            assert_eq!(
                g.step(Command::Move(Direction::Right)),
                Outcome::Blocked(Blocked::Occupied),
                "ally frozen={code} should block swap"
            );
        }
        check_allowed(|l, a| {
            l.info.status.frozen = 6;
            a.info.status.frozen = 6;
        });

        // Bide / charge (`+0xAE` in `2..=10` on ally): blocks; `status::ENRAGED` (`0xC`) allows.
        for code in 2..=10 {
            let mut g = run_with_leader(1);
            g.dungeon.as_mut().unwrap().team.push(monster(6, 5, 8));
            g.dungeon.as_mut().unwrap().team[1].info.status.enraged = code;
            assert_eq!(
                g.step(Command::Move(Direction::Right)),
                Outcome::Blocked(Blocked::Occupied),
                "ally enraged={code} should block swap"
            );
        }
        check_allowed(|_, a| a.info.status.enraged = status::ENRAGED);
    }

    #[test]
    fn an_empty_team_has_no_leader_to_move() {
        let mut g = GameState::new(1);
        g.enter_dungeon(open_floor(), Vec::new(), 0, &[]).unwrap();
        g.set_speed_stage(MAX_SPEED_STAGE);
        assert_eq!(
            g.step(Command::Move(Direction::Up)),
            Outcome::Blocked(Blocked::NoLeader)
        );
        // Waiting does not need a leader.
        assert_eq!(g.step(Command::Wait), Outcome::Applied);
    }

    #[test]
    fn wait_only_advances_the_turn() {
        let mut g = run_with_leader(1);
        let before_pos = leader_pos(&g);
        assert_eq!(g.step(Command::Wait), Outcome::Applied);
        assert_eq!(leader_pos(&g), before_pos);
        assert_eq!(g.dungeon.as_ref().unwrap().turn, 1);
    }

    #[test]
    fn a_move_takes_the_leaders_turn_in_its_gated_fractional_turn() {
        // Stage 1 acts in fractional turns 3, 7, ...: a move from turn 0 runs turns 0 to 3,
        // steps the leader, runs its end-of-turn at the weather step of turn 6, and leaves the
        // counter on 7, the leader's next gate.
        let mut g = run_with_leader(1);
        g.set_speed_stage(1);
        assert_eq!(g.step(Command::Move(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (6, 5));
        let d = g.dungeon.as_ref().unwrap();
        assert_eq!((d.fractional_turn(), d.turn()), (7, 1));
    }

    #[test]
    fn a_refused_move_takes_no_time() {
        let mut g = run_with_leader(1);
        g.set_speed_stage(1);
        set_terrain(&mut g, 6, 5, floor::TERRAIN_IMPASSABLE_WALL);
        let before = g.clone();
        assert_eq!(
            g.step(Command::Move(Direction::Right)),
            Outcome::Blocked(Blocked::Wall)
        );
        assert_eq!(g, before);
        assert_eq!(g.dungeon().unwrap().fractional_turn(), 0);
    }

    /// A run whose leader has no counters and no stage set, with the given species speed.
    fn fresh_leader(leader_speed: i32) -> GameState {
        let mut l = monster(5, 5, 8);
        l.info.is_team_leader = true;
        GameState::in_dungeon(1, open_floor(), vec![l], leader_speed).unwrap()
    }

    #[test]
    fn a_fresh_leaders_stage_is_its_species_speed_clamped() {
        for (speed, expected) in [(0, 0), (1, 1), (2, 2), (5, MAX_SPEED_STAGE), (-3, 0)] {
            let g = fresh_leader(speed);
            assert_eq!(
                g.dungeon().unwrap().leader_stage(),
                expected,
                "speed {speed}"
            );
        }
    }

    #[test]
    fn the_speed_counters_raise_and_lower_the_stage() {
        // `CalcSpeedStage`: species speed 2, plus one per nonzero speed-up counter, minus one
        // per nonzero speed-down counter, clamped to 0 to 4.
        let stage = |up: [u8; 5], down: [u8; 5]| {
            let mut l = monster(5, 5, 8);
            l.info.is_team_leader = true;
            l.info.speed_up = up;
            l.info.speed_down = down;
            GameState::in_dungeon(1, open_floor(), vec![l], 2)
                .unwrap()
                .dungeon()
                .unwrap()
                .leader_stage()
        };
        assert_eq!(stage([0; 5], [0; 5]), 2);
        assert_eq!(stage([7, 0, 0, 0, 0], [0; 5]), 3);
        assert_eq!(stage([1, 1, 0, 0, 0], [0; 5]), 4);
        assert_eq!(stage([1, 1, 1, 1, 1], [0; 5]), MAX_SPEED_STAGE);
        assert_eq!(stage([0; 5], [1, 0, 0, 0, 0]), 1);
        assert_eq!(stage([0; 5], [1; 5]), 0);
        assert_eq!(stage([1, 1, 0, 0, 0], [1, 0, 0, 0, 0]), 3);
    }

    #[test]
    fn a_fresh_leader_acts_without_a_caller_setting_its_stage() {
        let mut g = fresh_leader(1);
        // Stage 1 acts in fractional turn 3, so the first wait leaves the counter on 7, the next gate.
        assert_eq!(g.step(Command::Wait), Outcome::Applied);
        assert_eq!(g.dungeon().unwrap().fractional_turn(), 7);
        assert_eq!(g.step(Command::Move(Direction::Right)), Outcome::Applied);
        assert_eq!(leader_pos(&g), (6, 5));
    }

    #[test]
    fn a_stage_the_caller_sets_overrides_the_computed_one() {
        let mut g = fresh_leader(2);
        g.set_speed_stage(0);
        assert_eq!(g.dungeon().unwrap().speed_stage(), Some(0));
        assert_eq!(g.dungeon().unwrap().leader_stage(), 0);
    }

    #[test]
    fn the_leader_speed_and_counters_survive_a_snapshot() {
        let mut l = monster(5, 5, 8);
        l.info.is_team_leader = true;
        l.info.speed_up = [2, 0, 0, 0, 0];
        let g = GameState::in_dungeon(1, open_floor(), vec![l], 2).unwrap();
        let back = GameState::restore(&g.snapshot()).unwrap();
        assert_eq!(back, g);
        assert_eq!(back.dungeon().unwrap().leader_stage(), 3);
    }

    #[test]
    fn the_speed_stage_is_clamped_to_the_fastest() {
        let mut g = run_with_leader(1);
        g.set_speed_stage(9);
        assert_eq!(g.dungeon().unwrap().speed_stage(), Some(MAX_SPEED_STAGE));
    }

    #[test]
    fn unmodelled_commands_are_valid_and_change_nothing() {
        let mut g = run_with_leader(1);
        let before = g.clone();
        for c in [
            Command::Attack(Direction::Down),
            Command::UseMove {
                slot: 2,
                direction: Some(Direction::Up),
            },
            Command::Menu(MenuAction::Confirm),
        ] {
            assert_eq!(g.step(c), Outcome::NotModelled, "{c:?}");
        }
        // Using an item is modelled: an empty slot is refused with no change.
        assert_eq!(
            g.step(Command::UseItem { slot: 0 }),
            Outcome::Blocked(Blocked::NoItem)
        );
        assert_eq!(g, before);
    }

    #[test]
    fn oversized_teams_are_refused() {
        let mut g = GameState::new(1);
        let team = (0..5).map(|i| monster(i, 5, 1)).collect();
        assert_eq!(
            g.enter_dungeon(open_floor(), team, 0, &[]),
            Err(StateError::TeamTooLarge(5))
        );
        assert!(g.dungeon.is_none());
    }

    #[test]
    fn the_floor_seed_comes_from_the_preseed() {
        let mut a = GameState::new(0x12_3457);
        let mut b = GameState::new(0x12_3457);
        a.enter_dungeon(open_floor(), Vec::new(), 0, &[]).unwrap();
        b.enter_dungeon(open_floor(), Vec::new(), 0, &[]).unwrap();
        assert_eq!(a, b);
        // A second floor takes the next seed, so its generator differs.
        let first = a.dungeon.as_ref().unwrap().rng.state();
        a.enter_dungeon(open_floor(), Vec::new(), 0, &[]).unwrap();
        assert_ne!(a.dungeon.as_ref().unwrap().rng.state(), first);
    }

    /// `n` floors of layout 1 with no items or monsters, after the placeholder at index 0: the
    /// floor count is `n + 1`. Floor `i` has room density `i`, so the floors differ.
    fn records(n: usize) -> Vec<FloorRecord> {
        let mut out = vec![[0u8; FLOOR_PROPERTIES]];
        for i in 1..=n {
            let mut floor = [0u8; FLOOR_PROPERTIES];
            floor[0] = 1;
            floor[1] = u8::try_from(i).expect("few floors");
            out.push(floor);
        }
        out
    }

    /// A run's floor for the layout comparisons: the arrival reveal is undone. Every tile must
    /// carry no marker outside the reveal bits (a stairs or trap marker left by generation would
    /// fail here); the reveal bits (0 and 1) are then cleared, and the rooms' revealed flags too.
    // The reveal bits also carry the item marker (bit 1); the item case is checked on its own in
    // `visibility::entry_clears_the_markers_and_builds_the_room_table_from_the_tiles`.
    fn layout_of(floor: &Floor) -> Floor {
        let mut out = floor.clone();
        for room in &mut out.rooms {
            room.revealed = false;
        }
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if let Some(t) = out.tile_mut(x as i32, y as i32) {
                    assert_eq!(
                        t.spawn_or_visibility & !(REVEALED_BIT | LIT_BIT),
                        0,
                        "a generation marker survived the entry at ({x}, {y})"
                    );
                    t.spawn_or_visibility = 0;
                }
            }
        }
        out
    }

    /// A generated floor after the entry step, in the form [`layout_of`] compares: no markers, and
    /// the room table built from its tiles.
    fn expected_layout(floor: &Floor) -> Floor {
        let mut out = floor.clone();
        crate::visibility::enter_floor(&mut out);
        layout_of(&out)
    }

    /// Floor `n` of the run `seed`, built the way the stairs build it: the chain's `n`th seed,
    /// the fixed draws, then `GenerateFloor`. Returns the floor, the generator after it, and the
    /// generator's stairs.
    fn chained_floor(seed: u32, recs: &[FloorRecord], n: usize) -> (Floor, DungeonRng, GenState) {
        chained_floor_with(seed, &recs[n], n)
    }

    /// [`chained_floor`] with the floor's record given directly, so a test can build floor `n`
    /// from another floor's record.
    fn chained_floor_with(
        seed: u32,
        record: &FloorRecord,
        n: usize,
    ) -> (Floor, DungeonRng, GenState) {
        let mut preseed = DungeonPreseed::new(seed);
        let mut floor_seed = 0;
        for _ in 0..n {
            floor_seed = preseed.next_floor_seed();
        }
        let mut rng = DungeonRng::new(floor_seed);
        for _ in 0..FLOOR_ENTRY_STEPS {
            rng.next_u16();
        }
        let mut floor = Floor::new();
        let mut g = GenState::default();
        generate_floor(
            &properties_from_record(record),
            false,
            &mut floor,
            &mut rng,
            &mut g,
            &mut PortedSteps::default(),
            false,
        )
        .unwrap();
        // The floor items draw next, on the same generator (`02144714`).
        spawn_floor_items(&floor, &ItemTables::new(), &mut rng);
        (floor, rng, g)
    }

    /// A run on floor 1 of `seed`, with the leader on the floor's start.
    fn first_floor_run(seed: u32, recs: Vec<FloorRecord>) -> GameState {
        let (floor, _, g) = chained_floor(seed, &recs, 1);
        let mut leader = monster(g.stairs_a.0, g.stairs_a.1, 8);
        leader.info.is_team_leader = true;
        let mut st = GameState::new(seed).with_floors(recs);
        st.enter_dungeon(floor, vec![leader], 0, &[]).unwrap();
        st.set_speed_stage(MAX_SPEED_STAGE);
        st
    }

    #[test]
    fn floor_records_given_at_construction_apply_to_the_first_floor() {
        let mut recs: Vec<FloorRecord> = vec![[0; FLOOR_PROPERTIES]; 3];
        recs[1][0x06] = 5;
        let (floor, _, g) = chained_floor(7, &recs, 1);
        let mut leader = monster(g.stairs_a.0, g.stairs_a.1, 8);
        leader.info.is_team_leader = true;
        let st = GameState::in_dungeon_with_floors(7, recs.clone(), floor, vec![leader], 0, &[])
            .unwrap();
        assert_eq!(st.floors(), recs.as_slice());
        assert_eq!(st.dungeon().unwrap().enemy_density, 5);
    }

    /// Makes the leader's next input take the stairs it is standing on. The walk test below
    /// does this by walking; the others skip the walk.
    fn stand_on_stairs(st: &mut GameState) {
        st.dungeon.as_mut().unwrap().stairs_pending = true;
    }

    /// The moves from `from` to `to` over ordinary ground, by breadth-first search with the
    /// corner rule. Test-only: the moves are then checked by `step`.
    fn walk_path(floor: &Floor, from: (i32, i32), to: (i32, i32)) -> Vec<Direction> {
        const DIRS: [Direction; 8] = [
            Direction::Down,
            Direction::DownRight,
            Direction::Right,
            Direction::UpRight,
            Direction::Up,
            Direction::UpLeft,
            Direction::Left,
            Direction::DownLeft,
        ];
        let open = |x: i32, y: i32| {
            floor.tile(x, y).is_some_and(|t| {
                t.terrain & floor::TERRAIN_IMPASSABLE_WALL == 0
                    && t.terrain & floor::TERRAIN_TYPE_MASK == TERRAIN_NORMAL
            })
        };
        let mut came_from: std::collections::BTreeMap<(i32, i32), ((i32, i32), Direction)> =
            std::collections::BTreeMap::new();
        let mut seen = std::collections::BTreeSet::from([from]);
        let mut queue = std::collections::VecDeque::from([from]);
        while let Some(p) = queue.pop_front() {
            for dir in DIRS {
                let (dx, dy) = dir.delta();
                let q = (p.0 + dx, p.1 + dy);
                let corner_ok = dx == 0 || dy == 0 || (open(p.0 + dx, p.1) && open(p.0, p.1 + dy));
                if open(q.0, q.1) && corner_ok && seen.insert(q) {
                    came_from.insert(q, (p, dir));
                    queue.push_back(q);
                }
            }
        }
        let mut path = Vec::new();
        let mut at = to;
        while at != from {
            let (prev, dir) = *came_from.get(&at).expect("the stairs are reachable");
            path.push(dir);
            at = prev;
        }
        path.reverse();
        path
    }

    #[test]
    fn a_scripted_walk_to_the_stairs_takes_them_to_floor_2() {
        let seed = 0x0055_5557;
        let recs = records(3);
        let (_, _, g1) = chained_floor(seed, &recs, 1);
        let mut st = first_floor_run(seed, recs.clone());
        let from = g1.stairs_a;
        let to = g1.stairs_b;
        let path = walk_path(
            st.dungeon().unwrap().floor(),
            (from.0.into(), from.1.into()),
            (to.0.into(), to.1.into()),
        );
        assert!(!path.is_empty(), "the stairs are not on the leader's start");
        for dir in path {
            assert_eq!(st.step(Command::Move(dir)), Outcome::Applied);
        }
        let d = st.dungeon().unwrap();
        assert_eq!(d.team()[0].pos, to, "the leader stands on the stairs");
        assert!(d.stairs_pending(), "the step set the stairs flag");
        assert_eq!(
            d.floor()
                .tile(i32::from(to.0), i32::from(to.1))
                .map(|t| t.terrain & floor::TERRAIN_STAIRS),
            Some(floor::TERRAIN_STAIRS)
        );

        // The leader's next input is the stairs action.
        assert_eq!(st.step(Command::Wait), Outcome::NextFloor);
        assert_eq!(st.floors_entered(), 2);
        let (floor2, rng2, g2) = chained_floor(seed, &recs, 2);
        let d = st.dungeon().unwrap();
        assert_eq!(
            layout_of(d.floor()),
            expected_layout(&floor2),
            "floor 2 is generated from the chain's second seed"
        );
        // Floor 2 takes record 2, not record 1 (an off-by-one in `take_stairs` would pass the
        // check above only if the two records made the same floor).
        let (floor2_from_record_1, _, _) = chained_floor_with(seed, &recs[1], 2);
        assert_ne!(
            layout_of(d.floor()),
            expected_layout(&floor2_from_record_1),
            "floor 2 is built from record 2, not record 1"
        );
        assert_eq!(
            d.rng(),
            &rng2,
            "the floor generator is left where generation left it"
        );
        assert_eq!(
            d.team()[0].pos,
            g2.stairs_a,
            "the leader starts on floor 2's start"
        );
        assert_eq!(
            (d.turn(), d.fractional_turn(), d.stairs_pending()),
            (0, 0, false)
        );
    }

    #[test]
    fn the_bag_and_held_items_go_to_the_next_floor_and_survive_the_clear() {
        let seed = 0x0007_7777;
        let mut st = first_floor_run(seed, records(2));
        {
            let d = st.dungeon.as_mut().unwrap();
            d.items.bag.slots[0] = Item::new(0x40, 3);
            d.items.bag.money = 500;
            d.items.held[0] = Item::new(0x41, 1);
        }
        stand_on_stairs(&mut st);
        assert_eq!(st.step(Command::Wait), Outcome::NextFloor);
        let d = st.dungeon().unwrap();
        assert_eq!(d.bag().slots[0], Item::new(0x40, 3));
        assert_eq!(d.bag().money, 500);
        assert_eq!(d.held_item(0), Some(Item::new(0x41, 1)));
        // The new floor's items are its own: none carried over.
        assert!(
            d.floor_items()
                .iter()
                .flatten()
                .all(|f| f.item != Item::new(0x40, 3))
        );
        stand_on_stairs(&mut st);
        assert_eq!(st.step(Command::Wait), Outcome::DungeonCleared);
        assert_eq!(st.bag().money, 500);
        assert_eq!(st.bag().slots[0], Item::new(0x40, 3));
    }

    #[test]
    fn two_floors_in_a_row_match_separate_generation_and_the_last_floor_clears() {
        let seed = 0x0031_4159;
        let recs = records(3);
        let mut st = first_floor_run(seed, recs.clone());
        for n in [2, 3] {
            stand_on_stairs(&mut st);
            assert_eq!(st.step(Command::Wait), Outcome::NextFloor, "to floor {n}");
            let (floor, rng, _) = chained_floor(seed, &recs, n);
            let d = st.dungeon().unwrap();
            assert_eq!(layout_of(d.floor()), expected_layout(&floor), "floor {n}");
            assert_eq!(d.rng(), &rng, "floor {n} generator");
        }
        // Floor 3 is the last: its stairs clear the dungeon.
        stand_on_stairs(&mut st);
        assert_eq!(st.step(Command::Wait), Outcome::DungeonCleared);
        assert!(st.dungeon().is_none());
        assert_eq!(st.floors_entered(), 3);
        assert_eq!(st.step(Command::Wait), Outcome::Blocked(Blocked::NoDungeon));
    }

    #[test]
    fn the_leader_and_the_team_carry_their_stats_to_the_next_floor() {
        let seed = 0x0042_4243;
        let recs = records(2);
        let mut st = first_floor_run(seed, recs);
        let mut ally = monster(1, 1, 6);
        ally.info.hp = 9;
        st.dungeon.as_mut().unwrap().team.push(ally);
        {
            let leader = &mut st.dungeon.as_mut().unwrap().team[0].info;
            leader.hp = 17;
            leader.belly = 42_000;
            leader.level = 9;
            leader.regen_speed = 200;
        }
        stand_on_stairs(&mut st);
        assert_eq!(st.step(Command::Wait), Outcome::NextFloor);
        let team = st.dungeon().unwrap().team();
        assert_eq!(team.len(), 2);
        // No step is pending (the flag was set by hand), so the stairs turn ticks no end-of-turn
        // and the regeneration accumulator stays under its speed: HP and belly carry unchanged.
        assert_eq!((team[0].info.hp, team[0].info.level), (17, 9));
        assert_eq!(team[0].info.belly, 42_000);
        assert_eq!((team[1].info.hp, team[1].info.level), (9, 6));
        assert_ne!(team[1].pos, team[0].pos, "the members do not share a tile");
    }

    #[test]
    fn a_run_with_no_floor_data_clears_at_its_first_stairs() {
        let mut leader = monster(5, 5, 8);
        leader.info.is_team_leader = true;
        let mut st = GameState::new(0x0007_0007);
        st.enter_dungeon(open_floor(), vec![leader], 0, &[])
            .unwrap();
        stand_on_stairs(&mut st);
        assert_eq!(st.step(Command::Wait), Outcome::DungeonCleared);
    }

    #[test]
    fn the_floors_and_the_stairs_flag_survive_a_snapshot() {
        let seed = 0x0008_1111;
        let mut st = first_floor_run(seed, records(2));
        stand_on_stairs(&mut st);
        let text = serde_json::to_string(&st.snapshot()).unwrap();
        let back: Snapshot = serde_json::from_str(&text).unwrap();
        // The floor items are not in the snapshot (the trace harness builds it), so the resume
        // brings them back.
        let mut restored = GameState::restore_with(&back, &st.resume()).unwrap();
        assert_eq!(restored, st);
        assert_eq!(restored.step(Command::Wait), st.step(Command::Wait));
        assert_eq!(restored, st);
    }

    fn set_terrain(g: &mut GameState, x: i32, y: i32, terrain: u16) {
        let d = g.dungeon.as_mut().unwrap();
        d.floor.tile_mut(x, y).unwrap().terrain = terrain;
    }

    #[test]
    fn a_plain_wall_blocks_ordinary_ground_rules() {
        // Terrain 0 is an ordinary wall without the 0x10 flag: regular monsters may not enter.
        let mut g = run_with_leader(1);
        set_terrain(&mut g, 6, 5, 0);
        let before = g.clone();
        assert_eq!(
            g.step(Command::Move(Direction::Right)),
            Outcome::Blocked(Blocked::Terrain)
        );
        assert_eq!(g, before);
    }

    #[test]
    fn water_and_lava_block_a_regular_monster() {
        // Terrain type 2 (secondary, water or lava) is not NORMAL.
        let mut g = run_with_leader(1);
        set_terrain(&mut g, 6, 5, 2);
        assert_eq!(
            g.step(Command::Move(Direction::Right)),
            Outcome::Blocked(Blocked::Terrain)
        );
    }

    #[test]
    fn a_diagonal_cannot_cut_a_wall_corner() {
        // Leader at (5, 5); the diagonal target (6, 6) is open, but (6, 5) is a wall.
        let mut g = run_with_leader(1);
        set_terrain(&mut g, 6, 5, 0);
        let before = g.clone();
        assert_eq!(
            g.step(Command::Move(Direction::DownRight)),
            Outcome::Blocked(Blocked::CornerCut)
        );
        assert_eq!(g, before);
        // The other orthogonal neighbour blocks too.
        let mut g = run_with_leader(1);
        set_terrain(&mut g, 5, 6, 0);
        assert_eq!(
            g.step(Command::Move(Direction::DownRight)),
            Outcome::Blocked(Blocked::CornerCut)
        );
    }

    #[test]
    fn a_diagonal_is_allowed_when_both_sides_are_open() {
        let mut g = run_with_leader(1);
        assert_eq!(
            g.step(Command::Move(Direction::DownRight)),
            Outcome::Applied
        );
        assert_eq!(leader_pos(&g), (6, 6));
    }

    #[test]
    fn a_wall_on_the_far_side_blocks_a_diagonal_too() {
        // Leader at (0, 1) moving up-right to (1, 0): the orthogonal (1, 1) is a wall.
        let mut g = GameState::in_dungeon(
            1,
            open_floor(),
            {
                let mut l = monster(0, 1, 8);
                l.info.is_team_leader = true;
                vec![l]
            },
            0,
        )
        .unwrap();
        g.set_speed_stage(MAX_SPEED_STAGE);
        set_terrain(&mut g, 1, 1, 0);
        assert_eq!(
            g.step(Command::Move(Direction::UpRight)),
            Outcome::Blocked(Blocked::CornerCut)
        );
    }

    #[test]
    fn directions_follow_the_game_table() {
        let order = [
            Direction::Down,
            Direction::DownRight,
            Direction::Right,
            Direction::UpRight,
            Direction::Up,
            Direction::UpLeft,
            Direction::Left,
            Direction::DownLeft,
        ];
        let deltas: Vec<(i32, i32)> = order.iter().map(|d| d.delta()).collect();
        assert_eq!(
            deltas,
            vec![
                (0, 1),
                (1, 1),
                (1, 0),
                (1, -1),
                (0, -1),
                (-1, -1),
                (-1, 0),
                (-1, 1)
            ]
        );
    }

    /// Plays `count` commands drawn from a generator seeded with `seed`, on a fixed setup.
    fn play(seed: u32, count: usize) -> (Snapshot, Vec<Outcome>) {
        let mut g = GameState::new(seed);
        let mut leader = monster(10, 10, 8);
        leader.info.is_team_leader = true;
        let mut team = vec![leader];
        team.push(monster(4, 4, 6));
        g.enter_dungeon(open_floor(), team, 0, &[]).unwrap();
        g.set_speed_stage(MAX_SPEED_STAGE);
        if let Some(d) = g.dungeon.as_mut() {
            d.wild.push(monster(20, 12, 3));
            d.wild.push(monster(30, 20, 4));
        }
        let mut pick = GlobalRng::from_state(seed ^ 0x9E37_79B9);
        let mut outcomes = Vec::with_capacity(count);
        for _ in 0..count {
            let dir = [
                Direction::Down,
                Direction::DownRight,
                Direction::Right,
                Direction::UpRight,
                Direction::Up,
                Direction::UpLeft,
                Direction::Left,
                Direction::DownLeft,
            ][pick.int(8) as usize];
            let command = match pick.int(10) {
                0..=5 => Command::Move(dir),
                6 => Command::Wait,
                7 => Command::Attack(dir),
                8 => Command::UseItem { slot: 1 },
                _ => Command::Menu(MenuAction::Down),
            };
            outcomes.push(g.step(command));
        }
        (g.snapshot(), outcomes)
    }

    #[test]
    fn same_seed_and_commands_give_the_same_state() {
        let (a, out_a) = play(0xC0FF_EE01, 400);
        let (b, out_b) = play(0xC0FF_EE01, 400);
        assert_eq!(a, b);
        assert_eq!(out_a, out_b);
        // Not vacuous: the moves did something, and another seed plays differently.
        assert!(out_a.contains(&Outcome::Applied));
        let (c, _) = play(0xC0FF_EE02, 400);
        assert_ne!(a, c);
    }

    /// Random commands on random floors never leave the run stuck (#softlock): after every
    /// step the leader stands on ground inside the floor, Wait still takes a turn while a
    /// dungeon is loaded, and once the run ends every command is refused with `NoDungeon`.
    #[test]
    fn random_play_never_leaves_the_run_stuck() {
        use crate::floor::{TERRAIN_STAIRS, TERRAIN_TYPE_MASK};
        const DIRS: [Direction; 8] = [
            Direction::Down,
            Direction::DownRight,
            Direction::Right,
            Direction::UpRight,
            Direction::Up,
            Direction::UpLeft,
            Direction::Left,
            Direction::DownLeft,
        ];
        let mut ended = 0;
        for seed in 0..64u32 {
            let mut pick = GlobalRng::from_state(seed.wrapping_mul(0x9E37_79B9) | 1);
            // Open ground with random walls and one stairs tile; the leader's tile stays open.
            let mut floor = open_floor();
            for _ in 0..300 {
                let (x, y) = (pick.int(WIDTH as i32), pick.int(HEIGHT as i32));
                if (x, y) != (10, 10) {
                    floor.tile_mut(x, y).unwrap().terrain = 0;
                }
            }
            floor.tile_mut(12, 10).unwrap().terrain = TERRAIN_FLOOR | TERRAIN_STAIRS;
            let mut leader = monster(10, 10, 8);
            leader.info.is_team_leader = true;
            leader.info.belly = 100_000;
            let mut g = GameState::new(seed);
            g.enter_dungeon(floor, vec![leader, monster(11, 11, 6)], 0, &[])
                .unwrap();
            g.set_speed_stage(MAX_SPEED_STAGE);
            g.dungeon.as_mut().unwrap().wild.push(monster(14, 10, 3));

            for _ in 0..500 {
                let dir = DIRS[pick.int(8) as usize];
                let command = match pick.int(12) {
                    0..=4 => Command::Move(dir),
                    5 => Command::Run(dir),
                    6 => Command::Wait,
                    7 => Command::Attack(dir),
                    8 => Command::UseItem {
                        slot: pick.int(20) as u8,
                    },
                    9 => Command::Drop {
                        slot: pick.int(20) as u8,
                    },
                    10 => Command::UseMove {
                        slot: pick.int(5) as u8,
                        direction: Some(dir),
                    },
                    _ => Command::Menu(MenuAction::Down),
                };
                let outcome = g.step(command);
                let Some(d) = g.dungeon.as_ref() else {
                    assert!(
                        matches!(outcome, Outcome::DungeonCleared | Outcome::LeaderDefeated),
                        "seed {seed}: dungeon gone after {outcome:?}"
                    );
                    assert_eq!(g.step(Command::Wait), Outcome::Blocked(Blocked::NoDungeon));
                    ended += 1;
                    break;
                };
                let (x, y) = d.team[0].pos;
                let tile = d.floor.tile(x.into(), y.into());
                assert!(
                    tile.is_some_and(|t| t.terrain & TERRAIN_TYPE_MASK == TERRAIN_FLOOR),
                    "seed {seed}: leader off the ground at {:?} after {outcome:?}",
                    (x, y)
                );
                // A pending stairs menu takes any command as its answer, so Wait is not checked then.
                if !d.stairs_pending {
                    let mut probe = g.clone();
                    assert!(
                        !matches!(probe.step(Command::Wait), Outcome::Blocked(_)),
                        "seed {seed}: Wait refused at {:?}",
                        (x, y)
                    );
                }
            }
        }
        // Not vacuous: some runs reach the stairs or the end.
        assert!(ended > 0, "no run ended in 64 seeds");
    }

    #[test]
    fn snapshot_round_trips_through_json() {
        let mut g = run_with_leader(0x1234_5679);
        for _ in 0..25 {
            g.step(Command::Move(Direction::Right));
            g.step(Command::Move(Direction::Down));
        }
        let snap = g.snapshot();
        let text = serde_json::to_string(&snap).unwrap();
        let back: Snapshot = serde_json::from_str(&text).unwrap();
        assert_eq!(back, snap);
        let restored = GameState::restore(&back).unwrap();
        assert_eq!(restored, g);
        assert_eq!(restored.snapshot(), snap);
    }

    #[test]
    fn the_counter_and_the_stage_survive_a_snapshot() {
        let mut g = run_with_leader(0x1234_5679);
        g.set_speed_stage(2);
        // Stage 2 acts in fractional turns 1 and 3: two waits leave the counter on 5, the next gate.
        g.step(Command::Wait);
        g.step(Command::Wait);
        assert_eq!(g.dungeon().unwrap().fractional_turn(), 5);
        let snap = g.snapshot();
        let text = serde_json::to_string(&snap).unwrap();
        let back: Snapshot = serde_json::from_str(&text).unwrap();
        let mut restored = GameState::restore(&back).unwrap();
        assert_eq!(restored.dungeon().unwrap().fractional_turn(), 5);
        assert_eq!(restored.dungeon().unwrap().speed_stage(), Some(2));
        // The restored run keeps the same schedule.
        for _ in 0..6 {
            assert_eq!(
                restored.step(Command::Wait),
                g.step(Command::Wait),
                "turn outcome"
            );
        }
        assert_eq!(restored, g);

        // A crafted snapshot cannot put the counter or the stage out of range.
        let mut crafted = snap.clone();
        let d = crafted.dungeon.as_mut().unwrap();
        d.fractional_turn = 30;
        d.speed_stage = Some(9);
        let r = GameState::restore(&crafted).unwrap();
        assert_eq!(r.dungeon().unwrap().fractional_turn(), 6);
        assert_eq!(r.dungeon().unwrap().speed_stage(), Some(MAX_SPEED_STAGE));
    }

    #[test]
    fn restore_with_brings_back_what_the_snapshot_lacks() {
        let mut g = GameState::in_dungeon(3, Floor::new(), vec![], 0)
            .unwrap()
            .with_species_sleep_chances(vec![0, 7]);
        let d = g.dungeon_mut().unwrap();
        d.mud_sport = 5;
        d.water_sport = 6;
        d.spawn_counter = 9;
        d.enemy_density = 4;
        d.spawns = vec![MonsterSpawn {
            species: 1,
            level: 2,
            weights: [3, 4],
        }];
        let back = GameState::restore_with(&g.snapshot(), &g.resume()).unwrap();
        assert_eq!(back, g);
        assert_eq!(back.resume(), g.resume());
        let plain = GameState::restore(&g.snapshot()).unwrap();
        assert_eq!(plain.dungeon().unwrap().spawns.len(), 0);
    }

    #[test]
    fn restore_refuses_bad_snapshots() {
        let g = run_with_leader(7);
        let good = g.snapshot();

        let mut short = good.clone();
        short.dungeon.as_mut().unwrap().floor.tiles.pop();
        assert_eq!(
            GameState::restore(&short),
            Err(StateError::BadTileCount(WIDTH * HEIGHT - 1))
        );

        let mut big = good.clone();
        let extra = monster(1, 1, 1);
        big.dungeon.as_mut().unwrap().team = vec![extra.clone(); 5];
        assert_eq!(GameState::restore(&big), Err(StateError::TeamTooLarge(5)));

        let mut many = good.clone();
        many.floors_entered = MAX_RESTORED_FLOORS + 1;
        assert_eq!(
            GameState::restore(&many),
            Err(StateError::TooManyFloors(MAX_RESTORED_FLOORS + 1))
        );
    }

    #[test]
    fn dojo_dungeons_map_to_group_0x34_with_four_floors() {
        let mut map = MapParam {
            dungeons: vec![Vec::new(); 0x35],
            floor_properties: vec![[0; FLOOR_PROPERTIES]; 2],
            monster_spawns: vec![vec![MonsterSpawn {
                species: 25,
                level: 12,
                weights: [10_000, 10_000],
            }]],
            trap_chances: Vec::new(),
            item_spawns: Vec::new(),
        };
        map.floor_properties[1][0] = 3;
        map.dungeons[0x34] = (0..8)
            .map(|i| rescue_data::dungeon::Floor {
                properties: usize::from(i > 0) as u16,
                monsters: 0,
                traps: 0,
                items: [0; 4],
            })
            .collect();
        for dojo in [0x4B, 0x55, 0x61] {
            let recs = floor_records(&map, dojo).unwrap();
            assert_eq!(recs.len(), 5, "dojo {dojo:#x}");
            assert_eq!(recs[1][0], 3);
            let spawns = dungeon_spawns(&map, dojo).unwrap();
            assert_eq!(spawns.len(), 5);
            assert_eq!(spawns[1][0].species, 25);
        }
    }

    #[test]
    fn wild_species_catalog_applies_real_stats_learnsets_and_speed() {
        let species = Species {
            id: 25,
            name: String::from("Pikachu"),
            category: String::new(),
            palette: 0,
            body_size: 1,
            movement_speed: 2,
            portrait_flags: 0,
            types: [5, 0],
            movement_type: 0,
            friend_area: 1,
            abilities: [9, 0],
            shadow_size: 1,
            regen_speed: 60,
            regen_flag: false,
            can_move: true,
            chance_asleep: 0,
            base_hp: 20,
            exp_yield: 50,
            base_attack: [10, 12],
            base_defense: [8, 9],
            weight: 60,
            size: 0,
            pre_evolution: (0, 0),
            evolution_requirement: (0, 0),
            dex: [25, 25],
            recruit_rate: 100,
            alphabet_parent: [0, 0],
            byte_12: 0,
            byte_33: 0,
        };
        let learnset = Learnset {
            level_up: vec![(0x9A, 1), (0xC0, 1), (0xBC, 6), (0x0D9, 20)],
            tm_hm: Vec::new(),
        };
        let mut moves = vec![
            Move {
                id: 0,
                name: String::new(),
                base_power: 0,
                kind: 0,
                targeting: [0, 0],
                base_pp: 15,
                ai_weight: 0,
                accuracy: [100; 3],
                chained_hits: 0,
                max_upgrade: 0,
                crit_chance: 0,
                magic_coat: false,
                snatchable: false,
                uses_mouth: false,
                cannot_hit_frozen: false,
                ignores_taunted: false,
                range: 0,
                description: String::new(),
                use_text: String::new(),
            };
            0xD0
        ];
        moves[0xBC].base_pp = 30;
        let levels = vec![
            LevelData {
                exp_required: 0,
                hp: 0,
                attack: [0, 0],
                defense: [0, 0],
            },
            LevelData {
                exp_required: 10,
                hp: 4,
                attack: [1, 2],
                defense: [1, 1],
            },
            LevelData {
                exp_required: 20,
                hp: 5,
                attack: [2, 1],
                defense: [1, 2],
            },
        ];
        let spec = WildSpeciesSpec::from_data(&species, Some(&learnset), &moves, &levels);
        let mut catalog = vec![WildSpeciesSpec::default(); 26];
        catalog[25] = spec;

        let real = wild_monster_from_catalog(25, 6, (4, 4), &catalog);
        assert_eq!(real.info.hp, 29);
        assert_eq!(real.info.attack, [13, 15]);
        assert_eq!(real.info.defence, [10, 12]);
        assert_eq!(real.info.types, [5, 0]);
        assert_eq!(real.info.abilities, [9, 0]);
        assert_eq!(real.info.regen_speed, 60);
        // Moves up to level 6: 0x9A, 0xC0, 0xBC (0xD9 req level 20 skipped).
        assert_eq!(real.info.moves[0].id, 0x9A);
        assert_eq!(real.info.moves[2].id, 0xBC);
        assert_eq!(real.info.moves[2].pp, 30);
        assert_eq!(real.info.moves[3].flags & MoveSlot::HOLDS_MOVE, 0);

        let fallback = wild_monster_from_catalog(99, 6, (4, 4), &catalog);
        assert_eq!(fallback.info.hp, 50);

        let g = run_with_leader(1).with_species_catalog(catalog);
        assert_eq!(g.dungeon().unwrap().wild_base_speed(25), 2);
        assert_eq!(g.dungeon().unwrap().wild_base_speed(99), 1);

        // Resume round-trips the catalog, floor_spawns, and fixed room blobs.
        let r = g.resume();
        let g2 = GameState::restore_with(&g.snapshot(), &r).unwrap();
        assert_eq!(g2.dungeon().unwrap().wild_base_speed(25), 2);
    }

    #[test]
    fn take_stairs_populates_floor_spawns_with_catalog_stats() {
        let spec = WildSpeciesSpec {
            base_hp: 42,
            base_attack: [14, 15],
            base_defense: [9, 10],
            types: [4, 0],
            ..WildSpeciesSpec::default()
        };
        let mut catalog = vec![WildSpeciesSpec::default(); 12];
        catalog[7] = spec;

        let floor_spawns = vec![
            Vec::new(),
            Vec::new(),
            vec![MonsterSpawn {
                species: 7,
                level: 5,
                weights: [10_000, 10_000],
            }],
        ];
        let mut recs = records(2);
        // Ensure enemy density is nonzero on floor 2 so enemy spawn marks exist or test spawn_wild_at.
        recs[2][0x06] = 4;
        let mut g = first_floor_run(0x0007_7777, recs)
            .with_species_catalog(catalog)
            .with_floor_spawns(floor_spawns);
        g.dungeon_mut().unwrap().stairs_pending = true;
        assert_eq!(g.step(Command::Wait), Outcome::NextFloor);
        let d = g.dungeon().unwrap();
        assert_eq!(d.spawns.len(), 1);
        assert_eq!(d.spawns[0].species, 7);
        assert!(!d.wild().is_empty());
        assert_eq!(d.wild()[0].info.hp, 42);
        assert_eq!(d.wild()[0].info.types, [4, 0]);
    }

    #[test]
    fn dungeon_clear_syncs_progression_and_resume_round_trips_it() {
        let mut prog = Progression::new();
        prog.team_name = String::from("Pokepals");
        prog.set_friend_area(3, true);
        prog.deposit_item(0x37, 12);
        prog.set_story_var_u16(4, 0x0501);
        prog.recruit(
            crate::progression::RosterMember {
                species: 1,
                level: 1,
                hp: 15,
                max_hp: 15,
                attack: [8, 8],
                defence: [6, 6],
                active_slot: Some(0),
                is_team_leader: true,
                nickname: String::from("Leader"),
                ..Default::default()
            },
            Some(3),
        );

        let mut g = run_with_leader(1).with_progression(prog);
        g.dungeon_mut().unwrap().team[0].info.level = 14;
        g.dungeon_mut().unwrap().team[0].info.exp = 12_345;
        g.dungeon_mut().unwrap().team[0].info.iq = 120;

        // Round-trip while in dungeon preserves Progression.
        let r = g.resume();
        let mut g2 = GameState::restore_with(&g.snapshot(), &r).unwrap();
        assert_eq!(g2.progression().team_name, "Pokepals");
        assert_eq!(g2.progression().storage_count(0x37), 12);
        assert_eq!(g2.progression().story_var_u16(4), 0x0501);

        // Clearing the dungeon syncs updated leader level/EXP/IQ back to roster.
        g2.dungeon_mut().unwrap().stairs_pending = true;
        assert_eq!(g2.step(Command::Wait), Outcome::DungeonCleared);
        assert_eq!(g2.progression().roster[0].level, 14);
        assert_eq!(g2.progression().roster[0].exp, 12_345);
        assert_ne!(g2.progression().roster[0].iq_skills & (1 << 18), 0);
    }

    #[test]
    fn give_item_and_toggle_move_link_update_dungeon_state() {
        let mut g = run_with_leader(25);
        {
            let d = g.dungeon_mut().unwrap();
            d.items.bag.slots[0] = Item::new(0x46, 1);
            let mut partner = d.team[0].clone();
            partner.info.is_team_leader = false;
            partner.info.species = 4;
            d.team.push(partner);
            d.team[0].info.moves[0] = MoveSlot {
                flags: MoveSlot::HOLDS_MOVE,
                id: 0x09A,
                pp: 20,
                ..MoveSlot::default()
            };
            d.team[0].info.moves[1] = MoveSlot {
                flags: MoveSlot::HOLDS_MOVE,
                id: 0x054,
                pp: 15,
                ..MoveSlot::default()
            };
        }
        assert_eq!(g.give_item(0, 1), Outcome::Applied);
        assert_eq!(g.dungeon().unwrap().items.held[1], Item::new(0x46, 1));
        assert!(!g.dungeon().unwrap().items.bag.slots[0].exists());
        assert_eq!(g.give_item(0, 1), Outcome::Blocked(Blocked::NoItem));

        assert!(!g.toggle_move_link(0));
        assert!(g.toggle_move_link(1));
        assert_ne!(
            g.dungeon().unwrap().team[0].info.moves[1].flags & MoveSlot::LINKED,
            0
        );
        assert!(!g.toggle_move_link(1));
    }
}
