//! The fractional-turn scheduler: which fractional turn the leader acts in (`docs/re/turns.md`,
//! "The floor loop", "One fractional turn", "Speed" and "One leader turn").
//!
//! A dungeon turn is 24 fractional turns, counted by `fractionalTurn` (`dungeon+0x650`). A
//! monster of speed stage `s` acts in fractional turn `k` only if `SPEED_TURNS[s]` lists `k`.
//! A leader command takes effect in the first fractional turn from the current one on that
//! lists it, and the fractional turns it runs through first only run the other monsters' steps.
//! Integer math only.

use serde::{Deserialize, Serialize};

use crate::combat::CombatData;
use crate::floor;
use crate::items;
use crate::state::{Dungeon, EntityInfo, NO_MONSTER_HOUSE, WILD_SLOTS, wild_monster};
use crate::status;
use crate::targeting::Slot;

/// Weather ids matching Blue (`docs/re/turns.md`, "Weather").
pub mod weather {
    pub const CLEAR: u8 = 0;
    pub const SUNNY: u8 = 1;
    pub const SANDSTORM: u8 = 2;
    pub const CLOUDY: u8 = 3;
    pub const RAIN: u8 = 4;
    pub const HAIL: u8 = 5;
    pub const FOG: u8 = 6;
    pub const SNOW: u8 = 7;
}

/// Weather damage amount and period (every 10 weather ticks).
const WEATHER_DAMAGE: i16 = 5;
const WEATHER_DAMAGE_PERIOD: u8 = 10;

/// Per-floor weather timers and active weather (`+0xC105..+0xC116`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeatherState {
    /// Base floor weather (`+0xC105`).
    pub base: u8,
    /// Resolved current weather (`+0xC106`).
    pub current: u8,
    /// Remaining turns per weather kind (`0..8`); `0x7F` = no end.
    pub timers: [u8; 8],
    /// Ticks since the last Sandstorm/Hail damage pulse.
    pub damage_counter: u8,
}

impl WeatherState {
    /// Sets `kind`'s timer to `turns` and resolves the active weather.
    pub fn set(&mut self, kind: u8, turns: u8) {
        if let Some(slot) = self.timers.get_mut(usize::from(kind)) {
            *slot = turns;
        }
        self.resolve();
    }

    /// Resolves [`Self::current`] from [`Self::timers`] or falls back to [`Self::base`].
    pub fn resolve(&mut self) {
        self.current = (1..self.timers.len())
            .rev()
            .find(|&i| self.timers[i] != 0)
            .map_or(self.base, |i| i as u8);
    }

    /// Ticks active finite weather timers, re-resolves `current`, and returns `true` on every
    /// 10th tick while Sandstorm or Hail is active.
    pub fn tick(&mut self) -> bool {
        if self.base == weather::CLEAR && self.timers.iter().all(|&t| t == 0) {
            return false;
        }
        for timer in &mut self.timers[1..] {
            if *timer != 0 && *timer != status::NO_END {
                *timer -= 1;
            }
        }
        self.resolve();
        if matches!(self.current, weather::SANDSTORM | weather::HAIL) {
            self.damage_counter += 1;
            if self.damage_counter >= WEATHER_DAMAGE_PERIOD {
                self.damage_counter = 0;
                return true;
            }
        } else {
            self.damage_counter = 0;
        }
        false
    }
}

/// Fractional turns in one dungeon turn (`fractionalTurn` cycles 0 to 23).
pub const FRACTIONAL_TURNS: u8 = 24;

/// The fastest speed stage. `CalcSpeedStage` clamps to 0 to 4.
pub const MAX_SPEED_STAGE: u8 = 4;

/// `gSpeedTurns`, one row per speed stage: the fractional turns (0 to 23) in which a monster of
/// that stage acts. Same values as Red (`docs/re/turns.md`, "Speed", table; 3, 6, 12, 18 and 24
/// gated turns per 24).
const SPEED_TURNS: [&[u8]; 5] = [
    &[7, 15, 23],
    &[3, 7, 11, 15, 19, 23],
    &[1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23],
    &[
        1, 2, 3, 5, 6, 7, 9, 10, 11, 13, 14, 15, 17, 18, 19, 21, 22, 23,
    ],
    &[
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
    ],
];

/// Whether a monster of speed stage `stage` acts in fractional turn `k`. A stage above
/// [`MAX_SPEED_STAGE`] is treated as the fastest, so every stage has a gated turn.
pub(crate) fn acts(stage: u8, k: u8) -> bool {
    let row = usize::from(stage.min(MAX_SPEED_STAGE));
    SPEED_TURNS.get(row).is_some_and(|turns| turns.contains(&k))
}

/// The next fractional turn after `k`, wrapping at [`FRACTIONAL_TURNS`].
const fn next(k: u8) -> u8 {
    (k + 1) % FRACTIONAL_TURNS
}

/// Spawn steps between spawn attempts: the word at `0x021AA1D4` (36 at runtime).
const SPAWN_THRESHOLD: i16 = 36;
/// The movement-roll threshold (`020063DC`, `+0x63C`): the table cell for dungeon 0 is 0, so the
/// roll `RandInt(100) < 0` never succeeds there (#73 P1.5).
// shortcut: the table is not read; other dungeons would need their cell.
const WILD_MOVE_THRESHOLD: i32 = 0;

/// The wild-monster cap: the word at `0x021AA270` (10 at runtime), or the one at `0x021AA254`
/// (4) on a floor with a monster house.
const WILD_CAP: usize = 10;
const WILD_CAP_HOUSE: usize = 4;

/// The species a floor with an empty weight table spawns (`021388D4`).
const FALLBACK_SPECIES: u16 = 0x17C;

/// Belly lost per leader turn, in thousandths: 100, that is 0.1 (index 10 of the belly table at
/// `0x021AA824`; `docs/re/turns.md`, "Per-turn effects", belly).
const BELLY_PER_TURN: i32 = 100;

/// The sport timers' value that never ends (`021953B4`): it stays when ticked.
const SPORT_NO_END: u8 = 0x7F;

/// The regeneration speed bounds (`TickStatusAndHealthRegen`; `docs/re/turns.md`, HP regen).
const REGEN_SPEED_MIN: i32 = 30;
const REGEN_SPEED_MAX: i32 = 500;

impl Dungeon {
    /// Whether the leader acts in fractional turn `k` at its current speed stage (`gSpeedTurns`).
    /// The trace harness uses it to tell a row between two gates from a clock that is wrong.
    #[must_use]
    pub fn leader_gate(&self, k: u8) -> bool {
        acts(self.leader_stage(), k)
    }

    /// Runs fractional turns until the leader may act, then runs `act`, the leader's command,
    /// and the rest of that fractional turn. Counts one dungeon turn. The caller checks that
    /// the command is valid first, so a refused command never advances the clock.
    ///
    /// The leader's end-of-turn (belly, hunger, the Shed Skin roll) runs at the weather step
    /// that follows a walk or wait, and the clock then runs on to the leader's next gate, where
    /// the game waits for input. At stage 1 the state a command returns therefore matches the
    /// game's row at that gate, the row that shows the end-of-turn (`docs/re/turns.md`, "Row
    /// timing"). A leader that acts on a fractional turn with no weather step after it can leave
    /// one pending.
    pub(crate) fn take_leader_turn(
        &mut self,
        data: Option<&CombatData<'_>>,
        act: impl FnOnce(&mut Dungeon),
    ) {
        let k = self.run_to_leader_gate(self.fractional_turn, data);
        // The leader's action loop flushes the walks first (`02140FAC`).
        self.flush_moves();
        self.spawn_step(k);
        // The floor's first pass skips the regeneration tick (`param` TRUE in the floor loop).
        if self.turn > 0 || k > 0 {
            self.regenerate_leader();
        }
        act(self);
        // The reveal follows the leader's move (`docs/re/turns.md`, #182 P4: `02147DC4`, then
        // `0219635C(0)`, then `02165B00` in the moved branch). Blue runs it only after a move; here
        // it runs after any action, which changes nothing after a wait: the reveal only sets bits
        // that the arrival or the last move already set.
        self.reveal_from_leader();
        // The stairs check runs right after the leader's step (`DisplayActions_Async`, which
        // sets `dungeon+1` on a 0x200 tile). The stairs action waits for the leader's next input.
        if self.leader_on_stairs() {
            self.stairs_pending = true;
        }
        // The swap pass follows the leader's Execute, before the team loop (`02140FAC`, `0214114C`).
        self.run_swap_pass();
        self.pending_end_of_turns = 1;
        self.run_other_monsters(k, data);
        self.weather_step(k);
        self.fractional_turn = self.run_to_leader_gate(next(k), data);
        self.turn = self.turn.saturating_add(1);
    }

    /// Whether the leader stands on a stairs tile (terrain `0x200`).
    fn leader_on_stairs(&self) -> bool {
        self.team.first().is_some_and(|leader| {
            self.floor
                .tile(i32::from(leader.pos.0), i32::from(leader.pos.1))
                .is_some_and(|t| t.terrain & floor::TERRAIN_STAIRS != 0)
        })
    }

    /// The leader's stairs action, at its next input (`0218453C`, case `0x26`; menus not
    /// modelled, so confirm is given). It runs the regeneration tick and the end-of-turns the
    /// last step left pending, then the floor is over: no other monster, weather or fractional
    /// turn runs for this turn (`IsFloorOver` returns from `RunLeaderTurn_Async`;
    /// `docs/re/turns.md`, "Stairs").
    pub(crate) fn leave_floor_by_stairs(&mut self) {
        self.stairs_pending = false;
        self.regenerate_leader();
        self.flush_moves();
    }

    /// Runs the steps of fractional turns from `k` on, up to the leader's next gate, and returns
    /// that gate. Every stage has a gated turn, so this ends within one cycle of 24. The stage is
    /// read on each fractional turn, as the gate does (`CalcSpeedStage` runs per turn).
    fn run_to_leader_gate(&mut self, mut k: u8, data: Option<&CombatData<'_>>) -> u8 {
        while !acts(self.leader_stage(), k) {
            self.spawn_step(k);
            self.run_other_monsters(k, data);
            self.weather_step(k);
            k = next(k);
        }
        k
    }

    /// The spawn step of fractional turn `k` (`TrySpawnMonsterAndActivatePlusMinus_Async`,
    /// `0214078C`), first in the turn: gated on `gSpeedTurns[1][k]`, it runs the spawn routine.
    /// Its plus and minus flags and lightning-rod pass touch no state the sim holds.
    fn spawn_step(&mut self, k: u8) {
        if acts(1, k) {
            self.try_spawn_wild();
        }
    }

    /// `021826A0` (`docs/re/turns.md`, "Wild monster spawn (#358 P1)"). Off when the density is
    /// 0; counts one step, and every [`SPAWN_THRESHOLD`] steps tries a spawn when fewer wild
    /// monsters than the cap stand on tiles that allow spawns. The draws come in the game's
    /// order: species (`RandInt(10000)`), the tile pick (x, y, index per pass), the movement
    /// roll (`RandInt(100)`), then, only if a slot is free, the first objective (the wander's
    /// draws, none when a team member is in view) and the asleep roll (`RandInt(100)`).
    // shortcut: the dungeon-0x15 gate (`+0x335D`), the Kecleon-theft path (`+0x65E`) and the
    // over-900 message are not modelled, and the validity gate `02175BA0` always passes. The
    // tile check `021825E0` is only the occupied-tile filter of the pick. An empty spawn list
    // spawns nothing (the game would pick 0x17C). The tile pick skips the item word.
    fn try_spawn_wild(&mut self) {
        if self.enemy_density == 0 || self.spawns.is_empty() {
            return;
        }
        self.spawn_counter = self.spawn_counter.saturating_add(1);
        if self.spawn_counter < SPAWN_THRESHOLD {
            return;
        }
        self.spawn_counter = 0;
        let counted = self
            .wild
            .iter()
            .filter(|m| {
                self.floor
                    .tile(i32::from(m.pos.0), i32::from(m.pos.1))
                    .is_some_and(|t| t.terrain & floor::TERRAIN_NO_SPAWN == 0)
            })
            .count();
        let cap = if self.monster_house_room() == NO_MONSTER_HOUSE {
            WILD_CAP
        } else {
            WILD_CAP_HOUSE
        };
        if cap <= counted {
            return;
        }
        let leader = self.team.first().map_or((0, 0), |m| m.pos);
        let (team, wild) = (&self.team, &self.wild);
        let items = &self.items;
        let occupied = |x, y| {
            team.iter().chain(wild.iter()).any(|m| m.pos == (x, y))
                || items.slot_at((x, y)).is_some()
        };
        let Some(pos) = floor::pick_spawn_tile(&self.floor, leader, occupied, &mut self.rng) else {
            return;
        };
        self.spawn_wild_at(pos);
    }

    /// Spawns a wild monster from `self.spawns` at `pos`, taking the lowest free slot in `ai.slots`.
    pub(crate) fn spawn_wild_at(&mut self, pos: (i16, i16)) -> bool {
        let species = self.pick_spawn_species();
        let level = self
            .spawns
            .iter()
            .find(|s| s.species == species)
            .map_or(1, |s| s.level.max(1));
        // `021826A0`: the movement flag (`+0x4`, copied to `info+0xF0`); the roll is made before
        // the spawn call. Its threshold (`020063DC`) is 0 for dungeon 0, so it never succeeds.
        let random_walk = self.rng.int(100) < WILD_MOVE_THRESHOLD;
        self.sync_wild_slots();
        if let Some(slot) = (0..WILD_SLOTS as u8).find(|s| !self.ai.slots.contains(s)) {
            let at = self.ai.slots.partition_point(|&s| s < slot);
            self.ai.slots.insert(at, slot);
            self.wild.insert(at, wild_monster(species, level, pos));
            // `02179CFC` after the slot: the first objective, then the asleep roll.
            self.setup_spawned_wild(pos, random_walk);
            return true;
        }
        false
    }

    /// `021388D4(0)`: one `RandInt(10000)`; the first entry with a nonzero weight at or above
    /// the roll wins, else the first with a nonzero weight, else [`FALLBACK_SPECIES`].
    fn pick_spawn_species(&mut self) -> u16 {
        let roll = self.rng.int(10_000);
        let weighted = || self.spawns.iter().filter(|s| s.weights[0] != 0);
        weighted()
            .find(|s| roll <= i32::from(s.weights[0]))
            .or_else(|| weighted().next())
            .map_or(FALLBACK_SPECIES, |s| s.species)
    }

    /// The other monsters' steps of fractional turn `k`: the team loop (`02140AC0`), then the
    /// wild loop (`021408F8`, see [`crate::ai`]). The team runs in the gated turns of speed stage 1.
    fn run_other_monsters(&mut self, k: u8, data: Option<&CombatData<'_>>) {
        if acts(1, k) {
            self.run_team_members(data);
        }
        // The wild loop gates each monster by its own speed stage.
        self.run_wild_monsters(k, data);
    }

    /// The weather step of fractional turn `k` (`sub_8044AB4`, `docs/re/turns.md`, "One leader
    /// turn" step 7). It runs when `gSpeedTurns[1][k + 1]` is set, and its display pass runs the
    /// end-of-turn of one pending leader move.
    fn weather_step(&mut self, k: u8) {
        if !acts(1, next(k)) {
            return;
        }
        self.flush_moves();
        self.tick_sport_timers();
        if self.weather.tick() {
            let current = self.weather.current;
            let immune = |types: [u8; 2]| -> bool {
                match current {
                    weather::SANDSTORM => types.iter().any(|&t| matches!(t, 9 | 13 | 17)),
                    weather::HAIL => types.contains(&6),
                    _ => true,
                }
            };
            for m in self.team.iter_mut().chain(self.wild.iter_mut()) {
                if m.info.hp > 0 && !immune(m.info.types) {
                    m.info.hp = (m.info.hp - WEATHER_DAMAGE).max(0);
                }
            }
        }
    }

    /// The weather resolver's step 4, the mud and water-sport timers (`021953B4`,
    /// `docs/re/turns.md`, "Weather"): each counter that is not 0 goes down by one, once per gated
    /// turn. The game's `0x7F` (no end) stays. The end message is not modelled.
    // shortcut: the end-of-sport message (text only) is not printed.
    fn tick_sport_timers(&mut self) {
        for timer in [&mut self.mud_sport, &mut self.water_sport] {
            if *timer != 0 && *timer != SPORT_NO_END {
                *timer -= 1;
            }
        }
    }

    /// `TickStatusAndHealthRegen` for the leader, before its action (`docs/re/turns.md`, HP
    /// regeneration; `docs/re/status.md`, "Per-turn order"): the HP regeneration, then the
    /// status countdowns. The regeneration is skipped while the belly is empty or the leader is
    /// poisoned (`+0x9B` of 2 or 3, which no first-dungeon move sets); the countdowns are not.
    fn regenerate_leader(&mut self) {
        let heal_ribbon = self.held_of(Slot::Team(0)).holds(items::HEAL_RIBBON);
        let Some(leader) = self.team.first_mut() else {
            return;
        };
        let info = &mut leader.info;
        Self::regenerate_gated_with(info, heal_ribbon);
        info.tick_status();
    }

    /// The gate of the regeneration, shared by the leader and the partners: skipped while the
    /// belly is empty or the member is poisoned (`+0x9B` of 2 or 3).
    pub(crate) fn regenerate_gated(info: &mut EntityInfo) {
        Self::regenerate_gated_with(info, false);
    }

    fn regenerate_gated_with(info: &mut EntityInfo, heal_ribbon: bool) {
        if !info.belly_empty && !matches!(info.status.burn_class, 2 | 3) {
            Self::regenerate(info, heal_ribbon);
        }
    }

    /// The HP regeneration block of [`Self::regenerate_gated`].
    fn regenerate(info: &mut EntityInfo, heal_ribbon: bool) {
        let mut speed = i32::from(info.regen_speed).clamp(REGEN_SPEED_MIN, REGEN_SPEED_MAX);
        if heal_ribbon {
            speed = (speed / 2).max(REGEN_SPEED_MIN);
        }
        let mut acc = i32::from(info.regen_acc) + i32::from(info.max_hp);
        let mut hp = i32::from(info.hp);
        while acc >= speed {
            hp += 1;
            acc -= speed;
        }
        let hp = hp.min(i32::from(info.max_hp));
        info.hp = i16::try_from(hp).unwrap_or(info.hp);
        info.regen_acc = i16::try_from(acc).unwrap_or(info.regen_acc);
    }

    /// `DoEndOfTurnEffects` for the leader (`docs/re/turns.md`, "Per-turn effects"): belly
    /// decrement (with held-item modifiers), Warp Scarf roll (only when held), Shed Skin roll,
    /// and status damage ticks.
    pub(crate) fn leader_end_of_turn(&mut self) {
        let held = self.held_of(Slot::Team(0));
        let drain = if held.holds(items::TIGHT_BELT) {
            0
        } else if held.holds(items::STAMINA_BAND) {
            BELLY_PER_TURN / 2
        } else if held.holds(items::HEAL_RIBBON) || held.holds(items::MUNCH_BELT) {
            BELLY_PER_TURN * 2
        } else if held.holds(items::DIET_RIBBON) {
            BELLY_PER_TURN + BELLY_PER_TURN / 2
        } else {
            BELLY_PER_TURN
        };
        if let Some(leader) = self.team.first_mut() {
            let info = &mut leader.info;
            info.belly_empty = false;
            info.belly = (info.belly - drain).max(0);
            if info.belly == 0 {
                info.belly_empty = true;
                info.hp = (info.hp - 1).max(0);
            }
        }
        if held.holds(items::WARP_SCARF) && self.rng.int(100) < 10 {
            self.warp_monster(Slot::Team(0));
        }
        let _shed_skin = self.rng.int(100);
        if let Some(leader) = self.team.first_mut() {
            leader.info.end_of_turn_status();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Command, Outcome};
    use crate::floor::Floor;
    use crate::state::{EntityInfo, GameState, Monster, MoveSlot};

    /// The gated fractional turns, transcribed from `docs/re/turns.md` ("Speed", table).
    const NOTE: [&[u8]; 5] = [
        &[7, 15, 23],
        &[3, 7, 11, 15, 19, 23],
        &[1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23],
        &[
            1, 2, 3, 5, 6, 7, 9, 10, 11, 13, 14, 15, 17, 18, 19, 21, 22, 23,
        ],
        &[
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
        ],
    ];

    fn leader_run(stage: u8) -> GameState {
        leader_with(stage, 30, 100_000)
    }

    /// A stage-`stage` floor with one leader of `hp` HP (max 30) and `belly` thousandths.
    fn leader_with(stage: u8, hp: i16, belly: i32) -> GameState {
        let info = EntityInfo {
            species: 1,
            apparent_species: 1,
            not_team_member: false,
            is_team_leader: true,
            level: 8,
            iq: 0,
            hp,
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
            belly,
            belly_empty: false,
            regen_acc: 0,
            status: Default::default(),
            regen_speed: 200,
            exp: 0,
            exp_gained: 0,
            iq_skills: 0,
            bide_move_slot: 0,
            exposed: false,
        };
        let leader = Monster {
            pos: (5, 5),
            visible: true,
            info,
        };
        let mut g = GameState::in_dungeon(1, Floor::new(), vec![leader], 0).unwrap();
        g.set_speed_stage(stage);
        g
    }

    fn fractional_turn(g: &GameState) -> u8 {
        g.dungeon().unwrap().fractional_turn()
    }

    /// The fractional turns in which the leader acts over `cycles` dungeon turns of waiting.
    /// Each wait acts at the first gate from the counter's turn on, and then runs on to the
    /// next gate.
    fn acting_turns(stage: u8, cycles: u32) -> Vec<u8> {
        let mut g = leader_run(stage);
        let mut acted = Vec::new();
        let mut elapsed = 0u32;
        while elapsed < u32::from(FRACTIONAL_TURNS) * cycles {
            let before = fractional_turn(&g);
            assert_eq!(g.step(Command::Wait), Outcome::Applied);
            let after = fractional_turn(&g);
            elapsed += u32::from((after + FRACTIONAL_TURNS - before) % FRACTIONAL_TURNS);
            acted.push(first_gate(stage, before));
        }
        acted
    }

    /// The first gated turn of `stage` at or after `from`, in the cycle.
    fn first_gate(stage: u8, from: u8) -> u8 {
        (0..FRACTIONAL_TURNS)
            .map(|i| (from + i) % FRACTIONAL_TURNS)
            .find(|&k| acts(stage, k))
            .expect("every stage has a gated turn")
    }

    #[test]
    fn the_belly_falls_a_tenth_per_leader_turn() {
        let mut g = leader_run(1);
        for waits in 1..=5 {
            assert_eq!(g.step(Command::Wait), Outcome::Applied);
            let belly = g.dungeon().unwrap().team()[0].info.belly;
            assert_eq!(belly, 100_000 - 100 * waits, "after {waits} waits");
        }
    }

    #[test]
    fn regeneration_follows_the_accumulator() {
        // Speed 200, max HP 30: each tick adds 30 to the accumulator, and the seventh reaches
        // 210, so one HP and 10 are left (`docs/re/turns.md`, HP regeneration; the starter's run).
        let mut g = leader_with(1, 25, 100_000);
        for _ in 0..6 {
            assert_eq!(g.step(Command::Wait), Outcome::Applied);
        }
        let info = &g.dungeon().unwrap().team()[0].info;
        assert_eq!((info.hp, info.regen_acc), (25, 180));
        assert_eq!(g.step(Command::Wait), Outcome::Applied);
        let info = &g.dungeon().unwrap().team()[0].info;
        assert_eq!((info.hp, info.regen_acc), (26, 10));
    }

    #[test]
    fn the_dungeon_rng_steps_once_per_leader_turn() {
        let mut g = leader_run(1);
        let mut expected = *g.dungeon().unwrap().rng();
        for _ in 0..3 {
            assert_eq!(g.step(Command::Wait), Outcome::Applied);
            // The Shed Skin roll: one DungeonRandInt(100), and nothing else moves the generator.
            expected.int(100);
            assert_eq!(g.dungeon().unwrap().rng(), &expected);
        }
    }

    #[test]
    fn hunger_at_an_empty_belly_costs_one_hp_and_stops_regeneration() {
        let mut g = leader_with(1, 30, 100);
        assert_eq!(g.step(Command::Wait), Outcome::Applied);
        let info = &g.dungeon().unwrap().team()[0].info;
        assert_eq!((info.belly, info.belly_empty, info.hp), (0, true, 29));
        for hp in [28, 27] {
            assert_eq!(g.step(Command::Wait), Outcome::Applied);
            let info = &g.dungeon().unwrap().team()[0].info;
            assert_eq!((info.belly, info.belly_empty, info.hp), (0, true, hp));
            // The tick is skipped while empty, so the accumulator stays where it was.
            assert_eq!(info.regen_acc, 30);
        }
    }

    #[test]
    fn the_table_matches_the_note() {
        for (stage, expected) in NOTE.iter().enumerate() {
            let gated: Vec<u8> = (0..FRACTIONAL_TURNS)
                .filter(|&k| acts(stage as u8, k))
                .collect();
            assert_eq!(gated, *expected, "stage {stage}");
        }
    }

    #[test]
    fn a_leader_acts_on_the_table_turns_at_every_stage() {
        for (stage, expected) in NOTE.iter().enumerate() {
            let twice: Vec<u8> = expected.iter().chain(expected.iter()).copied().collect();
            assert_eq!(acting_turns(stage as u8, 2), twice, "stage {stage}");
        }
    }

    #[test]
    fn a_stage_above_the_fastest_acts_like_the_fastest() {
        for k in 0..FRACTIONAL_TURNS {
            assert_eq!(acts(9, k), acts(MAX_SPEED_STAGE, k), "turn {k}");
        }
    }

    #[test]
    fn each_sport_counter_ticks_once_per_gated_turn_and_stops_at_0() {
        let mut g = GameState::in_dungeon(1, Floor::new(), Vec::new(), 2).unwrap();
        let d = g.dungeon_mut().unwrap();
        d.mud_sport = 2;
        d.water_sport = 1;
        // The step at `k` is gated when `k + 1` is a stage-1 turn (3, 7, 11, ...): `k` is 2, 6, ...
        d.weather_step(0);
        assert_eq!((d.mud_sport, d.water_sport), (2, 1));
        d.weather_step(2);
        assert_eq!((d.mud_sport, d.water_sport), (1, 0));
        d.weather_step(3);
        assert_eq!((d.mud_sport, d.water_sport), (1, 0));
        d.weather_step(6);
        assert_eq!((d.mud_sport, d.water_sport), (0, 0));
        d.weather_step(10);
        assert_eq!((d.mud_sport, d.water_sport), (0, 0));
    }

    /// A floor of one open room, so every tile far from the leader fits a spawn.
    fn spawn_run(density: u8, weights: [i16; 2]) -> GameState {
        let mut g = leader_run(1);
        let d = g.dungeon_mut().unwrap();
        for x in 0..56 {
            for y in 0..32 {
                let t = d.floor.tile_mut(x, y).unwrap();
                t.terrain = 1;
                t.room = 0;
            }
        }
        d.enemy_density = density;
        d.spawns = vec![rescue_data::dungeon::MonsterSpawn {
            species: 7,
            level: 4,
            weights,
        }];
        g
    }

    #[test]
    fn a_wild_monster_spawns_every_36th_step_with_the_draws_in_order() {
        let mut g = spawn_run(4, [10_000, 0]);
        let d = g.dungeon_mut().unwrap();
        // The 36th gated spawn step; the 35 before it draw nothing.
        d.spawn_counter = 35;
        let mut expected = d.rng;
        d.try_spawn_wild();
        // Species, then the tile pick (x, y, index), the movement roll and the two in the spawn.
        expected.int(10_000);
        expected.int(56);
        expected.int(32);
        // Every room tile but the 11 by 11 around the leader fits; the pick draws among them.
        expected.int(56 * 32 - 11 * 11);
        expected.int(100);
        // The spawn's first objective (this room has no exit, so the wander's random neighbour,
        // `Int(8)`), then the asleep roll.
        expected.int(8);
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(d.spawn_counter, 0);
        assert_eq!(d.wild.len(), 1);
        let m = &d.wild[0];
        assert_eq!((m.info.species, m.info.level), (7, 4));
        assert!((i32::from(m.pos.0) - 5).abs() > 5 || (i32::from(m.pos.1) - 5).abs() > 5);
    }

    #[test]
    fn a_natural_spawn_sleeps_at_the_species_chance_the_run_was_given() {
        let mut base = spawn_run(4, [10_000, 0]);
        let b = base.dungeon_mut().unwrap();
        let (floor, team, spawns) = (b.floor.clone(), b.team.clone(), b.spawns.clone());
        // Species 7 is the spawn list's; a chance of 100 always passes `Int(100) < chance`.
        let sleeps = |table: Vec<u8>| {
            let mut g =
                GameState::in_dungeon_with_spawns(1, floor.clone(), team.clone(), 2, &spawns)
                    .unwrap();
            if !table.is_empty() {
                g = g.with_species_sleep_chances(table);
            }
            let d = g.dungeon_mut().unwrap();
            d.enemy_density = 4;
            d.spawn_counter = 35;
            d.try_spawn_wild();
            assert_eq!(d.wild.len(), 1);
            d.wild[0].info.is_asleep()
        };
        assert!(sleeps(vec![0, 0, 0, 0, 0, 0, 0, 100]));
        assert!(!sleeps(vec![0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(!sleeps(Vec::new()), "no table: nothing sleeps");
        // A floor entered later keeps the table.
        let table = vec![0, 0, 0, 0, 0, 0, 0, 100];
        let mut g = GameState::in_dungeon_with_spawns(1, floor.clone(), team.clone(), 2, &spawns)
            .unwrap()
            .with_species_sleep_chances(table.clone());
        g.enter_dungeon(floor, team, 2, &spawns).unwrap();
        assert_eq!(g.dungeon_mut().unwrap().ai.chance_asleep, table);
    }

    #[test]
    fn a_spawn_after_a_kill_takes_the_lowest_free_slot_and_acts_first() {
        use crate::targeting::Slot;
        let mut g = spawn_run(4, [10_000, 0]);
        let d = g.dungeon_mut().unwrap();
        d.wild = (0..3)
            .map(|i| crate::state::wild_monster(9, 4, (20 + i, 20)))
            .collect();
        d.remove_defeated(&[Slot::Wild(0)]);
        assert_eq!(d.ai.slots, [1, 2]);
        d.spawn_counter = 35;
        d.try_spawn_wild();
        assert_eq!(d.ai.slots, [0, 1, 2]);
        assert_eq!(d.wild.len(), 3);
        assert_eq!(d.wild[0].info.species, 7);
        assert!(d.wild[1..].iter().all(|m| m.info.species == 9));
    }

    #[test]
    fn the_spawn_counts_steps_and_stops_at_density_0_and_at_the_cap() {
        let mut g = spawn_run(0, [10_000, 0]);
        let d = g.dungeon_mut().unwrap();
        let before = d.rng;
        d.spawn_counter = 35;
        d.try_spawn_wild();
        assert_eq!((d.rng, d.spawn_counter, d.wild.len()), (before, 35, 0));
        d.enemy_density = 4;
        d.spawn_counter = 0;
        d.try_spawn_wild();
        assert_eq!((d.rng, d.spawn_counter), (before, 1));
        // At the cap the counter still resets and nothing is drawn.
        d.spawn_counter = 35;
        d.wild = (0..10)
            .map(|i| crate::state::wild_monster(7, 4, (20 + i, 20)))
            .collect();
        d.try_spawn_wild();
        assert_eq!((d.rng, d.spawn_counter, d.wild.len()), (before, 0, 10));
    }

    #[test]
    fn the_spawn_step_is_gated_on_stage_1_turns() {
        let mut g = spawn_run(4, [10_000, 0]);
        let d = g.dungeon_mut().unwrap();
        d.spawn_step(0);
        assert_eq!(d.spawn_counter, 0);
        d.spawn_step(3);
        assert_eq!(d.spawn_counter, 1);
    }

    #[test]
    fn the_species_roll_takes_the_first_weight_at_or_above_it() {
        let mut g = spawn_run(4, [0, 0]);
        let d = g.dungeon_mut().unwrap();
        // No nonzero weight: the first entry with one, and with none, the fallback species.
        assert_eq!(d.pick_spawn_species(), FALLBACK_SPECIES);
        d.spawns[0].weights = [5, 0];
        assert_eq!(d.pick_spawn_species(), 7);
    }

    #[test]
    fn the_leaders_status_counts_down_in_its_tick_and_burn_hurts_in_its_end_of_turn() {
        let mut g = leader_run(1);
        let d = g.dungeon_mut().unwrap();
        let s = &mut d.team[0].info.status;
        s.burn_class = 1;
        s.burn_turns = 128;
        s.sure_shot = 4;
        s.sure_shot_turns = 2;
        d.team[0].info.speed_down[0] = 1;
        let hp = d.team[0].info.hp;
        d.regenerate_leader();
        let info = &d.team[0].info;
        assert_eq!(
            (
                info.status.burn_turns,
                info.status.sure_shot_turns,
                info.speed_down[0]
            ),
            (127, 1, 0)
        );
        d.leader_end_of_turn();
        assert_eq!(d.team[0].info.hp, (hp - 5).max(0));
        assert!(d.team[0].info.status.burn_countdown == 20);
    }

    #[test]
    fn paralysis_lowers_the_leaders_gate_stage_by_one() {
        let mut g = leader_run(1);
        let d = g.dungeon_mut().unwrap();
        d.speed_stage = None;
        d.leader_speed = 2;
        assert_eq!(d.leader_stage(), 2);
        d.team[0].info.status.burn_class = 4;
        assert_eq!(d.leader_stage(), 1);
    }

    #[test]
    fn weather_timers_resolve_and_sandstorm_hail_damage_respects_type_immunity() {
        let mut g = leader_run(1);
        let d = g.dungeon_mut().unwrap();
        d.team[0].info.types = [1, 0]; // Normal: takes Sandstorm and Hail
        d.wild.push(wild_monster(2, 5, (8, 8)));
        d.wild[0].info.types = [9, 0]; // Ground: immune to Sandstorm
        d.wild.push(wild_monster(3, 5, (9, 9)));
        d.wild[1].info.types = [6, 0]; // Ice: immune to Hail, takes Sandstorm

        d.set_weather(weather::SANDSTORM, 12);
        assert_eq!(d.weather(), weather::SANDSTORM);
        let l0 = d.team[0].info.hp;
        for _ in 0..9 {
            d.weather_step(2);
        }
        assert_eq!(d.team[0].info.hp, l0);
        d.weather_step(2);
        assert_eq!(d.team[0].info.hp, l0 - WEATHER_DAMAGE);
        assert_eq!(d.wild[0].info.hp, 50, "Ground is immune to Sandstorm");
        assert_eq!(d.wild[1].info.hp, 50 - WEATHER_DAMAGE);

        // Two more ticks expire the 12-turn Sandstorm back to CLEAR.
        d.weather_step(2);
        d.weather_step(2);
        assert_eq!(d.weather(), weather::CLEAR);

        d.set_weather(weather::HAIL, 11);
        let w1_before = d.wild[1].info.hp;
        for _ in 0..10 {
            d.weather_step(2);
        }
        assert_eq!(d.wild[1].info.hp, w1_before, "Ice is immune to Hail");
        assert_eq!(d.wild[0].info.hp, 50 - WEATHER_DAMAGE, "Ground takes Hail");
        d.weather_step(2);
        assert_eq!(d.weather(), weather::CLEAR);
    }

    #[test]
    fn held_items_modify_belly_drain_regen_and_warp_scarf() {
        use crate::items::{HEAL_RIBBON, Item, MUNCH_BELT, STAMINA_BAND, TIGHT_BELT, WARP_SCARF};
        use crate::rng::DungeonRng;

        let mut g = leader_run(0);
        let d = g.dungeon_mut().unwrap();
        d.team[0].info.belly = 50_000;

        // Tight Belt: 0 belly drain.
        d.items.held[0] = Item::new(TIGHT_BELT, 1);
        d.leader_end_of_turn();
        assert_eq!(d.team[0].info.belly, 50_000);

        // Stamina Band: half belly drain (-50).
        d.items.held[0] = Item::new(STAMINA_BAND, 1);
        d.leader_end_of_turn();
        assert_eq!(d.team[0].info.belly, 49_950);

        // Munch Belt / Heal Ribbon: double belly drain (-200).
        d.items.held[0] = Item::new(MUNCH_BELT, 1);
        d.leader_end_of_turn();
        assert_eq!(d.team[0].info.belly, 49_750);

        // Heal Ribbon speeds regeneration (halves speed divisor).
        d.items.held[0] = Item::new(HEAL_RIBBON, 1);
        d.team[0].info.hp = 50;
        d.team[0].info.max_hp = 100;
        d.team[0].info.regen_speed = 200;
        d.team[0].info.regen_acc = 0;
        d.regenerate_leader();
        assert_eq!(d.team[0].info.hp, 51);

        // Warp Scarf draws an extra roll and can warp when roll < 10.
        for x in 10..20 {
            d.floor.tile_mut(x, 10).unwrap().terrain = floor::TERRAIN_FLOOR;
        }
        d.items.held[0] = Item::new(WARP_SCARF, 1);
        for seed in 0..50 {
            d.rng = DungeonRng::new(seed);
            let mut probe = d.rng;
            if probe.int(100) < 10 {
                let before_pos = d.team[0].pos;
                d.leader_end_of_turn();
                assert_ne!(d.team[0].pos, before_pos);
                break;
            }
        }
    }
}
