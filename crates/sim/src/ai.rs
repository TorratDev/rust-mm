//! A wild monster's turn (`docs/re/ai.md`, "Decision flow", "Movement and pathfinding", "RNG
//! calls"; `docs/re/turns.md`, "Other monsters' turns", "One enemy turn (#358 P7)"): the wild
//! loop `021408F8` runs `RunMonsterAI` (`02188030`) and Execute for each wild monster that is
//! gated in, then the end-of-turn effects of the ones left flagged `aiAllySkip`. The draws come
//! in the game's order. Integer math only.
//!
//! A partner's turn (`02140AC0`) is the same flow with the sides swapped: it attacks a foe it sees
//! next to it, else heads for the foe or the leader.
//!
//! A turn is: the weighted move pick (`02192D24`, one `DungeonRandInt`), then either the regular
//! attack (the leader is next to the monster) or `AIMovement` (`021918D4`): the target search
//! (`02191394`), the wander (`02190854`) when it finds none, and `DecideMovement` (`02190FEC`).
//! Execute then draws the end-of-turn roll (`02186894`), unless the monster is flagged
//! `aiAllySkip`, which defers it to the end of the loop.

use std::collections::{BTreeMap, BTreeSet};

use rescue_data::combat::CombatTables;
use rescue_data::moves::Move;
use serde::{Deserialize, Serialize};

use crate::combat::{CombatData, REGULAR_ATTACK, REGULAR_ATTACK_ARG8};
use crate::floor::{self, NO_ROOM};
use crate::move_effects::{self, Effect};
use crate::state::{DIRECTIONS, Dungeon, EntityInfo, Monster, MoveSlot, StateError, WILD_SLOTS};
use crate::status;
use crate::targeting::Slot;
use crate::turn::acts;

/// The chance (percent) that a confused monster skips `ChooseAIMove` (`0x021AA184`).
const CONFUSED_SKIP_PERCENT: i32 = 70;

/// The weight total of the move pick when the sim has no combat data, `DungeonRandInt(total)` at
/// `02193260`. The game's total is the regular-attack weight plus the weights of the enabled
/// moves; wild monsters showed 35 and 45 (`docs/re/turns.md`, P7).
// shortcut: without combat data (`GameState::step`, no move table) the total is fixed at 35, the
// most common wild value (150 of 163 walks), and nothing is attacked. With the data,
// `choose_ai_move` computes the total from the monster's move slots.
const MOVE_PICK_TOTAL: i32 = 35;
/// The weight total team partners showed in the P7 trace (`docs/re/turns.md`, "One enemy turn").
const TEAM_PICK_TOTAL: i32 = 65;

/// The entries of the weighted pick: the four move slots, then the regular attack
/// (`02192D24`, `docs/re/ai.md`, "Move and target selection").
const REGULAR_ENTRY: usize = 4;
/// Bit 2 of a move slot's flag byte: the slot is enabled for the AI (`+0xF4 + 6 * slot`).
const SLOT_AI_ENABLED: u8 = 0x04;
/// Ghost type id (`0x0E`) for the `0x600` unexposed-Ghost AI target condition (`02192274`).
const GHOST_TYPE: u8 = 0x0E;
/// Struggle / regular-attack id checked by `02159D8C` (`0x163`) and `02159E58` (`0x160`).
const MOVE_REGULAR_ID: u16 = 0x163;

/// IQ skill bit numbers (`021805B0`, `docs/re/ai.md`, "Move and target selection").
pub const IQ_COURSE_CHECKER: u8 = 3;
pub const IQ_PP_CHECKER: u8 = 6;
pub const IQ_STATUS_CHECKER: u8 = 8;
pub const IQ_EFFICIENCY_EXPERT: u8 = 9;
pub const IQ_WEAK_TARGET_PICKER: u8 = 10;
pub const IQ_WEAK_TYPE_PICKER: u8 = 11;
pub const IQ_EXCLUSIVE_MOVE_USER: u8 = 23;

/// `gFaceDirectionIncrements`, the order `DecideMovement` tries directions in: ahead, then 45
/// degrees one way and the other (the loop stops at index 2 without a run-away or turn-around
/// state, so only these three are reached).
// shortcut: the pool table `0x021A98F4` was not read; the values are Red's table (the note says
// Blue's order matches, `ai.md` P3-e). Check with an overlay byte read before the sign of the
// 45-degree turns is relied on.
const TURNS: [usize; 5] = [0, 1, 7, 2, 6];

/// The byte table at `0x02091E48` that `02184074` reads for a team member, indexed by the
/// tactic (`info+0x8A`): non-zero skips `AIFindTarget`'s enemy scan (tactics 0, 4 to 8 and 10;
/// `docs/re/ai.md`, #73 investigator b P5).
const TACTIC_SKIPS_SCAN: [bool; 12] = [
    true, false, false, false, true, true, true, true, true, false, true, false,
];

/// Who moves, for the team-only branches of `DecideMovement` (`02190FEC`).
#[derive(Clone, Copy)]
struct Mover {
    /// `info+6 == 0`: a team member.
    team: bool,
    /// `info+0x117`: phase 2 of the team loop.
    recalc: bool,
    /// The wide candidate loop (4 turns, not 2): run-away (`02180B68`) or `+0x73` set.
    wide: bool,
}

impl Mover {
    const WILD: Self = Self {
        team: false,
        recalc: false,
        wide: false,
    };
}

/// `0200B9A4`-style straight-corridor masks of the wander's first branch (`02180C98`): the tile's
/// walkable mask equal to one of these makes the monster pick a new random direction.
const STRAIGHT_MASKS: [u8; 5] = [0x54, 0x51, 0x45, 0x15, 0x55];

/// Wild-loop flags: `0x8000` skips the monster, `0x4000` skips it once and is cleared.
const HELD_FLAG: u16 = 0x8000;
const SKIP_ONCE_FLAG: u16 = 0x4000;

/// Whether the wild monster's own speed stage acts in fractional turn `k`.
fn wild_acts(m: &crate::state::Monster, k: u8) -> bool {
    acts(status::speed_stage(&m.info, status::WILD_BASE_STAGE), k)
}

/// AI objectives (`+0x70`; the names are Red's, see `docs/re/structs.md`, "AI target readers").
const CHASE_TARGET: u8 = 1;
const CHASE_REMEMBERED: u8 = 2;
const ROAM: u8 = 3;
const LEAVE_ROOM: u8 = 4;
const STAND_STILL: u8 = 6;

/// The persistent part of a monster's AI record: the objective (`+0x70`), the goal tile
/// (`+0x80`, `+0x82`) and the target (`+0x78`, a team slot).
// shortcut: the generation ID (`+0x74`) is not kept: a team slot is never reused on a floor
// here, so the ID always matches. The record is cleared nowhere else (`0216C638`, petrify and decoy resets are not
// modelled, as the sim has no such statuses).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AiRecord {
    objective: u8,
    goal: (i16, i16),
    target: Option<usize>,
    /// The monster flags `0x8000` and `0x4000` (`info+0x..`, see [`HELD_FLAG`]).
    flags: u16,
    /// `+0xF0`, "move randomly": set at spawn from the movement roll (`021826A0`, stored by
    /// `02179CFC` line 31); `AIWander` then always takes the random-neighbour branch (objective 6).
    random_walk: bool,
}

/// A team member's AI record and its last four positions (`info+0x5E`, written by the move
/// helper `02177700`: the tiles it left, newest first).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct TeamAi {
    rec: AiRecord,
    last: (i16, i16),
    prev: [(i16, i16); 4],
    /// `info+0x8A`, the tactic (0 is LETS_GO_TOGETHER, the default).
    tactic: u8,
    /// The partner walked and its end of turn waits for the movement flush
    /// ([`Dungeon::flush_moves`]).
    pending_move: bool,
}

/// The AI state of a floor: the wild monsters' records and the team's.
// shortcut: a wild monster's record is keyed by its tile (monsters have no ID here, and other
// modules remove and add them), so a monster moved by something other than its own walk starts
// a fresh record, and a monster that spawns on the tile of one that just fell inherits its
// record until the next wild loop prunes it.
// `Snapshot` does not hold this state (its literals are in `apps/trace-harness`); the save's
// [`Resume`](crate::state::Resume) does, through [`AiSnapshot`] (#535).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AiState {
    wild: BTreeMap<(i16, i16), AiRecord>,
    team: Vec<TeamAi>,
    /// The tiles of the wild monsters that walked and wait for the movement flush.
    pending_wild: BTreeSet<(i16, i16)>,
    /// Team slots flagged `0x8000` by a leader swap, until the swap pass (`02140ED0`) runs.
    pub(crate) swapping: Vec<usize>,
    /// Team slots flagged `0x4000`: the team loop skips each once and clears the flag.
    held: Vec<usize>,
    /// The slot (0 to 15) of each wild monster, ascending: the list is in slot order and a
    /// spawn takes the lowest free slot. Rebuilt as 0, 1, ... when its length differs.
    pub(crate) slots: Vec<u8>,
    /// `Species::chance_asleep` (species `+0x1D`) by species ID, read by the spawn's sleep roll
    /// (`02179CFC`). A species past the end reads 0 (never spawns asleep).
    pub(crate) chance_asleep: Vec<u8>,
}

/// An [`AiState`] as serde data (JSON has no tuple map keys, so the wild map is a list). The
/// run's `chance_asleep` table is saved once, by the state, not here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSnapshot {
    wild: Vec<((i16, i16), AiRecord)>,
    team: Vec<TeamAi>,
    pending_wild: Vec<(i16, i16)>,
    swapping: Vec<usize>,
    held: Vec<usize>,
    slots: Vec<u8>,
}

impl AiState {
    /// The tactic (`info+0x8A`) of team slot `i`; 0 (the default) when it has no record.
    pub(crate) fn tactic(&self, i: usize) -> u8 {
        self.team.get(i).map_or(0, |t| t.tactic)
    }

    /// `wild_len` is the wild list's length: slots not yet synced to it (a list set from
    /// outside, before any step) are saved as the 0, 1, ... the next step would make.
    pub(crate) fn capture(&self, wild_len: usize) -> AiSnapshot {
        AiSnapshot {
            wild: self.wild.iter().map(|(k, v)| (*k, *v)).collect(),
            team: self.team.clone(),
            pending_wild: self.pending_wild.iter().copied().collect(),
            swapping: self.swapping.clone(),
            held: self.held.clone(),
            slots: if self.slots.len() == wild_len {
                self.slots.clone()
            } else {
                (0..wild_len.min(WILD_SLOTS) as u8).collect()
            },
        }
    }

    /// Checks a snapshot against the team and wild list it will run with: the swap pass and
    /// the team loop index the team from slot 1, and the spawn takes the first free slot of a
    /// sorted, unique list.
    pub(crate) fn check_snapshot(
        s: &AiSnapshot,
        team_len: usize,
        wild_len: usize,
    ) -> Result<(), StateError> {
        let bad = |field: &'static str, index: usize, len: usize| {
            Err(StateError::BadAiState { field, index, len })
        };
        for (field, list) in [("swapping", &s.swapping), ("held", &s.held)] {
            if let Some(&i) = list.iter().find(|&&i| i == 0 || i >= team_len) {
                return bad(field, i, team_len);
            }
        }
        if s.team.len() > team_len {
            return bad("team", s.team.len(), team_len);
        }
        if s.slots.len() != wild_len {
            return bad("slots", s.slots.len(), wild_len);
        }
        if let Some(&v) = s.slots.iter().find(|&&v| usize::from(v) >= WILD_SLOTS) {
            return bad("slots", usize::from(v), WILD_SLOTS);
        }
        if let Some(w) = s.slots.windows(2).find(|w| w[0] >= w[1]) {
            return bad("slots", usize::from(w[1]), usize::from(w[0]));
        }
        Ok(())
    }

    pub(crate) fn from_snapshot(s: &AiSnapshot, chance_asleep: Vec<u8>) -> Self {
        Self {
            wild: s.wild.iter().copied().collect(),
            team: s.team.clone(),
            pending_wild: s.pending_wild.iter().copied().collect(),
            swapping: s.swapping.clone(),
            held: s.held.clone(),
            slots: s.slots.clone(),
            chance_asleep,
        }
    }
}

/// What a turn's decision step ended with.
enum Plan {
    /// Pass the turn (action 1).
    Pass,
    /// Walk one tile in direction index `0..8`.
    Walk(usize),
}

impl Dungeon {
    /// Keeps [`AiState::slots`] the length of the wild list (a list set from outside holds its
    /// monsters in slots 0, 1, ...).
    pub(crate) fn sync_wild_slots(&mut self) {
        if self.ai.slots.len() != self.wild.len() {
            self.ai.slots = (0..self.wild.len()).map(|i| i as u8).collect();
        }
    }

    /// The wild loop of fractional turn `k` (`021408F8`): every wild monster gated in acts once in
    /// slot order, and each one still flagged `aiAllySkip` at the end gets its end-of-turn
    /// effects. The gate is per monster (`docs/re/turns.md`, #73 P1.1), in this order: flag
    /// `0x8000` skips it, `0x4000` is cleared and skips it once (even in a turn its stage does not
    /// act); then its own speed stage (`CalcSpeedStage`) must act in `k`.
    // shortcut: a wild monster's base stage is [`status::WILD_BASE_STAGE`] (all floor 1 to 3
    // species have movement speed 1). The `+0x11A` (attacking) skip and `+0x117 = 0` are not
    // modelled: nothing in the sim sets the first or reads the second. Nothing sets the
    // `0x8000` and `0x4000` flags either; the record holds them for when a setter exists. A
    // monster that spawns asleep is not modelled.
    pub(crate) fn run_wild_monsters(&mut self, k: u8, data: Option<&CombatData<'_>>) {
        self.sync_team_ai();
        let live: Vec<_> = self.wild.iter().map(|m| m.pos).collect();
        self.shop.keepers.retain(|p| live.contains(p));
        self.ai.wild.retain(|p, _| live.contains(p));
        self.ai.pending_wild.retain(|p| live.contains(p));
        let mut deferred = Vec::new();
        let mut i = 0;
        while i < self.wild.len() {
            // A fallen leader ends the loop: the run is over.
            if !self.leader_alive() {
                break;
            }
            if !self.pass_wild_flags(i) || !wild_acts(&self.wild[i], k) {
                i += 1;
                continue;
            }
            let before = self.wild.len();
            if self.wild_turn(i, data) {
                deferred.push(i);
            }
            // Struggle's recoil can remove the acting monster (`remove_defeated` compacts the
            // list): the next monster now sits at `i`, and the deferred indices all lie below it.
            if self.wild.len() == before {
                i += 1;
            }
        }
        for i in deferred {
            self.monster_end_of_turn(i);
        }
    }

    /// The flag part of the gate: false for a monster flagged `0x8000` or `0x4000` (which is
    /// cleared); else clears `0xC000` and returns true.
    fn pass_wild_flags(&mut self, i: usize) -> bool {
        let rec = self.ai.wild.entry(self.wild[i].pos).or_default();
        if rec.flags & HELD_FLAG != 0 {
            return false;
        }
        if rec.flags & SKIP_ONCE_FLAG != 0 {
            rec.flags &= !SKIP_ONCE_FLAG;
            return false;
        }
        true
    }

    /// The team loop (`02140AC0`, `docs/re/turns.md`, "Other monsters' turns"): each gated
    /// partner acts once in slot order (phase 1), then the members flagged `aiAllySkip` act again
    /// in up to three passes, nearest the leader first, last slot first within a distance
    /// (phase 2); each member still flagged at the end gets its end-of-turn effects.
    // shortcut: every partner is gated at speed stage 1 (the caller picks the gated turns), and
    // runs one `RunMonsterAI` and Execute cycle per call. The game repeats up to three while
    // Execute returns TRUE, but it returned 0 on every partner call of the floor-1 capture (#504):
    // the second pick of a partner that stays is this phase-2 rerun, not a second cycle.
    // The `0x4000` gate (phase 1) skips a partner the swap pass just ran, see
    // [`Self::run_swap_pass`] (`docs/re/turns.md`, "Swap flags (#181 P2)").
    pub(crate) fn run_team_members(&mut self, data: Option<&CombatData<'_>>) {
        self.sync_team_ai();
        // The slots flagged `aiAllySkip`.
        let mut skipped = Vec::new();
        for i in 1..self.team.len() {
            if !self.leader_alive() {
                return;
            }
            if let Some(h) = self.ai.held.iter().position(|&s| s == i) {
                self.ai.held.remove(h);
                continue;
            }
            if self.ally_turn(i, data, false) {
                skipped.push(i);
            }
        }
        for _ in 0..3 {
            let leader = self.team[0].pos;
            let mut order = std::mem::take(&mut skipped);
            // The bucket is the distance to the leader capped at 2; each bucket is LIFO.
            order.sort_by_key(|&i| (chebyshev(leader, self.team[i].pos).min(2), usize::MAX - i));
            for i in order {
                if !self.leader_alive() {
                    return;
                }
                if self.ally_turn(i, data, true) {
                    skipped.push(i);
                }
            }
        }
        for i in skipped {
            self.ally_end_of_turn(i);
        }
    }

    /// The swap pass (`02140ED0`, called at `0214114C` in the leader's turn): each team ally the
    /// leader swapped with (flag `0x8000`) gets the status tick and Execute, then its flag becomes
    /// `0x4000`, which the team loop skips once. `RunMonsterAI` returns at once on `0x8000`, so
    /// only Execute's end-of-turn draw (`Int(100)`) happens: no pick, target search or move.
    // shortcut: the pass is gated by `gDungeon+0xE`, which the swap sets, so it runs when
    // `swapping` is non-empty. Its early return is `IsFloorOver`, checked per entity; the sim
    // checks the leader's fall instead. Its `TickStatusAndHealthRegen` is the status tick only.
    pub(crate) fn run_swap_pass(&mut self) {
        for i in std::mem::take(&mut self.ai.swapping) {
            if !self.leader_alive() {
                return;
            }
            if self.team[i].info.hp != 0 {
                // `0218FC18`: a petrified ally (`+0xA0 == 6`) wakes on swap before ticking.
                if self.team[i].info.status.frozen == status::PETRIFIED {
                    self.team[i].info.status.frozen = 0;
                    self.team[i].info.status.frozen_turns = 0;
                }
                self.team[i].info.tick_status();
                // Asleep or not, Execute still runs the end of turn.
                self.ally_end_of_turn(i);
            }
            self.ai.held.push(i);
        }
    }

    /// Brings the team's position trails up to date: a member found away from its last position
    /// has moved, so that position enters its trail (`02177700`, a walk; a teleport would fill
    /// all four, not modelled). Called at the start of each monster loop.
    // shortcut: one shift per loop however many tiles the member moved since.
    fn sync_team_ai(&mut self) {
        self.ai.team.truncate(self.team.len());
        for (slot, m) in self.team.iter().enumerate() {
            if let Some(t) = self.ai.team.get_mut(slot) {
                if t.last != m.pos {
                    t.prev = [t.last, t.prev[0], t.prev[1], t.prev[2]];
                    t.last = m.pos;
                }
            } else {
                self.ai.team.push(TeamAi {
                    last: m.pos,
                    prev: [m.pos; 4],
                    ..TeamAi::default()
                });
            }
        }
    }

    /// One partner's turn: `RunMonsterAI` and Execute. `recalc` is phase 2's `+0x117`. Returns
    /// whether the partner is flagged `aiAllySkip`, which defers its end of turn.
    // shortcut: without combat data the pick draws the team total 65 seen in the P7 trace and
    // only the regular attack is used; with it the partner picks by weight (`choose_ai_move`).
    // IQ skills are not read (`ai.md`, P4-b): the tactic table gates the enemy scan
    // (`TACTIC_SKIPS_SCAN`); a partner that scans attacks a foe it sees, else follows the
    // leader. A phase-2 turn may re-flag
    // through the trailing branch of `DecideMovement` (branch 2a is phase 1 only).
    // shortcut: the partner's belly is not modelled (`bellyEmpty` stays false).
    fn ally_turn(&mut self, i: usize, data: Option<&CombatData<'_>>, recalc: bool) -> bool {
        let me = self.team[i].pos;
        if self.team[i].info.hp == 0 {
            return false;
        }
        // The `TickStatusAndHealthRegen` HP block runs once per team pass (`02140BA0`), not in the
        // recalc one.
        if !recalc {
            Self::regenerate_gated(&mut self.team[i].info);
        }
        // shortcut: the status countdowns still tick again on the recalc pass (recalc == true); the
        // game ticks once per pass (#514 P-R32e, hypothesis: no status was active in the floor-1
        // capture).
        self.team[i].info.tick_status();
        if self.team[i].info.is_asleep() {
            self.ally_end_of_turn(i);
            return false;
        }
        // `AIFindTarget` (`02191394`): the foe search is gated by `02184074`, which for a team
        // member reads the byte table `0x02091E48` at the tactic (`info+0x8A`); non-zero skips
        // the scan (tactics 0, 4 to 8 and 10), and the target is the leader if in view
        // (`GetLeaderIfVisible`, `02183FF0`). `docs/re/ai.md` P3-c, #73 investigator b P5.
        // shortcut: a scanning tactic (1 to 3, 9, 11) targets the nearest foe in view, else the
        // leader; its own branches (tactic 1's leader rule, 9 holding still) are not read.
        let leader = self.team[0].pos;
        let tactic = self.ai.team.get(i).map_or(0, |t| t.tactic);
        let scans = !TACTIC_SKIPS_SCAN
            .get(usize::from(tactic))
            .copied()
            .unwrap_or(true);
        let foe = self.nearest_seen(me, self.wild.iter().map(|m| m.pos));
        let leader_seen = self.in_view(me, leader).then_some(leader);
        let target = if scans {
            foe.or(leader_seen)
        } else {
            leader_seen
        };
        // `ChooseAIMove` (`02192D24`), the wild monsters' own: the weighted pick is drawn
        // whatever the target (#507).
        let attacked = match data {
            Some(data) => self.choose_ai_move(Slot::Team(i), data),
            None => {
                let _pick = self.rng.int(TEAM_PICK_TOTAL);
                if let Some(f) = foe.filter(|&f| self.adjacent_attackable(me, f)) {
                    // The regular attack's target pick among one candidate (`02192CC0`).
                    let _candidate = self.rng.int(1);
                    self.team[i].info.direction = direction_towards(me, f);
                    true
                } else {
                    false
                }
            }
        };
        if attacked {
            self.ally_end_of_turn(i);
            return false;
        }
        let facing = usize::from(self.team[i].info.direction);
        let mut rec = self.ai.team.get(i).map(|t| t.rec).unwrap_or_default();
        let goal = match target {
            Some(t) => {
                // shortcut: a partner that loses sight does not follow remembered positions: it
                // keeps no target, so its objective 1 has none to follow.
                rec = AiRecord {
                    objective: CHASE_TARGET,
                    goal: t,
                    target: None,
                    flags: 0,
                    random_walk: false,
                };
                t
            }
            None => self.wander(me, facing, &mut rec),
        };
        if let Some(t) = self.ai.team.get_mut(i) {
            t.rec = rec;
        }
        let mover = Mover {
            team: true,
            recalc,
            wide: false,
        };
        let (plan, skip) = self.decide_movement(me, goal, mover);
        if let Plan::Walk(dir) = plan {
            let m = &mut self.team[i];
            m.pos = step(m.pos, dir);
            m.info.direction = dir as u8;
            self.step_on_trap(Slot::Team(i));
        }
        if !skip && let Some(t) = self.ai.team.get_mut(i) {
            t.pending_move = true;
        }
        skip
    }

    /// The game's floor-generation AI step for the initial wild monsters (`02179CFC` ->
    /// `021918D4` -> `02190854`, the `Int(exits)` draw at `02190A10`): one wander per monster in
    /// slot order, which leaves objective 4 (leave the room) and the exit as its goal. With
    /// `draw` false (a restored floor: the RNG is already past generation) nothing is drawn and
    /// the first exit that is not the monster's tile stands in for the draw.
    // shortcut: a monster outside a room gets no record (its generation-time wander is not read);
    // `draw` false takes the first exit where the game drew one (#348), so such a monster can
    // head for another exit than the game's. Upgrade with the snapshot holding the AI records.
    pub(crate) fn seed_wild_ai(&mut self, draw: bool) {
        for i in 0..self.wild.len() {
            let me = self.wild[i].pos;
            let room = self
                .floor
                .tile(i32::from(me.0), i32::from(me.1))
                .map_or(NO_ROOM, |t| t.room);
            if room == NO_ROOM {
                continue;
            }
            let mut rec = AiRecord::default();
            if draw {
                let facing = usize::from(self.wild[i].info.direction);
                self.wander(me, facing, &mut rec);
            } else if let Some(&exit) = self.floor.room_exits(room).iter().find(|&&e| e != me) {
                rec.objective = LEAVE_ROOM;
                rec.goal = exit;
            }
            if rec.objective == LEAVE_ROOM {
                self.ai.wild.insert(me, rec);
            }
        }
    }

    /// The rest of `02179CFC` for the wild monster just added at `pos` (slot allocation is done):
    /// `random_walk` is the movement roll's result (`+0xF0`). First objective (`021794CC` ->
    /// `AIMovement`, line 19 of `02179CFC`): a team member in view becomes the target and nothing
    /// is drawn, else `AIWander`. That runs before `+0xF0` is written (line 31), so it sees
    /// `random_walk` false; only later wanders read the flag. Then the asleep roll, `Int(100)` against `Species::chance_asleep`, which
    /// sleeps the monster with the `0x7F` "no countdown" duration (`0218B420`).
    // shortcut: the roll's other conditions (record `+2`, `+14`, `param_2`) are read as 0, true
    // for a natural spawn; the `0217ADF8(monster, 8)` call after the sleep is not modelled.
    pub(crate) fn setup_spawned_wild(&mut self, pos: (i16, i16), random_walk: bool) {
        let Some(i) = self.wild.iter().position(|m| m.pos == pos) else {
            return;
        };
        let mut rec = AiRecord::default();
        if let Some(t) = self.find_target(pos) {
            rec.objective = CHASE_TARGET;
            rec.goal = t;
        } else {
            let facing = usize::from(self.wild[i].info.direction);
            self.wander(pos, facing, &mut rec);
        }
        rec.random_walk = random_walk;
        self.ai.wild.insert(pos, rec);
        let species = usize::from(self.wild[i].info.species);
        let chance = self.ai.chance_asleep.get(species).copied().unwrap_or(0);
        if self.rng.int(100) < i32::from(chance) {
            let s = &mut self.wild[i].info.status;
            s.sleep = status::SLEEP;
            s.sleep_turns = status::NO_END;
        }
    }

    /// The movement flush (`DisplayActions_Async`, `0218766C`): the end of turn of every monster
    /// that walked since the last flush, the leader first, then the team slots, then the wild
    /// monsters in list order. A walker only marks itself; Execute of a non-walk action, the
    /// weather step and the leader's next action flush (`docs/re/turns.md`, #510).
    pub(crate) fn flush_moves(&mut self) {
        if self.pending_end_of_turns > 0 {
            self.pending_end_of_turns = 0;
            self.leader_end_of_turn();
        }
        for i in 1..self.team.len() {
            if self
                .ai
                .team
                .get_mut(i)
                .is_some_and(|t| std::mem::take(&mut t.pending_move))
            {
                self.ally_end_of_turn(i);
            }
        }
        for i in 0..self.wild.len() {
            if self.ai.pending_wild.remove(&self.wild[i].pos) {
                self.monster_end_of_turn(i);
            }
        }
        self.ai.pending_wild.clear();
    }

    /// `DoEndOfTurnEffects` for a partner: the one draw it makes, `DungeonRandInt(100)`
    /// (`02186894`), then the status part (see [`Self::monster_end_of_turn`]).
    fn ally_end_of_turn(&mut self, i: usize) {
        let _roll = self.rng.int(100);
        self.team[i].info.end_of_turn_status();
    }

    /// One wild monster's turn: `RunMonsterAI`, Execute and the end-of-turn effects Execute runs.
    /// Returns whether the monster is flagged `aiAllySkip`, which defers the effects.
    fn wild_turn(&mut self, i: usize, data: Option<&CombatData<'_>>) -> bool {
        let Some(me) = self.wild.get(i).map(|m| m.pos) else {
            return false;
        };
        let len = self.wild.len();
        let mut rec = self.ai.wild.remove(&me).unwrap_or_default();
        let skip = self.wild_turn_with(i, data, &mut rec);
        // A monster the recoil removed leaves `i` naming the next one: its record is not ours.
        if self.wild.len() == len {
            self.ai.wild.insert(self.wild[i].pos, rec);
        }
        skip
    }

    /// [`Self::wild_turn`] with the monster's AI record.
    fn wild_turn_with(
        &mut self,
        i: usize,
        data: Option<&CombatData<'_>>,
        rec: &mut AiRecord,
    ) -> bool {
        let me = self.wild[i].pos;
        if self.team.is_empty() {
            return false;
        }
        // `TickStatusAndHealthRegen` comes first in the gated monster's turn (`docs/re/turns.md`,
        // "Other monsters' turns"). A wild monster has no HP regeneration (team members only).
        self.wild[i].info.tick_status();
        // A sleeper does not act (`0217FD78`).
        // shortcut: its turn draws nothing but the end-of-turn roll; whether `RunMonsterAI`
        // steps 1 to 9 draw for a sleeper is not read. A paralysed or flinching monster's attack
        // is refused (`02172ADC`), but the sim does not keep those statuses on a wild monster's
        // attack path, so nothing is refused here.
        if self.wild[i].info.is_asleep() {
            self.monster_end_of_turn(i);
            return false;
        }
        // A shopkeeper passes its turn while the leader has not stolen (`02180048`, `info+8 == 1`).
        if self.keepers_at(me) {
            self.monster_end_of_turn(i);
            return false;
        }
        // `RunMonsterAI` steps 1 to 9 draw nothing for a monster with no status or item.
        let target = self.find_target(me);
        let len_before = self.wild.len();
        // shortcut: a wild monster the sim gave no moves (the spawn loads no learnset yet) keeps
        // the fixed pick of the no-data path; a real monster always holds a move.
        let has_moves = self.wild[i]
            .info
            .moves
            .iter()
            .any(|m| m.flags & MoveSlot::HOLDS_MOVE != 0);
        // `ChooseAIMove`'s gates: `02181530(self, 0)` (sleep-like modes, `+0x9B == 4`),
        // `02180B68` (run away) and `IsTacticSet(8)` skip the whole function with no draw; then
        // a confused monster (`+0xAC == 2`) skips it on a 70% roll (`0x021AA184`).
        // After `ChooseAIMove`, `02188030` runs `AIMovement` (`021918D4`) only for a monster that
        // is not confused and set no action; a confused one that set none goes to `02141878`,
        // which sets action 1 or 2 and draws nothing. So a confused monster never walks, whether
        // or not the 70% roll skipped.
        // shortcut: the run-away test (ability `+` below half HP, tactics 6 and 10), tactic 8
        // and the frozen byte `+0xA0` are not modelled: a wild monster has no tactic, the
        // ability is not identified, and the sim keeps no frozen state. Upgrade each when the
        // sim keeps it (a frozen status, an ability, a tactic).
        let info = &self.wild[i].info;
        let (gated, confused) = (info.skips_move_choice(), info.is_confused());
        let confusion_skip = !gated && confused && self.rng.outcome(CONFUSED_SKIP_PERCENT);
        let choice = data.filter(|_| has_moves);
        let attacked = match choice {
            _ if gated => false,
            _ if confusion_skip => true,
            Some(data) => self.choose_ai_move(Slot::Wild(i), data),
            None => {
                // `ChooseAIMove`: the weighted pick is drawn whatever the target.
                let _pick = self.rng.int(MOVE_PICK_TOTAL);
                if let Some(t) = target.filter(|&t| self.adjacent_attackable(me, t)) {
                    // The regular attack: the target pick among one candidate (`02192CC0`).
                    let _candidate = self.rng.int(1);
                    self.wild[i].info.direction = direction_towards(me, t);
                    true
                } else {
                    false
                }
            }
        };
        if attacked || confused {
            // A monster the recoil removed gets no end of turn (`i` now names the next one).
            if self.wild.len() == len_before {
                self.monster_end_of_turn(i);
            }
            return false;
        }
        let facing = usize::from(self.wild[i].info.direction);
        let goal = self.movement_goal(me, facing, target, rec);
        let (plan, skip) = self.decide_movement(me, goal, Mover::WILD);
        if let Plan::Walk(dir) = plan {
            let (dx, dy) = DIRECTIONS[dir].delta();
            let m = &mut self.wild[i];
            // The map is at most 56 by 32, so the step stays in `i16`.
            m.pos = (m.pos.0 + dx as i16, m.pos.1 + dy as i16);
            m.info.direction = dir as u8;
            self.step_on_trap(Slot::Wild(i));
        }
        if !skip {
            let at = self.wild[i].pos;
            self.ai.pending_wild.remove(&me);
            self.ai.pending_wild.insert(at);
        }
        skip
    }

    /// `ChooseAIMove` (`02192D24`) for monster `me`, then the action it picks. Returns whether
    /// the monster attacked (the end-of-turn follows) or not (it moves: `AIMovement`).
    ///
    /// The flow, in the game's order:
    /// 1. Bide/charge forced move (`+0xAE`, `+0xB0`, `0215A2C0`), using the linked chain head.
    /// 2. With 0 total PP across held moves, search Struggle (`0x160`) via `02192728`.
    /// 3. Otherwise apply PP Checker (bit 6), move usability (`02159E58`/`02159D8C`), Weak-Type
    ///    Picker (bit 11), and Exclusive Move-User (bit 23), then roll `DungeonRandInt(total)`,
    ///    search the regular attack (`02191F84`) unless Exclusive Move-User is set, search the
    ///    rolled move (`02192728`), and fall back to the regular attack if the move had no target.
    // The gates before the move choice (`02181530`, the confusion roll) run in `wild_turn_with`.
    // shortcut: only moves with a modelled `move_effects::effect_of` return a target in
    // `search_move_target` so unmodelled moves still fall back to the regular attack.
    fn choose_ai_move(&mut self, me: Slot, data: &CombatData<'_>) -> bool {
        let Some(info) = self.ai_info(me).cloned() else {
            return false;
        };
        if let Some(head_slot) = bide_forced_slot(&info, data.tables) {
            let dir = usize::from(info.direction) & 7;
            return self.use_move_slot(me, head_slot, dir, data);
        }
        let slots = info.moves;
        let enabled = slots
            .iter()
            .filter(|m| m.flags & MoveSlot::HOLDS_MOVE != 0 && m.flags & SLOT_AI_ENABLED != 0)
            .count();
        let pp_sum: u32 = slots
            .iter()
            .filter(|m| m.flags & MoveSlot::HOLDS_MOVE != 0)
            .map(|m| u32::from(m.pp))
            .sum();
        if pp_sum == 0 {
            // `InitPokemonMove(0x160)` then `02192728`, action 0x17: Struggle, no weighted pick.
            let dir = match data.moves.get(usize::from(move_effects::STRUGGLE)) {
                Some(mv) => self.search_move_target(me, mv, data).map(|(d, _)| d),
                None => {
                    let dirs = self.adjacent_foe_directions(me);
                    self.pick_direction(&dirs)
                }
            };
            return match dir {
                Some(dir) => self.use_struggle(me, dir, data),
                None => false,
            };
        }

        let pp_checker = info.has_iq_skill(IQ_PP_CHECKER);
        let weak_type_picker = info.has_iq_skill(IQ_WEAK_TYPE_PICKER);
        let exclusive_user = info.has_iq_skill(IQ_EXCLUSIVE_MOVE_USER);
        let can_use_link = can_use_link_flags(&info);

        // The weights: slots 0 to 3 by `GetMoveAIWeight` (or `02192728` under Weak-Type Picker),
        // then the regular attack.
        let mut weights = [0i32; 5];
        let mut eligible = [false; 5];
        let mut total = 0i32;
        for (idx, slot) in slots.iter().enumerate() {
            if slot.flags & MoveSlot::HOLDS_MOVE == 0
                || !can_use_link[idx]
                || !move_slot_usable(&info, idx, pp_checker, data.moves)
                || slot.flags & SLOT_AI_ENABLED == 0
            {
                continue;
            }
            if info.status.enraged == 0xB {
                if slot.id == 0x80 {
                    continue;
                }
                let mv_type = data.moves.get(usize::from(slot.id)).map_or(0, |mv| mv.kind);
                weights[idx] = if mv_type == 5 {
                    data.moves
                        .get(usize::from(slot.id))
                        .map_or(0, |mv| i32::from(mv.ai_weight))
                } else {
                    1
                };
                eligible[idx] = true;
            } else if weak_type_picker {
                if let Some((_, max_w)) = self.move_target_search(me, idx, data) {
                    weights[idx] = max_w;
                    eligible[idx] = true;
                }
            } else {
                weights[idx] = data
                    .moves
                    .get(usize::from(slot.id))
                    .map_or(0, |mv| i32::from(mv.ai_weight));
                eligible[idx] = true;
            }
            total += weights[idx];
        }
        if !exclusive_user && info.status.enraged != 0xB {
            eligible[REGULAR_ENTRY] = true;
            weights[REGULAR_ENTRY] = if weak_type_picker {
                2
            } else {
                data.tables
                    .regular_attack_weight
                    .get(enabled)
                    .map_or(0, |&w| i32::from(w))
            };
            total += weights[REGULAR_ENTRY];
        }
        if weak_type_picker {
            let max_w = (0..5)
                .filter(|&i| eligible[i])
                .map(|i| weights[i])
                .max()
                .unwrap_or(0);
            total = 0;
            for i in 0..5 {
                if !eligible[i] || weights[i] != max_w {
                    weights[i] = 0;
                } else {
                    total += weights[i];
                }
            }
        }
        if total <= 0 {
            return false;
        }
        let roll = self.rng.int(total);
        // `02191F84`: the regular attack's target, searched whatever the roll picks (skipped when
        // Exclusive Move-User is active).
        let regular = if exclusive_user {
            None
        } else {
            self.regular_attack_direction(me, data)
        };
        let mut cumulative = 0;
        for (entry, &w) in weights.iter().enumerate() {
            if !eligible[entry] || w == 0 {
                continue;
            }
            cumulative += w;
            if roll > cumulative {
                continue;
            }
            if entry == REGULAR_ENTRY {
                return regular.is_some_and(|dir| self.use_regular_attack(me, dir, data));
            }
            if let Some(dir) = self.move_target_direction(me, entry, data) {
                return self.use_move_slot(me, entry, dir, data);
            }
            break;
        }
        regular.is_some_and(|dir| self.use_regular_attack(me, dir, data))
    }

    /// The monster entity at `slot`.
    fn ai_monster(&self, slot: Slot) -> Option<&Monster> {
        match slot {
            Slot::Team(i) => self.team.get(i),
            Slot::Wild(i) => self.wild.get(i),
        }
    }

    /// The info of the monster at `me` (`Dungeon::info_of` is private to `combat`).
    fn ai_info(&self, me: Slot) -> Option<&EntityInfo> {
        self.ai_monster(me).map(|m| &m.info)
    }

    /// [`ai_info`](Self::ai_info), mutably.
    fn ai_info_mut(&mut self, me: Slot) -> Option<&mut EntityInfo> {
        match me {
            Slot::Team(i) => self.team.get_mut(i).map(|m| &mut m.info),
            Slot::Wild(i) => self.wild.get_mut(i).map(|m| &mut m.info),
        }
    }

    /// Whether `user` and `target` are foes (`02180994` relation 1): opposite sides.
    fn are_foes(&self, user: Slot, target: Slot) -> bool {
        matches!(
            (user, target),
            (Slot::Team(_), Slot::Wild(_)) | (Slot::Wild(_), Slot::Team(_))
        )
    }

    /// The directions (indices into [`DIRECTIONS`]) of the adjacent foes monster `me` can hit
    /// with a regular attack: foes one tile away with no wall corner between (the `02180FFC` test),
    /// scanned from the facing byte `+0x44` round the 8 neighbours (`02191F84`).
    fn adjacent_foe_directions(&self, me: Slot) -> Vec<usize> {
        let (pos, facing, foes) = match me {
            Slot::Wild(i) => (self.wild[i].pos, self.wild[i].info.direction, &self.team),
            Slot::Team(i) => (self.team[i].pos, self.team[i].info.direction, &self.wild),
        };
        let facing = usize::from(facing);
        (0..DIRECTIONS.len())
            .map(|k| (facing + k) % DIRECTIONS.len())
            .filter(|&d| {
                let (dx, dy) = DIRECTIONS[d].delta();
                let at = (pos.0 + dx as i16, pos.1 + dy as i16);
                foes.iter().any(|t| t.pos == at && t.info.hp > 0)
                    && self.corner_open(i32::from(pos.0), i32::from(pos.1), dx, dy)
            })
            .collect()
    }

    /// The weighted target pick among `dirs`, every foe weighing 1: one `DungeonRandInt(count)`
    /// (`0219D058` at `02192CC0`).
    fn pick_direction(&mut self, dirs: &[usize]) -> Option<usize> {
        if dirs.is_empty() {
            return None;
        }
        let roll = self.rng.int(dirs.len() as i32);
        dirs.get(usize::try_from(roll).unwrap_or(0)).copied()
    }

    /// `02191F84`: the regular attack's direction. Without multi-target IQ modes (bits 9, 10),
    /// takes the first adjacent foe from `facing` with no draw. With Efficiency Expert (bit 9)
    /// or Weak-Target Picker (bit 10), weights candidates by `021921B0`, filters to max weight,
    /// and draws `DungeonRandInt`. With Status Checker (bit 8), skips frozen (`+0xA0 == 1`) foes.
    fn regular_attack_direction(&mut self, me: Slot, data: &CombatData<'_>) -> Option<usize> {
        let info = self.ai_info(me)?;
        let multi =
            info.has_iq_skill(IQ_EFFICIENCY_EXPERT) || info.has_iq_skill(IQ_WEAK_TARGET_PICKER);
        let status_checker = info.has_iq_skill(IQ_STATUS_CHECKER);
        let pos = self.ai_monster(me)?.pos;
        let facing = usize::from(info.direction);
        let mut dirs = [0usize; 8];
        let mut weights = [0i32; 8];
        let mut count = 0usize;
        for k in 0..DIRECTIONS.len() {
            let d = (facing + k) % DIRECTIONS.len();
            let (dx, dy) = DIRECTIONS[d].delta();
            let at = (pos.0 + dx as i16, pos.1 + dy as i16);
            if !self.corner_open(i32::from(pos.0), i32::from(pos.1), dx, dy) {
                continue;
            }
            let target = match me {
                Slot::Wild(_) => self
                    .team
                    .iter()
                    .position(|m| m.pos == at && m.info.hp > 0)
                    .map(Slot::Team),
                Slot::Team(_) => self
                    .wild
                    .iter()
                    .position(|m| m.pos == at && m.info.hp > 0)
                    .map(Slot::Wild),
            };
            let Some(target) = target else {
                continue;
            };
            if status_checker && self.ai_info(target).is_some_and(|ti| ti.status.frozen == 1) {
                continue;
            }
            if !multi {
                return Some(d);
            }
            dirs[count] = d;
            weights[count] = self.ai_target_weight(me, 0, target, 0, data);
            count += 1;
        }
        pick_max_weighted(&mut self.rng, &dirs[..count], &mut weights[..count]).map(|(d, _)| d)
    }

    /// `02192274` (`IsAITargetEligible`): checks target class (`ai & 0x0F`) and condition nibble
    /// (`ai & 0xF00`). `0x100` draws `DungeonRandInt(100) < accuracy[2]` regardless of IQ; `0x200`
    /// through `0x600` require Status Checker (bit 8).
    fn is_ai_target_eligible(
        &mut self,
        ai: u16,
        user: Slot,
        target: Slot,
        mv: &Move,
        status_checker: bool,
    ) -> bool {
        let class_ok = match ai & 0x0F {
            0 => self.are_foes(user, target),
            1 => !self.are_foes(user, target),
            2 => true,
            3 | 4 => true,
            5 => user != target,
            6 => user != target && !self.are_foes(user, target),
            _ => false,
        };
        if !class_ok {
            return false;
        }
        let cond = ai & 0x0F00;
        if !status_checker {
            if cond == 0x100 {
                return self.rng.int(100) < i32::from(mv.accuracy[2]);
            }
            return true;
        }
        let Some(t_info) = self.ai_info(target) else {
            return false;
        };
        match cond {
            0x100 => self.rng.int(100) < i32::from(mv.accuracy[2]),
            0x200 => i32::from(t_info.hp) <= i32::from(t_info.max_hp) / 4,
            0x300 => has_negative_status(t_info),
            0x400 => is_ai_sleeping(t_info),
            0x500 => {
                has_negative_status(t_info) || i32::from(t_info.hp) <= i32::from(t_info.max_hp) / 4
            }
            0x600 => {
                (t_info.types[0] == GHOST_TYPE || t_info.types[1] == GHOST_TYPE) && !t_info.exposed
            }
            _ => true,
        }
    }

    /// `021921B0` and `WeightWeakTypePicker` (`0217CB3C`): target priority weight.
    fn ai_target_weight(
        &self,
        user: Slot,
        ai: u16,
        target: Slot,
        move_type: u8,
        data: &CombatData<'_>,
    ) -> i32 {
        let Some(u_info) = self.ai_info(user) else {
            return 1;
        };
        let Some(t_info) = self.ai_info(target) else {
            return 1;
        };
        if !t_info.not_team_member || (ai & 0x0F) != 0 {
            return 1;
        }
        if u_info.has_iq_skill(IQ_EFFICIENCY_EXPERT) {
            return 1;
        }
        if u_info.has_iq_skill(IQ_WEAK_TARGET_PICKER) {
            let w = (500 - i32::from(t_info.hp)) & 0xFF;
            return if w == 0 { 1 } else { w };
        }
        if u_info.has_iq_skill(IQ_WEAK_TYPE_PICKER) {
            let picker = self.weight_weak_type_picker(u_info, t_info, move_type, data.tables);
            return (picker + 1) & 0xFF;
        }
        1
    }

    /// `WeightWeakTypePicker` (`0217CB3C`): returns 2..=5 for a move of `move_type` against
    /// `target`.
    fn weight_weak_type_picker(
        &self,
        user: &EntityInfo,
        target: &EntityInfo,
        move_type: u8,
        tables: &CombatTables,
    ) -> i32 {
        const CHART_MULT: [i32; 4] = [0, 1, 2, 4];
        let mut weight = 1i32;
        let ghost_block = move_type == 1 || move_type == 7;
        for t in target.types {
            let cell = if ghost_block && t == GHOST_TYPE && !target.exposed {
                0
            } else {
                tables
                    .type_chart
                    .get(usize::from(move_type))
                    .and_then(|row| row.get(usize::from(t)))
                    .copied()
                    .unwrap_or(2)
                    .clamp(0, 3) as usize
            };
            weight = (weight * CHART_MULT[cell]) / 2;
            if weight == 0 {
                return 2;
            }
        }
        if user.types.contains(&move_type) {
            weight <<= 1;
        }
        if self.mud_sport > 0 && move_type == 5 {
            return 2;
        }
        if self.water_sport > 0 && move_type == 2 {
            return 2;
        }
        if move_type == 5 && user.status.enraged == 0xB {
            weight <<= 1;
        }
        weight.min(3) + 2
    }

    /// `02191E70`: whether `target` is reachable along `dir` within `max_range` tiles (checking
    /// walls and blocking monsters when `IQ_COURSE_CHECKER` bit 3 is enabled).
    fn ai_line_clear(
        &self,
        user_pos: (i16, i16),
        target: Slot,
        target_pos: (i16, i16),
        dir: usize,
        max_range: i32,
        course_checker: bool,
    ) -> bool {
        let dist = chebyshev(user_pos, target_pos).min(max_range);
        if !course_checker {
            return dist <= max_range;
        }
        let (dx, dy) = DIRECTIONS[dir].delta();
        let (mut x, mut y) = (i32::from(user_pos.0), i32::from(user_pos.1));
        for _ in 0..=dist {
            x += dx;
            y += dy;
            let Some(tile) = self.floor.tile(x, y) else {
                return false;
            };
            if tile.terrain & floor::TERRAIN_TYPE_MASK == 0 {
                return false;
            }
            let at = (x as i16, y as i16);
            if let Some(m) = self.monster_slot_at(at) {
                return m == target;
            }
        }
        false
    }

    /// Alive monster slot at `pos`, if any.
    fn monster_slot_at(&self, pos: (i16, i16)) -> Option<Slot> {
        if let Some(i) = self.team.iter().position(|m| m.pos == pos && m.info.hp > 0) {
            return Some(Slot::Team(i));
        }
        self.wild
            .iter()
            .position(|m| m.pos == pos && m.info.hp > 0)
            .map(Slot::Wild)
    }

    /// `02192728` for `mv`: searches targets according to `mv.targeting[1]`, filters to max
    /// weight, draws `DungeonRandInt`, and returns `(chosen_dir, max_weight)`.
    fn search_move_target(
        &mut self,
        me: Slot,
        mv: &Move,
        data: &CombatData<'_>,
    ) -> Option<(usize, i32)> {
        let ai = mv.targeting[1];
        let area = ai & 0xF0;
        let user = self.ai_monster(me)?;
        let user_pos = user.pos;
        let user_dir = usize::from(user.info.direction) & 7;
        let status_checker = user.info.has_iq_skill(IQ_STATUS_CHECKER);
        let course_checker = user.info.has_iq_skill(IQ_COURSE_CHECKER);
        let blinded = user.info.status.blinker == status::BLINKER;

        let mut seen_dir = [false; 8];
        let mut dirs = [0usize; 8];
        let mut weights = [0i32; 8];
        let mut count = 0usize;

        let mut try_candidate = |this: &mut Self, dir: usize, target: Slot| -> bool {
            let d = dir & 7;
            if seen_dir[d] {
                return false;
            }
            if this.is_ai_target_eligible(ai, me, target, mv, status_checker) {
                seen_dir[d] = true;
                dirs[count] = d;
                weights[count] = this.ai_target_weight(me, ai, target, mv.kind, data);
                count += 1;
                true
            } else {
                false
            }
        };

        match area {
            0x00 | 0x10 | 0x20 => {
                if blinded {
                    return Some((user_dir, 99));
                }
                let check_corner = area == 0x00;
                for (d, dir) in DIRECTIONS.iter().enumerate() {
                    let (dx, dy) = dir.delta();
                    if check_corner
                        && !self.corner_open(i32::from(user_pos.0), i32::from(user_pos.1), dx, dy)
                    {
                        continue;
                    }
                    let at = (user_pos.0 + dx as i16, user_pos.1 + dy as i16);
                    if let Some(target) = self.monster_slot_at(at) {
                        try_candidate(self, d, target);
                    }
                }
            }
            0x30 => {
                let all: Vec<Slot> = self
                    .all_alive_slots()
                    .into_iter()
                    .filter(|&s| {
                        self.ai_monster(s)
                            .is_some_and(|m| self.in_view(user_pos, m.pos))
                    })
                    .collect();
                for target in all {
                    try_candidate(self, user_dir, target);
                }
            }
            0x40 => {
                for (d, dir) in DIRECTIONS.iter().enumerate() {
                    let (dx, dy) = dir.delta();
                    if !self.corner_open(i32::from(user_pos.0), i32::from(user_pos.1), dx, dy) {
                        continue;
                    }
                    let at1 = (user_pos.0 + dx as i16, user_pos.1 + dy as i16);
                    let hit1 = self
                        .monster_slot_at(at1)
                        .is_some_and(|t1| try_candidate(self, d, t1));
                    if !hit1 {
                        let at2 = (user_pos.0 + (dx * 2) as i16, user_pos.1 + (dy * 2) as i16);
                        if let Some(t2) = self.monster_slot_at(at2) {
                            try_candidate(self, d, t2);
                        }
                    }
                }
            }
            0x50 | 0x80 => {
                let max_range = if area == 0x50 { 10 } else { 1 };
                for target in self.all_alive_slots() {
                    if target == me {
                        continue;
                    }
                    let Some(t_pos) = self.ai_monster(target).map(|m| m.pos) else {
                        continue;
                    };
                    let Some(d) = line_direction(user_pos, t_pos, max_range) else {
                        continue;
                    };
                    if seen_dir[d] {
                        continue;
                    }
                    if self.in_view(user_pos, t_pos)
                        && self.is_ai_target_eligible(ai, me, target, mv, status_checker)
                        && self.ai_line_clear(user_pos, target, t_pos, d, max_range, course_checker)
                    {
                        seen_dir[d] = true;
                        dirs[count] = d;
                        weights[count] = self.ai_target_weight(me, ai, target, mv.kind, data);
                        count += 1;
                    }
                }
            }
            0x60 => {
                for target in self.all_alive_slots() {
                    try_candidate(self, user_dir, target);
                }
            }
            0x70 => {
                try_candidate(self, user_dir, me);
            }
            _ => return None,
        }

        pick_max_weighted(&mut self.rng, &dirs[..count], &mut weights[..count])
    }

    /// Alive monster slots on the floor, team then wild.
    fn all_alive_slots(&self) -> Vec<Slot> {
        let mut out = Vec::with_capacity(self.team.len() + self.wild.len());
        for (i, m) in self.team.iter().enumerate() {
            if m.info.hp > 0 {
                out.push(Slot::Team(i));
            }
        }
        for (i, m) in self.wild.iter().enumerate() {
            if m.info.hp > 0 {
                out.push(Slot::Wild(i));
            }
        }
        out
    }

    /// `02192728` for the move in `slot` of `me`, returning `(chosen_dir, max_weight)` when the
    /// move is modelled and finds a target.
    fn move_target_search(
        &mut self,
        me: Slot,
        slot: usize,
        data: &CombatData<'_>,
    ) -> Option<(usize, i32)> {
        let id = self.ai_info(me)?.moves[slot].id;
        move_effects::effect_of(id)?;
        let mv = data.moves.get(usize::from(id))?;
        self.search_move_target(me, mv, data)
    }

    /// `02192728` for the move in slot `slot` of monster `me`: the direction of the target it
    /// would use the move on, with the target pick drawn, or `None` when the move has no target.
    fn move_target_direction(
        &mut self,
        me: Slot,
        slot: usize,
        data: &CombatData<'_>,
    ) -> Option<usize> {
        self.move_target_search(me, slot, data).map(|(dir, _)| dir)
    }

    /// The regular attack by wild monster `i` towards direction index `dir`: the monster turns to
    /// face it and the regular attack's damage resolves on the foes its range picks.
    fn use_regular_attack(&mut self, me: Slot, dir: usize, data: &CombatData<'_>) -> bool {
        if let Some(info) = self.ai_info_mut(me) {
            info.direction = dir as u8;
        }
        self.regular_attack_hits(me, dir, data)
    }

    /// The damage of a regular attack by `me` towards direction index `dir` (either side).
    fn regular_attack_hits(&mut self, me: Slot, dir: usize, data: &CombatData<'_>) -> bool {
        let Some(mv) = data.moves.get(usize::from(REGULAR_ATTACK)) else {
            return true;
        };
        let effect = Effect::Damage {
            arg8: REGULAR_ATTACK_ARG8,
        };
        if let Some(targets) = self
            .targets_of(me, mv, DIRECTIONS[dir])
            .filter(|t| !t.is_empty())
        {
            self.resolve_all(me, &targets, mv, &effect, data);
        }
        true
    }

    /// Struggle (`0x160`) by wild monster `i` towards direction index `dir`: the normal damage
    /// path with the recoil on the user, and no PP taken.
    fn use_struggle(&mut self, me: Slot, dir: usize, data: &CombatData<'_>) -> bool {
        if let Some(info) = self.ai_info_mut(me) {
            info.direction = dir as u8;
        }
        let Some(mv) = data.moves.get(usize::from(move_effects::STRUGGLE)) else {
            return true;
        };
        if let Some(targets) = self
            .targets_of(me, mv, DIRECTIONS[dir])
            .filter(|t| !t.is_empty())
        {
            self.resolve_all(me, &targets, mv, &Effect::Struggle, data);
        }
        true
    }

    /// The move in `slot` of `user` used towards direction index `dir`, with its PP.
    fn use_move_slot(
        &mut self,
        user: Slot,
        slot: usize,
        dir: usize,
        data: &CombatData<'_>,
    ) -> bool {
        let Some(info) = self.ai_info_mut(user) else {
            return false;
        };
        info.direction = dir as u8;
        let id = info.moves[slot].id;
        let (Some(mv), Some(effect)) =
            (data.moves.get(usize::from(id)), move_effects::effect_of(id))
        else {
            return false;
        };
        if let Some(targets) = self
            .targets_of(user, mv, DIRECTIONS[dir])
            .filter(|t| !t.is_empty())
        {
            self.strike(user, slot, &targets, mv, &effect, data);
        }
        true
    }

    /// `DoEndOfTurnEffects` for a wild monster: the one draw it makes, `DungeonRandInt(100)`
    /// (`02186894`).
    // shortcut: a wild monster has no belly, so the roll and the status part are kept (see
    // `leader_end_of_turn`).
    fn monster_end_of_turn(&mut self, i: usize) {
        let _roll = self.rng.int(100);
        self.wild[i].info.end_of_turn_status();
    }

    /// `AIFindTarget` (`02191394`) for a wild monster at `me`: the nearest team member it sees,
    /// the first at the smallest distance, stopping at one within 1 tile.
    // Sight is `in_view` (`0219C6BC`); the game's wild-monster test is `0219C5C4`, not read. The
    // behaviour, petrified and decoy filters are not modelled (no statuses).
    fn find_target(&self, me: (i16, i16)) -> Option<(i16, i16)> {
        self.nearest_seen(
            me,
            self.team.iter().filter(|t| t.info.hp > 0).map(|t| t.pos),
        )
    }

    /// The nearest of `foes` that `me` sees, the first at the smallest distance, stopping at one
    /// within 1 tile.
    fn nearest_seen(
        &self,
        me: (i16, i16),
        foes: impl Iterator<Item = (i16, i16)>,
    ) -> Option<(i16, i16)> {
        let mut best: Option<((i16, i16), i32)> = None;
        for pos in foes {
            if !self.in_view(me, pos) {
                continue;
            }
            let dist = chebyshev(me, pos);
            if best.is_none_or(|(_, d)| dist < d) {
                best = Some((pos, dist));
                if dist < 2 {
                    break;
                }
            }
        }
        best.map(|(pos, _)| pos)
    }

    /// Whether the regular attack reaches `t` from `me`: one tile away with no wall corner
    /// between.
    // shortcut: the range check of `02192728` is read as "the target is on one of the 8 adjacent
    // tiles", with the corner rule of a walk; the target flag filters are not modelled.
    fn adjacent_attackable(&self, me: (i16, i16), t: (i16, i16)) -> bool {
        let (dx, dy) = (i32::from(t.0 - me.0), i32::from(t.1 - me.1));
        chebyshev(me, t) == 1 && self.corner_open(i32::from(me.0), i32::from(me.1), dx, dy)
    }

    /// `AIFindTarget` (`02191394`) after the candidate loop, for a wild monster at `me` that saw
    /// `seen` (or nothing): the goal tile, with the record updated. A seen target is objective 1.
    /// Otherwise a monster that was chasing (objective 1 or 2) with a target takes the first of
    /// the target's four previous positions it can see (objective 2); with none it wanders.
    // shortcut: "can see" is `in_view`, not `02141AD0` (`0219C5C4`, not read). The tactic and
    // leader branches (`+7`, tactic 1) do not apply to a wild monster.
    fn movement_goal(
        &mut self,
        me: (i16, i16),
        facing: usize,
        seen: Option<(i16, i16)>,
        rec: &mut AiRecord,
    ) -> (i16, i16) {
        if let Some(t) = seen {
            let slot = self.team.iter().position(|m| m.pos == t && m.info.hp > 0);
            *rec = AiRecord {
                objective: CHASE_TARGET,
                goal: t,
                target: slot,
                flags: rec.flags,
                random_walk: rec.random_walk,
            };
            return t;
        }
        let chasing = matches!(rec.objective, CHASE_TARGET | CHASE_REMEMBERED);
        if let Some(slot) = rec.target.filter(|_| chasing) {
            let prev = self.ai.team.get(slot).map_or([me; 4], |t| t.prev);
            if let Some(p) = prev.into_iter().find(|&p| self.in_view(me, p)) {
                rec.objective = CHASE_REMEMBERED;
                rec.goal = p;
                return p;
            }
        }
        self.wander(me, facing, rec)
    }

    /// `AIWander` (`02190854`): the tile the monster heads to, written to `rec` with the
    /// objective. A corridor tile picks the first direction that can be walked (objective 3) or a
    /// random neighbour (6). A room tile heads for one of the room's exits (objective 4, kept
    /// until the monster is chosen again), or, standing on a junction, steps out to the corridor
    /// (3); a room with no exits draws a random neighbour (6). When no branch fires the record
    /// is left as it was, as the game's is.
    // shortcut: the mobility class is 0 (a regular walker). `+0xF0` is set from the movement roll
    // at spawn (`02179CFC`) and read here (see [`AiRecord`]).
    fn wander(&mut self, me: (i16, i16), facing: usize, rec: &mut AiRecord) -> (i16, i16) {
        if rec.random_walk {
            return self.stand_still(me, rec);
        }
        let facing = facing % 8;
        let tile = self.floor.tile(i32::from(me.0), i32::from(me.1));
        let room = tile.map_or(NO_ROOM, |t| t.room);
        let on_junction = tile.is_some_and(|t| t.terrain & floor::TERRAIN_JUNCTION != 0);
        if room == NO_ROOM {
            let jitter = tile.is_some_and(|t| STRAIGHT_MASKS.contains(&t.walkable_neighbors[0]));
            let mut dir = facing;
            if jitter {
                dir = self.rng.int(8) as usize;
            }
            // The 8 candidates: `facing` (or the roll), then alternately either side of it.
            for k in [0, 1, 7, 2, 6, 3, 5, 4] {
                let d = (dir + k) % 8;
                // After a roll the way back, `facing + 4`, is skipped.
                if jitter && d == (facing + 4) % 8 {
                    continue;
                }
                if self.can_move(me, d).0 {
                    *rec = AiRecord {
                        objective: ROAM,
                        goal: step(me, d),
                        ..*rec
                    };
                    return rec.goal;
                }
            }
            return self.stand_still(me, rec);
        }
        if rec.objective != LEAVE_ROOM {
            let exits = self.floor.room_exits(room);
            if exits.is_empty() {
                return self.stand_still(me, rec);
            }
            for _ in 0..10 {
                let exit = exits[self.rng.int(exits.len() as i32) as usize];
                if exit != me {
                    rec.objective = LEAVE_ROOM;
                    rec.goal = exit;
                    return exit;
                }
            }
        }
        if on_junction {
            let mut d = self.rng.int(8) as usize;
            for _ in 0..8 {
                d &= 7;
                let n = step(me, d);
                let in_corridor = self
                    .floor
                    .tile(i32::from(n.0), i32::from(n.1))
                    .is_some_and(|t| t.room == NO_ROOM);
                if in_corridor && self.can_move(me, d).0 {
                    rec.objective = ROAM;
                    rec.goal = n;
                    return n;
                }
                d += 1;
            }
        }
        rec.goal
    }

    /// The wander's last resort: a random neighbour as the goal, objective 6.
    fn stand_still(&mut self, me: (i16, i16), rec: &mut AiRecord) -> (i16, i16) {
        rec.objective = STAND_STILL;
        rec.goal = step(me, self.rng.int(8) as usize);
        rec.goal
    }

    /// `DecideMovement` (`02190FEC`) for the monster at `me` heading to `goal`: the plan and
    /// whether the monster ends flagged `aiAllySkip` (`+0x116`).
    ///
    /// In the game's order: the direct step (ok: walk). Blocked by a monster, a team member in
    /// phase 1 (`+0x117 == 0`) passes flagged at once (branch 2a); otherwise a goal that is
    /// exactly that adjacent tile passes unflagged (2b). Then the candidate loop tries the two
    /// 45-degree turns, or four turns when `mover.wide` (2d); for a team member on a diagonal
    /// with both axis distances under 3 and unequal, one of the two 45-degree turns is
    /// disabled (2c). A monster seen on the way flags a non-leader that passes at the end.
    /// `docs/re/ai.md` and #73 investigator b P4.2.
    // shortcut: the 90-degree turns of a run-away or turn-around state (`02180C6C`,
    // `0219C3CC`) and the table `0x02191390` (read as Red's `0, 1, 7, 2, 6`) are not read; no
    // caller sets `wide` yet (it needs the run-away predicate or `+0x73`, tactic 8). The flag
    // `+0x71` is read as clear at the start of each turn, and a leader never gets here.
    fn decide_movement(&self, me: (i16, i16), goal: (i16, i16), mover: Mover) -> (Plan, bool) {
        if me == goal {
            return (Plan::Pass, false);
        }
        let dir = direction_towards(me, goal) as usize;
        let (ok, monster) = self.can_move(me, dir);
        if ok {
            return (Plan::Walk(dir), false);
        }
        let mut blocked_by_monster = false;
        if monster {
            if mover.team && !mover.recalc {
                return (Plan::Pass, true);
            }
            if step(me, dir) == goal {
                return (Plan::Pass, false);
            }
            blocked_by_monster = true;
        }
        let mut enabled = [true; 5];
        if mover.team && dir & 1 == 1 {
            let dx = (i32::from(me.0) - i32::from(goal.0)).abs();
            let dy = (i32::from(me.1) - i32::from(goal.1)).abs();
            if dx < 3 && dy < 3 && dx != dy {
                // With `dir & 2` clear the turn at index 2 goes when x is the longer axis and
                // index 1 when y is; with it set, the other way round.
                let off = if (dir & 2 == 0) == (dx > dy) { 2 } else { 1 };
                enabled[off] = false;
            }
        }
        let count = if mover.wide { 5 } else { 3 };
        let tries: Vec<(usize, bool, bool)> = TURNS
            .iter()
            .enumerate()
            .take(count)
            .skip(1)
            .map(|(n, turn)| {
                let (ok, monster) = self.can_move(me, (dir + turn) % 8);
                (n, ok, monster)
            })
            .collect();
        // A terrain-blocked candidate (`02190FEC`, first loop) re-enables both dropped turns.
        if tries.iter().any(|&(_, ok, monster)| !ok && !monster) {
            enabled = [true; 5];
        }
        for (n, ok, monster) in tries {
            if ok && enabled[n] {
                return (Plan::Walk((dir + TURNS[n]) % 8), false);
            }
            blocked_by_monster |= monster;
        }
        // A non-leader that saw a monster in the way skips to the end-of-turn pass.
        (Plan::Pass, blocked_by_monster)
    }

    /// `CanAIMonsterMoveInDirection` (`02180DF8`) from `me` in direction index `dir`: whether the
    /// step is allowed, and whether a monster stands on the tile (which blocks it).
    ///
    /// In the game's order: the target tile's wall bit `0x10` blocks; the monster-house bit
    /// `0x40`, a trap and lava block only with IQ skills 15, 14 and 20, which a plain monster
    /// lacks; the mobility class (plain: regular, class 0) reads the current tile's walkable
    /// byte `+6` ANDed with the direction's bit; last, a monster on the tile fails the move and
    /// sets the flag.
    // shortcut: every monster is class 0. The Mobile Scarf test (item 0x09, `has_held_item`) waits
    // with the class-3 wall byte: `02148F50`'s rule that gives the class 3 mask is not in the docs.
    // The IQ skills, status `+0xC7` and the species mobility (`0218267C`) are not kept. The floor
    // generator does not fill `walkable_neighbors`, so the regular byte is derived from the terrain
    // by the mask writer's rule (`02148F50`, `docs/re/turns.md`, "Movement") instead of being read.
    fn can_move(&self, me: (i16, i16), dir: usize) -> (bool, bool) {
        let (dx, dy) = DIRECTIONS[dir].delta();
        let (x, y) = (i32::from(me.0) + dx, i32::from(me.1) + dy);
        let Some(tile) = self.floor.tile(x, y) else {
            return (false, false);
        };
        if tile.terrain & floor::TERRAIN_IMPASSABLE_WALL != 0
            || !self.regular_mask_allows(i32::from(me.0), i32::from(me.1), dx, dy)
        {
            return (false, false);
        }
        let monster = self
            .team
            .iter()
            .chain(self.wild.iter())
            .any(|m| i32::from(m.pos.0) == x && i32::from(m.pos.1) == y);
        (!monster, monster)
    }

    /// The regular-class bit of the walkable byte (`+6`) of tile (`x`, `y`) for the step
    /// (`dx`, `dy`): a cardinal bit needs the neighbour to be exactly NORMAL terrain; a diagonal
    /// one needs the diagonal NORMAL and both orthogonal neighbours not walls (type 0).
    fn regular_mask_allows(&self, x: i32, y: i32, dx: i32, dy: i32) -> bool {
        let kind = |xx: i32, yy: i32| {
            self.floor
                .tile(xx, yy)
                .map_or(0, |t| t.terrain & floor::TERRAIN_TYPE_MASK)
        };
        kind(x + dx, y + dy) == floor::TERRAIN_FLOOR
            && (dx == 0 || dy == 0 || (kind(x + dx, y) != 0 && kind(x, y + dy) != 0))
    }
}

/// `02011834`: the Chebyshev distance.
fn chebyshev(a: (i16, i16), b: (i16, i16)) -> i32 {
    (i32::from(a.0) - i32::from(b.0))
        .abs()
        .max((i32::from(a.1) - i32::from(b.1)).abs())
}

/// The tile one step from `p` in direction index `dir`.
fn step(p: (i16, i16), dir: usize) -> (i16, i16) {
    let (dx, dy) = DIRECTIONS[dir % 8].delta();
    (p.0 + dx as i16, p.1 + dy as i16)
}

/// `GetDirectionTowardsPosition` (`0201187C`): the direction of the signs of the offset (0 when
/// the positions are equal), in the game's direction index.
fn direction_towards(from: (i16, i16), to: (i16, i16)) -> u8 {
    let (dx, dy) = ((to.0 - from.0).signum(), (to.1 - from.1).signum());
    DIRECTIONS
        .iter()
        .position(|d| d.delta() == (i32::from(dx), i32::from(dy)))
        .map_or(0, |p| p as u8)
}

/// Bide/charge forced move check (`0215A2C0` in `02192D24`): when `+0xAE` matches a row in
/// `tables.bide_moves` for slot `+0xB0`, returns the linked chain's head slot index.
fn bide_forced_slot(info: &EntityInfo, tables: &CombatTables) -> Option<usize> {
    if info.status.enraged == 0 {
        return None;
    }
    let idx = usize::from(info.bide_move_slot);
    let slot = info.moves.get(idx)?;
    if slot.flags & MoveSlot::HOLDS_MOVE == 0 {
        return None;
    }
    let matched = tables
        .bide_moves
        .iter()
        .take_while(|&&(id, _)| id != 0)
        .any(|&(id, st)| id == slot.id && st == info.status.enraged);
    if !matched {
        return None;
    }
    let mut head = idx;
    while head > 0 && info.moves[head].flags & MoveSlot::LINKED != 0 {
        head -= 1;
    }
    Some(head)
}

/// PP Checker (`IQ_PP_CHECKER`, bit 6) linked-move pass (`02192D24`): disables any linked
/// chain of length >= 2 whose minimum PP is below 2.
fn can_use_link_flags(info: &EntityInfo) -> [bool; 4] {
    let mut can_use = [true; 4];
    if !info.has_iq_skill(IQ_PP_CHECKER) {
        return can_use;
    }
    let slots = &info.moves;
    let mut head = 0usize;
    let mut min_pp = 99u8;
    let mut i = 0usize;
    while i < slots.len() && slots[i].flags & MoveSlot::HOLDS_MOVE != 0 {
        if i == 0 || slots[i].flags & MoveSlot::LINKED != 0 {
            min_pp = min_pp.min(slots[i].pp);
        } else {
            if head + 1 < i && min_pp < 2 {
                can_use[head..i].fill(false);
            }
            head = i;
            min_pp = slots[i].pp;
        }
        i += 1;
    }
    if head + 1 < i && min_pp < 2 {
        can_use[head..i].fill(false);
    }
    can_use
}

/// `02159E58` / `02159D8C`: whether move slot `idx` (or a move in its linked chain) is usable.
fn move_slot_usable(info: &EntityInfo, idx: usize, check_pp: bool, moves: &[Move]) -> bool {
    let Some(head) = info.moves.get(idx) else {
        return false;
    };
    if head.flags & MoveSlot::HOLDS_MOVE == 0
        || head.flags & MoveSlot::LINKED != 0
        || head.flags & MoveSlot::DISABLED != 0
        || head.flags2 & MoveSlot::SEALED != 0
    {
        return false;
    }
    for k in idx..info.moves.len() {
        let slot = &info.moves[k];
        if k > idx && slot.flags & MoveSlot::LINKED == 0 {
            break;
        }
        if slot.id == MOVE_REGULAR_ID {
            return true;
        }
        if slot.flags & MoveSlot::DISABLED != 0 || slot.flags2 & MoveSlot::SEALED != 0 {
            continue;
        }
        if check_pp && slot.pp == 0 {
            continue;
        }
        if info.status.cringe == 5
            && !moves
                .get(usize::from(slot.id))
                .is_some_and(|mv| mv.ignores_taunted)
        {
            continue;
        }
        if info.status.cringe == 6 && slot.flags & MoveSlot::LAST_USED == 0 {
            continue;
        }
        return true;
    }
    false
}

/// `02181904` (`HasNegativeStatus`, `docs/re/ai.md`): whether `info` has a negative status.
fn has_negative_status(info: &EntityInfo) -> bool {
    let s = &info.status;
    matches!(s.sleep, 1 | 3 | 4)
        || s.burn_class != 0
        || (s.frozen != 0 && s.frozen != 5)
        || s.cringe != 0
        || matches!(s.curse, status::CURSED | status::DECOY)
        || s.leech_seed != 0
        || s.sure_shot == status::WHIFFER
        || matches!(s.blinker, status::BLINKER | status::CROSS_EYED)
        || s.muzzled == status::MUZZLED
        || info.speed_down.iter().any(|&c| c != 0)
        || info
            .moves
            .iter()
            .any(|m| m.flags & MoveSlot::HOLDS_MOVE != 0 && m.flags2 & MoveSlot::SEALED != 0)
}

/// `021818D0` (`IsSleeping`): `+0x99` in `{1, 3, 5}`.
fn is_ai_sleeping(info: &EntityInfo) -> bool {
    matches!(info.status.sleep, 1 | 3 | 5)
}

/// Direction index from `from` to `to` if they lie on one of the 8 cardinal/diagonal lines
/// within `max_range` tiles (`02192618`).
fn line_direction(from: (i16, i16), to: (i16, i16), max_range: i32) -> Option<usize> {
    let dx = i32::from(to.0) - i32::from(from.0);
    let dy = i32::from(to.1) - i32::from(from.1);
    let dist = dx.abs().max(dy.abs());
    if dist == 0 || dist >= 11 || dist > max_range {
        return None;
    }
    if dx != 0 && dy != 0 && dx.abs() != dy.abs() {
        return None;
    }
    let step = (dx.signum(), dy.signum());
    DIRECTIONS.iter().position(|d| d.delta() == step)
}

/// Filters `dirs` / `weights` to the maximum weight and draws `DungeonRandInt(sum)`.
fn pick_max_weighted(
    rng: &mut crate::rng::DungeonRng,
    dirs: &[usize],
    weights: &mut [i32],
) -> Option<(usize, i32)> {
    let max_w = weights.iter().copied().max()?;
    let mut sum = 0i32;
    for w in weights.iter_mut() {
        if *w != max_w {
            *w = 0;
        } else {
            sum += *w;
        }
    }
    if sum <= 0 {
        return None;
    }
    let mut rem = rng.int(sum);
    for (&dir, &w) in dirs.iter().zip(weights.iter()) {
        if w == 0 {
            continue;
        }
        rem -= w;
        if rem < 0 {
            return Some((dir, max_w));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use crate::rng::DungeonRng;

    /// A fractional turn in which a speed stage 1 monster acts.
    const K: u8 = 3;
    use crate::floor::{Floor, Room};
    use crate::state::{EntityInfo, GameState, Monster, wild_monster};

    /// A 56 by 32 open room with a leader at `leader`, and wild monsters at `wild`.
    fn room_with(leader: (i16, i16), wild: &[(i16, i16)]) -> GameState {
        let info = EntityInfo {
            species: 1,
            apparent_species: 1,
            not_team_member: false,
            is_team_leader: true,
            level: 8,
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
            belly: 100_000,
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
        let mut floor = Floor::new();
        for x in 0..56 {
            for y in 0..32 {
                let t = floor.tile_mut(x, y).unwrap();
                t.terrain = floor::TERRAIN_FLOOR;
                t.room = 0;
            }
        }
        floor.rooms.push(Room {
            x0: 0,
            y0: 0,
            x1: 56,
            y1: 32,
            revealed: true,
        });
        let leader = Monster {
            pos: leader,
            visible: true,
            info,
        };
        let mut g = GameState::in_dungeon(1, floor, vec![leader], 0).unwrap();
        let d = g.dungeon_mut().unwrap();
        d.wild = wild.iter().map(|&p| wild_monster(7, 4, p)).collect();
        g
    }

    /// The weights of the combat tests' tables for 0 to 4 enabled slots (their own values).
    const REGULAR: [i32; 5] = [9, 7, 5, 3, 1];

    /// A leader at (10, 10) with a wild monster beside it at (11, 10) that holds `moves` (the
    /// move ID, the AI flag byte and the PP of each slot), and the combat data's move table.
    fn duel(
        moves: &[(u16, u8, u8)],
        weights: &[(u16, u8)],
    ) -> (GameState, Vec<rescue_data::moves::Move>) {
        let mut g = room_with((10, 10), &[(11, 10)]);
        let d = g.dungeon_mut().unwrap();
        for (slot, &(id, flags, pp)) in d.wild[0].info.moves.iter_mut().zip(moves) {
            *slot = MoveSlot {
                flags,
                flags2: 0,
                id,
                pp,
                ginseng: 0,
            };
        }
        let mut list = vec![crate::combat::tests::move_of(
            REGULAR_ATTACK,
            1,
            0,
            [100; 3],
            0,
        )];
        for &(id, weight) in weights {
            let mut mv = crate::combat::tests::move_of(id, 40, 1, [100; 3], 0);
            mv.ai_weight = weight;
            list.push(mv);
        }
        (g, crate::combat::tests::table(&list))
    }

    /// Runs the wild loop with `seed` and checks the draws against the game's order: `pick`
    /// (the weighted pick's total, if any), then `used`, the move slot the monster is expected to use (the move's own target draw, the
    /// use and its PP) or the regular attack's resolve, then the end-of-turn roll. Returns the
    /// dungeon.
    fn check_turn(
        g: &GameState,
        moves: &[rescue_data::moves::Move],
        seed: u32,
        pick: Option<i32>,
        used: impl Fn(i32) -> Option<usize>,
    ) -> Dungeon {
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut actual = g.dungeon().unwrap().clone();
        actual.rng = crate::rng::DungeonRng::new(seed);
        let mut model = actual.clone();
        actual.run_wild_monsters(K, Some(&data));
        actual.flush_moves();

        let roll = pick.map_or(0, |total| model.rng.int(total));
        let attack = Effect::Damage {
            arg8: REGULAR_ATTACK_ARG8,
        };
        match used(roll) {
            Some(slot) => {
                model.rng.int(1);
                let id = model.wild[0].info.moves[slot].id;
                let mv = &moves[usize::from(id)];
                let effect = move_effects::effect_of(id).unwrap();
                model.strike(Slot::Wild(0), slot, &[Slot::Team(0)], mv, &effect, &data);
            }
            None => {
                let mv = &moves[usize::from(REGULAR_ATTACK)];
                model.resolve_all(Slot::Wild(0), &[Slot::Team(0)], mv, &attack, &data);
            }
        }
        model.rng.int(100);
        assert_eq!(actual.rng, model.rng, "seed {seed}");
        assert_eq!(actual.team[0].info.hp, model.team[0].info.hp, "seed {seed}");
        assert_eq!(
            actual.wild[0].info.moves, model.wild[0].info.moves,
            "seed {seed}"
        );
        actual
    }

    #[test]
    fn one_usable_move_weighs_its_ai_weight_against_the_regular_attacks_table_entry() {
        // One enabled move of weight 6: the total is 6 + table[1], and the pick uses the move
        // when the roll is within its weight, the regular attack otherwise.
        let (g, moves) = duel(&[(0x9A, 5, 10)], &[(0x9A, 6)]);
        let total = 6 + REGULAR[1];
        let (mut by_move, mut by_regular) = (false, false);
        for seed in 0..64 {
            let d = check_turn(&g, &moves, seed, Some(total), |roll| {
                (roll <= 6).then_some(0)
            });
            let used = d.wild[0].info.moves[0].pp == 9;
            by_move |= used;
            by_regular |= !used;
            assert_eq!(d.wild[0].pos, (11, 10), "an attack does not move");
            assert_eq!(d.wild[0].info.direction, 6, "it faces the leader");
        }
        assert!(by_move && by_regular, "both branches must be reached");
    }

    #[test]
    fn several_usable_moves_pick_by_running_sum_in_slot_order() {
        // Two enabled moves of weights 3 and 4: n = 2, total 3 + 4 + table[2].
        let (g, moves) = duel(&[(0x9A, 5, 10), (0x104, 5, 10)], &[(0x9A, 3), (0x104, 4)]);
        let total = 3 + 4 + REGULAR[2];
        let mut seen = [false; 3];
        for seed in 0..96 {
            let d = check_turn(&g, &moves, seed, Some(total), |roll| match roll {
                ..=3 => Some(0),
                4..=7 => Some(1),
                _ => None,
            });
            let pps = (d.wild[0].info.moves[0].pp, d.wild[0].info.moves[1].pp);
            seen[match pps {
                (9, 10) => 0,
                (10, 9) => 1,
                _ => 2,
            }] = true;
        }
        assert_eq!(seen, [true; 3]);
    }

    /// The wild totals of `#358` P7: a Tackle-only monster (Pidgey) and an Absorb-only one
    /// (Sunkern), with the table entry for one enabled move set to the remainder.
    fn total_case(weight: u8, total: i32) {
        let (g, moves) = duel(&[(0x9A, 5, 10)], &[(0x9A, weight)]);
        let mut tables = crate::combat::tests::tables();
        tables.regular_attack_weight[1] = (total - i32::from(weight)) as i16;
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let (mut by_move, mut by_regular) = (false, false);
        for seed in 0..64 {
            let mut actual = g.dungeon().unwrap().clone();
            actual.rng = crate::rng::DungeonRng::new(seed);
            let mut model = actual.clone();
            actual.run_wild_monsters(K, Some(&data));
            actual.flush_moves();
            let roll = model.rng.int(total);
            if roll <= i32::from(weight) {
                by_move = true;
                model.rng.int(1); // the move's own target draw
                let mv = &moves[0x9A];
                let effect = move_effects::effect_of(0x9A).unwrap();
                model.strike(Slot::Wild(0), 0, &[Slot::Team(0)], mv, &effect, &data);
            } else {
                by_regular = true; // the regular attack draws no target
                let mv = &moves[usize::from(REGULAR_ATTACK)];
                let effect = Effect::Damage {
                    arg8: REGULAR_ATTACK_ARG8,
                };
                model.resolve_all(Slot::Wild(0), &[Slot::Team(0)], mv, &effect, &data);
            }
            model.rng.int(100);
            assert_eq!(actual.rng, model.rng, "total {total}, seed {seed}");
        }
        assert!(by_move && by_regular);
    }

    #[test]
    fn a_tackle_only_monster_rolls_against_45_and_a_sunkern_against_35() {
        total_case(10, 45);
        total_case(5, 35);
    }

    #[test]
    fn a_wild_tackle_on_the_partner_draws_the_games_list_and_hurts_the_partner() {
        // #505 row 16: the leader is away and the partner stands next to the wild monster. The
        // game draws `Int(45)@02193260`, no draw in `02191F84`, `Int(1)@02192CC0`, then Execute's
        // `100, 100, 100, 16384, 100` (`0215A950`, `0217C02C`, `0217C698`, `0217C720`,
        // `0215A950`), then the end-of-turn `Int(100)`.
        let (mut g, moves) = duel(&[(0x9A, 5, 10)], &[(0x9A, 10)]);
        let mut tables = crate::combat::tests::tables();
        tables.regular_attack_weight[1] = 35;
        let d = g.dungeon_mut().unwrap();
        let partner = Monster {
            pos: (12, 10),
            ..d.team[0].clone()
        };
        d.team[0].pos = (3, 3);
        d.team.push(partner);
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut hit = false;
        for seed in 0..64 {
            let mut actual = g.dungeon().unwrap().clone();
            actual.rng = crate::rng::DungeonRng::new(seed);
            let mut model = actual.clone();
            actual.run_wild_monsters(K, Some(&data));
            actual.flush_moves();
            if model.rng.int(45) > 10 {
                continue; // the roll landed on the regular attack
            }
            for total in [1, 100, 100, 100, 16384, 100, 100] {
                model.rng.int(total);
            }
            assert_eq!(actual.rng, model.rng, "seed {seed}");
            assert_eq!(actual.team[0].info.hp, g.dungeon().unwrap().team[0].info.hp);
            hit |= actual.team[1].info.hp < g.dungeon().unwrap().team[1].info.hp;
        }
        assert!(hit, "the Tackle must reach the partner");
    }

    #[test]
    fn with_no_enabled_move_the_regular_attack_is_picked_by_table_entry_0() {
        // The slots exist and have PP but none is enabled for the AI (bit 2 clear): the total is
        // table[0], so the roll always lands on the regular attack.
        let (g, moves) = duel(&[(0x9A, 1, 10)], &[(0x9A, 6)]);
        for seed in 0..8 {
            let d = check_turn(&g, &moves, seed, Some(REGULAR[0]), |_| None);
            assert_eq!(d.wild[0].info.moves[0].pp, 10);
        }
    }

    #[test]
    fn a_monster_with_no_pp_skips_the_pick_and_uses_struggle_with_its_recoil() {
        let (g, moves) = duel(&[(0x9A, 5, 0)], &[(0x9A, 6), (move_effects::STRUGGLE, 0)]);
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        for seed in 0..8 {
            let mut actual = g.dungeon().unwrap().clone();
            actual.rng = crate::rng::DungeonRng::new(seed);
            let mut model = actual.clone();
            actual.run_wild_monsters(K, Some(&data));
            actual.flush_moves();
            // No pick; the target draw, Struggle's resolve and recoil, then the end-of-turn roll.
            model.rng.int(1);
            let mv = &moves[usize::from(move_effects::STRUGGLE)];
            model.resolve_all(
                Slot::Wild(0),
                &[Slot::Team(0)],
                mv,
                &Effect::Struggle,
                &data,
            );
            model.rng.int(100);
            assert_eq!(actual.rng, model.rng, "seed {seed}");
            assert_eq!(actual.team[0].info.hp, model.team[0].info.hp, "seed {seed}");
            assert_eq!(actual.wild[0].info.hp, model.wild[0].info.hp, "seed {seed}");
            assert_eq!(actual.wild[0].info.moves, model.wild[0].info.moves);
        }
    }

    #[test]
    fn a_wild_monster_removed_by_recoil_does_not_make_the_next_one_skip_its_turn() {
        let mut g = room_with((10, 10), &[(11, 10), (9, 10)]);
        let moves = duel(&[], &[(move_effects::STRUGGLE, 0)]).1;
        let d = g.dungeon_mut().unwrap();
        for w in &mut d.wild {
            w.info.moves[0] = MoveSlot {
                flags: 0x01,
                flags2: 0,
                id: 0x9A,
                pp: 0,
                ginseng: 0,
            };
        }
        // The leader gets 100 HP: a wild hit is 30 with the `attack / 3` term (#512), which would
        // kill a 30 HP leader and change the draws.
        d.team[0].info.hp = 100;
        d.team[0].info.max_hp = 100;
        // The first monster dies of its recoil; the second must still act.
        d.wild[0].info.hp = 1;
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut model = d.clone();
        d.run_wild_monsters(K, Some(&data));
        d.flush_moves();
        let mv = &moves[usize::from(move_effects::STRUGGLE)];
        // A: target draw, Struggle, removed (no end of turn). B, now at index 0: the same, then
        // its end of turn.
        model.rng.int(1);
        model.resolve_all(
            Slot::Wild(0),
            &[Slot::Team(0)],
            mv,
            &Effect::Struggle,
            &data,
        );
        assert_eq!(model.wild.len(), 1);
        model.rng.int(1);
        model.resolve_all(
            Slot::Wild(0),
            &[Slot::Team(0)],
            mv,
            &Effect::Struggle,
            &data,
        );
        model.rng.int(100);
        assert_eq!(d.wild.len(), 1);
        assert_eq!(d.rng, model.rng);
        assert_eq!(d.team[0].info.hp, model.team[0].info.hp);
    }

    #[test]
    fn with_no_foe_adjacent_the_pick_is_drawn_and_nothing_else_attacks() {
        let (mut g, moves) = duel(&[(0x9A, 5, 10)], &[(0x9A, 6)]);
        g.dungeon_mut().unwrap().wild[0].pos = (14, 10);
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let d = g.dungeon_mut().unwrap();
        let mut expected = d.rng;
        d.run_wild_monsters(K, Some(&data));
        d.flush_moves();
        // The pick, then the end-of-turn roll; the walk draws nothing.
        expected.int(6 + REGULAR[1]);
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(d.team[0].info.hp, 30);
        assert_eq!(d.wild[0].pos, (13, 10));
    }

    #[test]
    fn a_wild_attack_that_defeats_the_leader_ends_the_command_with_its_defeat() {
        let (mut g, moves) = duel(&[(0x9A, 5, 10)], &[(0x9A, 6)]);
        let d = g.dungeon_mut().unwrap();
        d.team[0].info.hp = 1;
        d.team[0].info.defence = [0, 0];
        d.wild[0].info.attack = [200, 200];
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut defeated = false;
        for _ in 0..30 {
            if g.step_with(Command::Wait, &data) == crate::command::Outcome::LeaderDefeated {
                defeated = true;
                break;
            }
        }
        assert!(
            defeated,
            "the wild monster's hits must take the leader down"
        );
        assert!(g.dungeon().is_none());
    }

    #[test]
    fn a_walk_turn_draws_the_pick_and_the_end_of_turn_and_steps_toward_the_leader() {
        let mut g = room_with((12, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        // `Int(35)@02193260`, then `Int(100)@02186894`; the walk itself draws nothing.
        expected.int(35);
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(d.wild[0].pos, (6, 5));
        assert_eq!(d.wild[0].info.direction, 2);
    }

    #[test]
    fn a_walker_draws_its_end_of_turn_at_the_flush_after_the_leaders() {
        // #510: a walk only marks the monster; the flush draws the leader's, then the walkers'.
        let mut g = room_with((12, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        let belly = d.team[0].info.belly;
        d.pending_end_of_turns = 1;
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        // The pick only: no end-of-turn draw yet, the leader's belly has not ticked.
        expected.int(35);
        assert_eq!(d.rng, expected);
        assert_eq!(d.team[0].info.belly, belly);
        d.flush_moves();
        expected.int(100); // the leader
        expected.int(100); // the wild walker
        assert_eq!(d.rng, expected);
        assert!(d.team[0].info.belly < belly);
        assert_eq!(d.pending_end_of_turns, 0);
        // Nothing is pending any more.
        d.flush_moves();
        assert_eq!(d.rng, expected);
    }

    #[test]
    fn a_wander_turn_in_a_straight_corridor_rolls_a_direction_and_steps_that_way() {
        let mut g = room_with((50, 28), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        // The monster is in a corridor (no room) the leader is too far to see from.
        for x in 0..56 {
            for y in 0..32 {
                let t = d.floor.tile_mut(x, y).unwrap();
                t.room = NO_ROOM;
                t.walkable_neighbors = [0x55, 0, 0, 0];
            }
        }
        d.floor.rooms.clear();
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        expected.int(35);
        let roll = expected.int(8) as usize;
        expected.int(100);
        assert_eq!(d.rng, expected);
        // Facing 0, so the way back is 4; the roll is taken unless it is that.
        let dir = if roll == 4 { 5 } else { roll };
        assert_eq!(d.wild[0].pos, step((5, 5), dir));
    }

    /// `room_with`, with the room cut to 20 by 20 so the leader at (50, 28) is out of sight.
    fn room_apart(wild: (i16, i16)) -> GameState {
        let mut g = room_with((50, 28), &[wild]);
        let d = g.dungeon_mut().unwrap();
        d.floor.rooms[0].x1 = 20;
        d.floor.rooms[0].y1 = 20;
        g
    }

    #[test]
    fn seeding_draws_one_exit_per_room_monster_and_the_first_turn_draws_none() {
        let mut g = room_apart((5, 5));
        let d = g.dungeon_mut().unwrap();
        for (x, y) in [(10, 5), (12, 19)] {
            d.floor.tile_mut(x, y).unwrap().terrain |= floor::TERRAIN_JUNCTION;
        }
        let mut expected = d.rng;
        d.seed_wild_ai(true);
        expected.int(2);
        assert_eq!(d.rng, expected);
        let rec = *d.ai.wild.values().next().unwrap();
        assert_eq!(rec.objective, LEAVE_ROOM);
        d.run_wild_monsters(K, None);
        d.flush_moves();
        expected.int(35);
        expected.int(100);
        assert_eq!(d.rng, expected);
    }

    #[test]
    fn restoring_seeds_the_first_foreign_exit_without_a_draw_and_skips_monsters_outside_rooms() {
        let mut g = room_apart((10, 5));
        let d = g.dungeon_mut().unwrap();
        for (x, y) in [(10, 5), (12, 19)] {
            d.floor.tile_mut(x, y).unwrap().terrain |= floor::TERRAIN_JUNCTION;
        }
        // A second monster on a tile that belongs to no room.
        d.floor.tile_mut(30, 10).unwrap().room = NO_ROOM;
        d.wild.push(wild_monster(7, 4, (30, 10)));
        let before = d.rng;
        d.seed_wild_ai(false);
        assert_eq!(d.rng, before, "no draw");
        assert_eq!(d.ai.wild.len(), 1);
        let rec = d.ai.wild[&(10, 5)];
        assert_eq!(rec.objective, LEAVE_ROOM);
        assert_eq!(
            rec.goal,
            (12, 19),
            "the first exit that is not its own tile"
        );
    }

    /// A forced spawn: a species-7 monster at `at`, set up as `try_spawn_wild` does after its slot.
    fn forced_spawn(
        leader: (i16, i16),
        at: (i16, i16),
        chance: u8,
        random_walk: bool,
    ) -> (GameState, DungeonRng) {
        let mut g = room_apart(at);
        g.dungeon_mut().unwrap().team[0].pos = leader;
        let d = g.dungeon_mut().unwrap();
        d.ai.chance_asleep = vec![0, 0, 0, 0, 0, 0, 0, chance];
        let expected = d.rng;
        d.setup_spawned_wild(at, random_walk);
        (g, expected)
    }

    #[test]
    fn a_spawn_in_a_room_draws_the_exit_then_the_sleep_roll() {
        let mut g = room_apart((5, 5));
        let d = g.dungeon_mut().unwrap();
        let exits: [(i16, i16); 3] = [(5, 5), (10, 5), (12, 19)];
        for (x, y) in exits {
            d.floor.tile_mut(x.into(), y.into()).unwrap().terrain |= floor::TERRAIN_JUNCTION;
        }
        let mut expected = d.rng;
        d.setup_spawned_wild((5, 5), false);
        // The exit count is the draw's bound; the monster's own tile is retried.
        let goal = loop {
            let e = exits[expected.int(3) as usize];
            if e != (5, 5) {
                break e;
            }
        };
        expected.int(100);
        assert_eq!(d.rng, expected);
        let rec = d.ai.wild[&(5, 5)];
        assert_eq!((rec.objective, rec.goal), (LEAVE_ROOM, goal));
        assert!(!d.wild[0].info.is_asleep());
    }

    #[test]
    fn a_spawn_in_a_corridor_takes_the_corridor_branch_and_draws_no_exit() {
        let mut g = room_apart((5, 5));
        let d = g.dungeon_mut().unwrap();
        d.floor.tile_mut(5, 5).unwrap().room = NO_ROOM;
        let mut expected = d.rng;
        d.setup_spawned_wild((5, 5), false);
        // Open neighbours that are not a straight run: the first walkable direction, no draw.
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(d.ai.wild[&(5, 5)].objective, ROAM);
    }

    #[test]
    fn a_spawn_that_sees_the_team_targets_it_and_draws_only_the_sleep_roll() {
        let (g, mut expected) = forced_spawn((5, 12), (5, 5), 0, false);
        let d = g.dungeon().unwrap();
        expected.int(100);
        assert_eq!(d.rng, expected);
        let rec = d.ai.wild[&(5, 5)];
        assert_eq!((rec.objective, rec.goal), (CHASE_TARGET, (5, 12)));
    }

    #[test]
    fn the_movement_flag_is_set_after_the_first_wander_and_read_by_the_next() {
        // `02179CFC`: the first objective (line 19) runs before `+0xF0` is written (line 31).
        let mut g = room_apart((5, 5));
        let d = g.dungeon_mut().unwrap();
        let exits: [(i16, i16); 3] = [(5, 5), (10, 5), (12, 19)];
        for (x, y) in exits {
            d.floor.tile_mut(x.into(), y.into()).unwrap().terrain |= floor::TERRAIN_JUNCTION;
        }
        let mut expected = d.rng;
        d.setup_spawned_wild((5, 5), true);
        let goal = loop {
            let e = exits[expected.int(3) as usize];
            if e != (5, 5) {
                break e;
            }
        };
        expected.int(100);
        assert_eq!(
            d.rng, expected,
            "the spawn's exit and sleep draws are unchanged"
        );
        let mut rec = d.ai.wild[&(5, 5)];
        assert_eq!((rec.objective, rec.goal), (LEAVE_ROOM, goal));
        assert!(rec.random_walk, "the record keeps the flag");
        // The next wander takes the random-neighbour branch.
        d.wander((5, 5), 0, &mut rec);
        expected.int(8);
        assert_eq!(d.rng, expected);
        assert_eq!(rec.objective, STAND_STILL);
    }

    #[test]
    fn a_sleeping_spawn_gets_the_no_countdown_sleep_when_the_roll_is_below_the_species_chance() {
        // The roll after the wander's draw is a fixed value of this seed: bracket it.
        let (g, mut probe) = forced_spawn((50, 28), (5, 5), 0, false);
        let _ = g;
        let roll = {
            // The room has no exits, so the wander draws a neighbour (`Int(8)`) first.
            probe.int(8);
            probe.int(100) as u8
        };
        let (g, _) = forced_spawn((50, 28), (5, 5), roll + 1, false);
        let s = g.dungeon().unwrap().wild[0].info.status;
        assert_eq!((s.sleep, s.sleep_turns), (status::SLEEP, status::NO_END));
        assert!(g.dungeon().unwrap().wild[0].info.is_asleep());
        let (g, _) = forced_spawn((50, 28), (5, 5), roll, false);
        assert!(!g.dungeon().unwrap().wild[0].info.is_asleep());
    }

    #[test]
    fn a_monster_in_a_room_with_exits_draws_one_exit_and_walks_there_without_more_draws() {
        let mut g = room_apart((5, 5));
        let d = g.dungeon_mut().unwrap();
        let exits: [(i16, i16); 2] = [(10, 5), (12, 19)];
        for (x, y) in exits {
            d.floor.tile_mut(x.into(), y.into()).unwrap().terrain |= floor::TERRAIN_JUNCTION;
        }
        assert_eq!(d.floor.room_exits(0), exits);
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        // Pick, the exit draw (`Int(count)`, one try as it is not the monster's tile), end.
        expected.int(35);
        let goal = exits[expected.int(2) as usize];
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(
            d.wild[0].pos,
            step((5, 5), direction_towards((5, 5), goal) as usize)
        );
        // Objective 4 stays: the next turns draw the pick and the end of turn only.
        for _ in 0..3 {
            d.run_wild_monsters(K, None);
            d.flush_moves();
            expected.int(35);
            expected.int(100);
            assert_eq!(d.rng, expected);
        }
        assert_eq!(
            d.ai.wild.values().next().map(|r| (r.objective, r.goal)),
            Some((4, goal))
        );
    }

    #[test]
    fn a_monster_on_a_junction_holding_objective_4_steps_out_to_the_corridor() {
        let mut g = room_apart((5, 5));
        let d = g.dungeon_mut().unwrap();
        d.floor.tile_mut(5, 5).unwrap().terrain |= floor::TERRAIN_JUNCTION;
        d.floor.tile_mut(6, 5).unwrap().room = NO_ROOM;
        let held = AiRecord {
            objective: LEAVE_ROOM,
            goal: (9, 9),
            target: None,
            flags: 0,
            random_walk: false,
        };
        d.ai.wild.insert((5, 5), held);
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        // Pick, the direction roll of the step-out, end of turn: no `Int(count)` is drawn.
        expected.int(35);
        expected.int(8);
        expected.int(100);
        assert_eq!(d.rng, expected);
        let rec = *d.ai.wild.values().next().unwrap();
        assert_eq!((rec.objective, rec.goal), (ROAM, (6, 5)));
        assert_eq!(d.wild[0].pos, (6, 5));
    }

    #[test]
    fn an_exit_drawn_equal_to_the_own_tile_is_drawn_again_and_a_room_without_exits_stands_still() {
        let exits: [(i16, i16); 2] = [(5, 5), (10, 5)];
        let mut g = room_apart((5, 5));
        let d = g.dungeon_mut().unwrap();
        for (x, y) in exits {
            d.floor.tile_mut(x.into(), y.into()).unwrap().terrain |= floor::TERRAIN_JUNCTION;
        }
        let mut redrawn = false;
        for seed in 0..32 {
            let mut run = d.clone();
            run.rng = crate::rng::DungeonRng::new(seed);
            let mut model = run.rng;
            run.run_wild_monsters(K, None);
            run.flush_moves();
            model.int(35);
            // Only the other exit can be taken, so the draws end at the first one that is not (5, 5).
            for tries in 1.. {
                if model.int(2) == 1 {
                    redrawn |= tries > 1;
                    break;
                }
            }
            model.int(100);
            assert_eq!(run.rng, model, "seed {seed}");
            let rec = *run.ai.wild.values().next().unwrap();
            assert_eq!(
                (rec.objective, rec.goal),
                (LEAVE_ROOM, (10, 5)),
                "seed {seed}"
            );
        }
        assert!(redrawn, "some seed must draw the own tile first");

        // No exit: one `Int(8)` and objective 6, the goal a neighbour.
        let mut g = room_apart((5, 5));
        let d = g.dungeon_mut().unwrap();
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        expected.int(35);
        let dir = expected.int(8) as usize;
        expected.int(100);
        assert_eq!(d.rng, expected);
        let rec = *d.ai.wild.values().next().unwrap();
        assert_eq!((rec.objective, rec.goal), (STAND_STILL, step((5, 5), dir)));
    }

    #[test]
    fn a_monster_that_loses_sight_follows_the_leaders_remembered_positions() {
        let mut g = room_with((12, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        // Turn 1: the leader is seen (objective 1).
        d.run_wild_monsters(K, None);
        d.flush_moves();
        assert_eq!(d.ai.wild.values().next().map(|r| r.objective), Some(1));
        // The leader steps out of sight, leaving (12, 5) first in its trail.
        d.floor.rooms[0].x1 = 20;
        d.floor.rooms[0].y1 = 20;
        d.team[0].pos = (50, 28);
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        // Pick and end of turn only: no wander draw, the goal is the remembered tile.
        expected.int(35);
        expected.int(100);
        assert_eq!(d.rng, expected);
        let rec = *d.ai.wild.values().next().unwrap();
        assert_eq!((rec.objective, rec.goal), (2, (12, 5)));
        assert_eq!(d.wild[0].pos, (7, 5));
    }

    #[test]
    fn a_monster_blocked_by_another_defers_its_end_of_turn_to_the_end_of_the_loop() {
        // A at (5,5) heads right for the leader; B stands at (6,5) and walls close the two 45
        // degree tiles, so A cannot move. B then steps on, and A's roll comes last.
        let mut g = room_with((9, 5), &[(5, 5), (6, 5)]);
        let d = g.dungeon_mut().unwrap();
        for p in [(6, 4), (6, 6)] {
            d.floor.tile_mut(p.0, p.1).unwrap().terrain = floor::TERRAIN_IMPASSABLE_WALL;
        }
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        // A: pick. B: pick, end of turn. Then A's deferred end of turn.
        for cap in [35, 35, 100, 100] {
            expected.int(cap);
        }
        assert_eq!(d.rng, expected);
        assert_eq!((d.wild[0].pos, d.wild[1].pos), ((5, 5), (7, 5)));
    }

    #[test]
    fn a_leader_next_to_the_monster_gets_the_attack_draws_and_the_monster_stays() {
        let mut g = room_with((6, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        for cap in [35, 1, 100] {
            expected.int(cap);
        }
        assert_eq!(d.rng, expected);
        assert_eq!(d.wild[0].pos, (5, 5));
    }

    #[test]
    fn the_wild_loop_runs_in_the_leader_turn_on_gated_turns() {
        let mut g = room_with((12, 5), &[(5, 5)]);
        // Several waits cover every kind of fractional turn; the monster has closed in by then.
        for _ in 0..6 {
            assert_eq!(g.step(Command::Wait), crate::command::Outcome::Applied);
        }
        assert!(g.dungeon().unwrap().wild()[0].pos.0 > 5);
    }

    #[test]
    fn each_wild_monster_is_gated_by_its_own_speed_stage() {
        let mut g = room_with((12, 5), &[(5, 5), (5, 20)]);
        let d = g.dungeon_mut().unwrap();
        // Paralysed: stage 0 acts at 7, 15 and 23 only. Hasted: stage 2 also acts at 1.
        d.wild[0].info.status.burn_class = status::PARALYSIS;
        d.wild[1].info.speed_up[0] = 9;
        let moved = |d: &Dungeon| (d.wild[0].pos != (5, 5), d.wild[1].pos != (5, 20));
        d.run_wild_monsters(3, None);
        d.flush_moves();
        assert_eq!(moved(d), (false, true));
        // At 1 only the hasted one acts: its draws advance the generator, a paralysed one's would too.
        let before = d.rng;
        d.run_wild_monsters(1, None);
        d.flush_moves();
        assert_ne!(d.rng, before);
        assert_eq!(d.wild[0].pos, (5, 5));
        d.run_wild_monsters(7, None);
        d.flush_moves();
        assert!(d.wild[0].pos != (5, 5));
    }

    #[test]
    fn the_flags_skip_a_wild_monster_and_the_skip_once_flag_is_cleared() {
        let mut g = room_with((12, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        d.ai.wild.insert(
            (5, 5),
            AiRecord {
                flags: 0x8000,
                ..AiRecord::default()
            },
        );
        d.run_wild_monsters(K, None);
        d.flush_moves();
        assert_eq!(d.wild[0].pos, (5, 5));
        d.ai.wild.insert(
            (5, 5),
            AiRecord {
                flags: 0x4000,
                ..AiRecord::default()
            },
        );
        d.run_wild_monsters(K, None);
        d.flush_moves();
        assert_eq!((d.wild[0].pos, d.ai.wild[&(5, 5)].flags), ((5, 5), 0));
        d.run_wild_monsters(K, None);
        d.flush_moves();
        assert_ne!(d.wild[0].pos, (5, 5));
    }

    #[test]
    fn the_skip_once_flag_is_cleared_in_a_turn_the_stage_does_not_act() {
        let mut g = room_with((12, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        d.ai.wild.insert(
            (5, 5),
            AiRecord {
                flags: 0x4000,
                ..AiRecord::default()
            },
        );
        d.run_wild_monsters(1, None);
        d.flush_moves();
        assert_eq!((d.wild[0].pos, d.ai.wild[&(5, 5)].flags), ((5, 5), 0));
    }

    #[test]
    fn a_sleeping_monster_draws_only_the_end_of_turn_roll_and_stays_put() {
        let mut g = room_with((12, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        d.wild[0].info.status.sleep = 1;
        d.wild[0].info.status.sleep_turns = 3;
        let mut expected = d.rng;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(d.wild[0].pos, (5, 5));
        // Its countdown ran first, in its own turn.
        assert_eq!(d.wild[0].info.status.sleep_turns, 2);
    }

    fn tackle_data(moves: &[rescue_data::moves::Move]) -> CombatData<'_> {
        CombatData {
            tables: Box::leak(Box::new(crate::combat::tests::tables())),
            moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        }
    }

    #[test]
    fn a_sleeping_or_flinching_monster_next_to_the_leader_skips_the_pick_and_the_attack() {
        // Paralysis (`+0x9B == 4`) is gated too; it also slows the monster, so only the gate is
        // checked for it.
        let mut paralysed = crate::state::wild_monster(7, 4, (5, 5)).info;
        paralysed.status.burn_class = status::PARALYSIS;
        assert!(paralysed.skips_move_choice());
        paralysed.status.burn_class = status::BURN;
        assert!(!paralysed.skips_move_choice());
        paralysed.status.cringe = status::CONFUSED;
        assert!(!paralysed.skips_move_choice() && paralysed.is_confused());
        for (n, set) in [
            |s: &mut crate::status::Status| (s.sleep, s.sleep_turns) = (status::SLEEP, 5),
            |s: &mut crate::status::Status| (s.cringe, s.cringe_turns) = (status::FLINCH, 5),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut g, moves) = duel(&[(0x9A, 5, 10)], &[(0x9A, 6)]);
            let data = tackle_data(&moves);
            let d = g.dungeon_mut().unwrap();
            set(&mut d.wild[0].info.status);
            let hp = d.team[0].info.hp;
            let mut expected = d.rng;
            d.run_wild_monsters(K, Some(&data));
            d.flush_moves();
            // No weighted pick and no attack: only the end-of-turn roll (a sleeper stays; the
            // others take the movement step, which here is blocked by the leader).
            expected.int(100);
            assert_eq!(d.rng, expected, "mode {n}");
            assert_eq!(d.team[0].info.hp, hp);
        }
    }

    #[test]
    fn a_confused_monster_skips_the_move_choice_on_a_70_percent_roll_and_otherwise_picks() {
        let (g, moves) = duel(&[(0x9A, 5, 10)], &[(0x9A, 6)]);
        let data = tackle_data(&moves);
        let seed_with = |skip: bool| {
            (1u32..)
                .find(|&s| crate::rng::DungeonRng::new(s).outcome(70) == skip)
                .unwrap()
        };
        // Skipped: the roll, then only the end of turn; the leader is untouched.
        let mut skipped = g.dungeon().unwrap().clone();
        skipped.wild[0].info.status.cringe = status::CONFUSED;
        skipped.wild[0].info.status.cringe_turns = status::NO_END;
        skipped.rng = crate::rng::DungeonRng::new(seed_with(true));
        let mut model = skipped.rng;
        skipped.run_wild_monsters(K, Some(&data));
        skipped.flush_moves();
        model.outcome(70);
        model.int(100);
        assert_eq!(skipped.rng, model);
        assert_eq!(
            skipped.team[0].info.hp,
            g.dungeon().unwrap().team[0].info.hp
        );
        // Not skipped: the roll is one extra draw ahead of the same turn without confusion.
        let mut rolled = g.dungeon().unwrap().clone();
        rolled.wild[0].info.status.cringe = status::CONFUSED;
        rolled.wild[0].info.status.cringe_turns = status::NO_END;
        rolled.rng = crate::rng::DungeonRng::new(seed_with(false));
        let mut plain = g.dungeon().unwrap().clone();
        plain.rng = rolled.rng;
        plain.rng.outcome(70);
        rolled.run_wild_monsters(K, Some(&data));
        rolled.flush_moves();
        plain.run_wild_monsters(K, Some(&data));
        plain.flush_moves();
        assert_eq!(rolled.rng, plain.rng);
        assert_eq!(rolled.team[0].info.hp, plain.team[0].info.hp);
    }

    #[test]
    fn a_confused_monster_that_finds_no_action_passes_and_never_walks() {
        // One move of weight 6 plus the regular attack's `REGULAR[1]`: the pick draws 13.
        let (g, moves) = duel(&[(0x9A, 5, 10)], &[(0x9A, 6)]);
        let data = tackle_data(&moves);
        let seed = (1u32..)
            .find(|&s| !crate::rng::DungeonRng::new(s).outcome(70))
            .unwrap();
        let mut d = g.dungeon().unwrap().clone();
        // No foe adjacent: `ChooseAIMove` sets no action; `02141878` draws nothing.
        d.wild[0].pos = (14, 10);
        d.wild[0].info.status.cringe = status::CONFUSED;
        d.wild[0].info.status.cringe_turns = status::NO_END;
        d.rng = crate::rng::DungeonRng::new(seed);
        let mut model = d.rng;
        let start = d.wild[0].pos;
        d.run_wild_monsters(K, Some(&data));
        d.flush_moves();
        model.outcome(70);
        model.int(REGULAR[1] + 6);
        model.int(100);
        assert_eq!(d.wild[0].pos, start);
        assert_eq!(d.rng, model);
    }

    #[test]
    fn the_regular_attack_takes_the_first_adjacent_foe_from_the_facing_byte() {
        // The leader on the left (direction 6) and the partner on the right (direction 2).
        let mut g = with_partner((10, 10), (12, 10), &[(11, 10)]);
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &[],
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let d = g.dungeon_mut().unwrap();
        for (facing, first) in [(0, 2), (2, 2), (3, 6), (4, 6), (6, 6), (7, 2)] {
            d.wild[0].info.direction = facing;
            assert_eq!(
                d.regular_attack_direction(Slot::Wild(0), &data),
                Some(first),
                "facing {facing}"
            );
        }
        // A wall on both sides of a diagonal foe closes the corner: it is not a candidate.
        d.team[1].pos = (12, 11);
        d.floor.tile_mut(11, 11).unwrap().terrain = 0;
        d.wild[0].info.direction = 0;
        assert_eq!(d.regular_attack_direction(Slot::Wild(0), &data), Some(6));
    }

    #[test]
    fn a_wild_monster_does_not_step_round_a_wall_corner_or_onto_non_floor() {
        let mut g = room_with((20, 20), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        d.floor.tile_mut(6, 5).unwrap().terrain = 0;
        assert_eq!(d.can_move((5, 5), 2), (false, false), "the wall");
        assert_eq!(d.can_move((5, 5), 1), (false, false), "the corner");
        assert_eq!(d.can_move((5, 5), 0), (true, false));
        d.floor.tile_mut(5, 6).unwrap().terrain = floor::TERRAIN_FLOOR | 0x10;
        assert_eq!(d.can_move((5, 5), 0), (false, false), "the wall bit");
        d.wild.push(crate::state::wild_monster(7, 4, (4, 5)));
        assert_eq!(d.can_move((5, 5), 6), (false, true), "a monster");
    }

    #[test]
    fn a_monster_wakes_when_its_last_sleep_turn_is_ticked_and_acts_that_turn() {
        let mut g = room_with((12, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        d.wild[0].info.status.sleep = 1;
        d.wild[0].info.status.sleep_turns = 1;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        assert_eq!(d.wild[0].info.status.sleep, 0);
        assert_eq!(d.wild[0].pos, (6, 5));
    }

    #[test]
    fn a_burned_wild_monster_takes_5_after_its_end_of_turn_roll() {
        let mut g = room_with((12, 5), &[(5, 5)]);
        let d = g.dungeon_mut().unwrap();
        let hp = d.wild[0].info.hp;
        d.wild[0].info.status.burn_class = 1;
        d.wild[0].info.status.burn_turns = 128;
        d.run_wild_monsters(K, None);
        d.flush_moves();
        assert_eq!(d.wild[0].info.hp, hp - 5);
        assert_eq!(d.wild[0].info.status.burn_turns, 127);
    }

    /// `room_with` plus a partner at `partner`, as team slot 1.
    fn with_partner(leader: (i16, i16), partner: (i16, i16), wild: &[(i16, i16)]) -> GameState {
        let mut g = room_with(leader, wild);
        let d = g.dungeon_mut().unwrap();
        let mut ally = d.team[0].clone();
        ally.pos = partner;
        ally.info.is_team_leader = false;
        d.team.push(ally);
        g
    }

    #[test]
    fn a_partner_regenerates_one_hp_at_its_seventh_tick_and_draws_nothing() {
        // Speed 200, max HP 30: 7 x 30 = 210 >= 200 (#514, the trace's partner at row 32).
        let mut g = with_partner((12, 5), (5, 5), &[]);
        let d = g.dungeon_mut().unwrap();
        d.team[1].info.hp = 20;
        for tick in 1..=7 {
            d.ally_turn(1, None, false);
            d.flush_moves();
            let want = if tick < 7 { 20 } else { 21 };
            assert_eq!(d.team[1].info.hp, want, "tick {tick}");
        }
        assert_eq!(d.team[1].info.regen_acc, 10);
        // The recalc pass does not tick again.
        d.ally_turn(1, None, true);
        assert_eq!(d.team[1].info.regen_acc, 10);
        // The regeneration itself draws nothing.
        let rng = d.rng;
        Dungeon::regenerate_gated(&mut d.team[1].info);
        assert_eq!(d.rng, rng);
    }

    #[test]
    fn a_swapped_partner_acts_in_the_swap_pass_and_the_team_loop_skips_it_once() {
        let mut g = with_partner((12, 5), (5, 5), &[]);
        let d = g.dungeon_mut().unwrap();
        let start = d.rng;
        d.ai.swapping.push(1);
        d.run_swap_pass();
        // Only Execute's end-of-turn draw: one `Int(100)`, no pick, and the partner stays put.
        let mut expected = start;
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(d.team[1].pos, (5, 5));
        let after_pass = d.rng;
        d.run_team_members(None);
        d.flush_moves();
        assert_eq!(d.rng, after_pass);
        // The flag is cleared by the skip: the next team loop runs the partner.
        d.run_team_members(None);
        d.flush_moves();
        assert_ne!(d.rng, after_pass);
    }

    #[test]
    fn a_partner_follows_the_leader_and_draws_the_pick_and_the_end_of_turn() {
        let mut g = with_partner((12, 5), (5, 5), &[]);
        let d = g.dungeon_mut().unwrap();
        let mut expected = d.rng;
        d.run_team_members(None);
        d.flush_moves();
        // `Int(65)@02193260` once (a walking turn), then `Int(100)@02186894`.
        expected.int(65);
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(d.team[1].pos, (6, 5));
        assert_eq!(d.team[1].info.direction, 2);
    }

    #[test]
    fn a_partner_with_a_distant_foe_in_view_still_follows_the_leader() {
        // Leader to the south (0), foe 3 tiles east (2), not adjacent: cause B of #348 row 8.
        let mut g = with_partner((10, 14), (10, 10), &[(13, 10)]);
        let d = g.dungeon_mut().unwrap();
        let mut expected = d.rng;
        d.run_team_members(None);
        d.flush_moves();
        expected.int(65);
        expected.int(100);
        assert_eq!(d.rng, expected);
        assert_eq!(
            d.team[1].pos,
            (10, 11),
            "it heads for the leader, not the foe"
        );
        assert_eq!(d.team[1].info.direction, 0);
    }

    /// A partner (Growl pp 20, Scratch pp 22, flags `05`: the game's) next to a foe, the move
    /// table with the weights Growl 10 and Scratch 25, and the game's regular-attack table, so
    /// the pick total is 10 + 25 + 30 = 65 (#507, P-R7a).
    fn partner_duel() -> (GameState, Vec<rescue_data::moves::Move>) {
        let mut g = with_partner((12, 5), (5, 5), &[(6, 5)]);
        let d = g.dungeon_mut().unwrap();
        for (slot, id, pp) in d.team[1]
            .info
            .moves
            .iter_mut()
            .zip([(move_effects::GROWL, 20), (0x104, 22)])
            .map(|(slot, (id, pp))| (slot, id, pp))
        {
            *slot = MoveSlot {
                flags: MoveSlot::HOLDS_MOVE | SLOT_AI_ENABLED,
                flags2: 0,
                id,
                pp,
                ginseng: 0,
            };
        }
        let mut list = vec![crate::combat::tests::move_of(
            REGULAR_ATTACK,
            1,
            0,
            [100; 3],
            0,
        )];
        for (id, weight) in [(move_effects::GROWL, 10), (0x104, 25)] {
            let mut mv = crate::combat::tests::move_of(id, 40, 1, [100; 3], 0);
            mv.ai_weight = weight;
            list.push(mv);
        }
        (g, crate::combat::tests::table(&list))
    }

    #[test]
    fn a_partner_picks_growl_scratch_or_the_regular_attack_by_weight() {
        let (g, moves) = partner_duel();
        let mut tables = crate::combat::tests::tables();
        tables.regular_attack_weight = [100, 20, 30, 40, 50];
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut seen = [false; 3];
        for seed in 0..200 {
            let mut actual = g.dungeon().unwrap().clone();
            actual.rng = crate::rng::DungeonRng::new(seed);
            let mut model = actual.clone();
            actual.run_team_members(Some(&data));
            actual.flush_moves();
            // `Int(65)@02193260`, 0-based: Growl 1..=10, Scratch 11..=35, the regular attack after.
            let roll = model.rng.int(65);
            let entry = match roll {
                ..=10 => Some(0),
                11..=35 => Some(1),
                _ => None,
            };
            match entry {
                Some(slot) => {
                    // The move's target pick (`02192CC0`), then its use.
                    model.rng.int(1);
                    let id = model.team[1].info.moves[slot].id;
                    let mv = &moves[usize::from(id)];
                    let effect = move_effects::effect_of(id).unwrap();
                    model.strike(Slot::Team(1), slot, &[Slot::Wild(0)], mv, &effect, &data);
                }
                None => {
                    // The regular entry draws no target pick.
                    let mv = &moves[usize::from(REGULAR_ATTACK)];
                    let attack = Effect::Damage {
                        arg8: REGULAR_ATTACK_ARG8,
                    };
                    model.resolve_all(Slot::Team(1), &[Slot::Wild(0)], mv, &attack, &data);
                }
            }
            model.rng.int(100);
            assert_eq!(actual.rng, model.rng, "seed {seed}, roll {roll}");
            assert_eq!(actual.team[1].info.moves, model.team[1].info.moves);
            assert_eq!(
                actual
                    .wild
                    .first()
                    .map(|w| (w.info.hp, w.info.offensive_stages)),
                model
                    .wild
                    .first()
                    .map(|w| (w.info.hp, w.info.offensive_stages)),
                "seed {seed}"
            );
            assert_eq!(actual.team[1].pos, (5, 5), "an attack does not move");
            assert_eq!(actual.team[1].info.direction, 2, "it faces the foe");
            let pps = (
                actual.team[1].info.moves[0].pp,
                actual.team[1].info.moves[1].pp,
            );
            let used = match pps {
                (19, 22) => 0,
                (20, 21) => 1,
                _ => 2,
            };
            assert_eq!(Some(used), entry.or(Some(2)), "roll {roll}");
            seen[used] = true;
        }
        assert_eq!(seen, [true; 3]);
    }

    #[test]
    fn a_partner_rolls_8_to_growl_and_32_to_scratch() {
        let (g, moves) = partner_duel();
        let mut tables = crate::combat::tests::tables();
        tables.regular_attack_weight = [100, 20, 30, 40, 50];
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        for (want, slot) in [(8, 0), (32, 1)] {
            let seed = (0..100_000)
                .find(|&s| crate::rng::DungeonRng::new(s).int(65) == want)
                .unwrap();
            let mut d = g.dungeon().unwrap().clone();
            d.rng = crate::rng::DungeonRng::new(seed);
            d.run_team_members(Some(&data));
            d.flush_moves();
            let pp = [20, 22];
            for (i, m) in d.team[1].info.moves.iter().take(2).enumerate() {
                assert_eq!(m.pp, pp[i] - u8::from(i == slot), "roll {want} slot {i}");
            }
        }
    }

    #[test]
    fn a_partner_regular_entry_roll_draws_no_candidate_pick() {
        let (g, moves) = partner_duel();
        let mut tables = crate::combat::tests::tables();
        tables.regular_attack_weight = [100, 20, 30, 40, 50];
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let seed = (0..100_000)
            .find(|&s| crate::rng::DungeonRng::new(s).int(65) == 61)
            .unwrap();
        let mut d = g.dungeon().unwrap().clone();
        d.rng = crate::rng::DungeonRng::new(seed);
        let mut model = d.clone();
        d.run_team_members(Some(&data));
        d.flush_moves();
        model.rng.int(65);
        let mv = &moves[usize::from(REGULAR_ATTACK)];
        let attack = Effect::Damage {
            arg8: REGULAR_ATTACK_ARG8,
        };
        model.resolve_all(Slot::Team(1), &[Slot::Wild(0)], mv, &attack, &data);
        model.rng.int(100);
        assert_eq!(d.rng, model.rng);
    }

    #[test]
    fn a_partner_blocked_by_a_monster_acts_again_in_phase_2_and_its_end_of_turn_comes_last() {
        // The partner at (5,5) heads right for the leader at (9,5); a wild monster far off in a
        // closed corridor cannot be seen, so only the other team member blocks: a second partner
        // stands at (6,5), walls close the two 45 degree tiles.
        let mut g = with_partner((9, 5), (5, 5), &[]);
        let d = g.dungeon_mut().unwrap();
        let mut blocker = d.team[1].clone();
        blocker.pos = (6, 5);
        d.team.push(blocker);
        for p in [(6, 4), (6, 6)] {
            d.floor.tile_mut(p.0, p.1).unwrap().terrain = floor::TERRAIN_IMPASSABLE_WALL;
        }
        let mut expected = d.rng;
        d.run_team_members(None);
        d.flush_moves();
        // Phase 1: A picks once (blocked, flagged); B picks once and steps on, end of turn.
        // Phase 2: A, `recalculateFollow` set, picks once and steps into the freed tile with
        // its end of turn; nothing is left for the final pass.
        for cap in [65, 65, 100, 65, 100] {
            expected.int(cap);
        }
        assert_eq!(d.rng, expected);
        assert_eq!((d.team[1].pos, d.team[2].pos), ((6, 5), (7, 5)));
    }

    #[test]
    fn a_partner_next_to_the_leader_stops_flagged_in_phase_1_and_passes_in_phase_2() {
        // Branch 2a: the direct step is blocked by a monster (the leader) in phase 1, so it
        // passes flagged. Branch 2b: in phase 2 the goal is exactly that tile, so it passes
        // unflagged and its end-of-turn runs. One pick per pass: no second cycle (#504).
        let mut g = with_partner((6, 5), (5, 5), &[]);
        let d = g.dungeon_mut().unwrap();
        let mut expected = d.rng;
        d.run_team_members(None);
        d.flush_moves();
        for cap in [65, 65, 100] {
            expected.int(cap);
        }
        assert_eq!(d.rng, expected);
        assert_eq!(d.team[1].pos, (5, 5));
    }

    #[test]
    fn a_partner_whose_leader_is_out_of_sight_does_not_chase_it() {
        // The partner stands in a corridor far from the leader: `GetLeaderIfVisible` fails and
        // the partner wanders (`AIWander`) instead of taking the leader's tile as its goal.
        let mut g = with_partner((10, 10), (40, 20), &[]);
        let d = g.dungeon_mut().unwrap();
        let t = d.floor.tile_mut(40, 20).unwrap();
        t.room = NO_ROOM;
        assert!(!d.in_view((40, 20), (10, 10)));
        d.run_team_members(None);
        d.flush_moves();
        assert_ne!(d.ai.team[1].rec.objective, CHASE_TARGET);
        assert_ne!(d.ai.team[1].rec.goal, (10, 10));
    }

    #[test]
    fn a_tactic_that_scans_enemies_targets_the_foe_in_view() {
        // Tactic 1 reads 0 in the table at `0x02091E48`: the scan runs and the foe is the target.
        let mut g = with_partner((10, 14), (10, 10), &[(13, 10)]);
        let d = g.dungeon_mut().unwrap();
        d.sync_team_ai();
        d.ai.team[1].tactic = 1;
        d.run_team_members(None);
        d.flush_moves();
        assert_eq!(d.team[1].pos, (11, 10), "it heads for the foe");
        assert!(TACTIC_SKIPS_SCAN[0] && !TACTIC_SKIPS_SCAN[1]);
        assert!([4, 5, 6, 7, 8, 10].iter().all(|&t| TACTIC_SKIPS_SCAN[t]));
    }

    fn team_mover() -> Mover {
        Mover {
            team: true,
            recalc: false,
            wide: false,
        }
    }

    #[test]
    fn a_team_member_on_a_diagonal_drops_one_45_degree_turn() {
        // Branch 2c: heading down-right (1) with the goal 2 right and 1 down, the direct tile
        // is a wall, the turn along the longer axis (right) holds a wild monster and the other
        // turn (down) is open but dropped for a team member, so it passes (flagged by the
        // monster), while a wild monster walks down.
        let mut g = with_partner((12, 6), (10, 5), &[(11, 5)]);
        let d = g.dungeon_mut().unwrap();
        d.floor.tile_mut(11, 6).unwrap().terrain = floor::TERRAIN_IMPASSABLE_WALL;
        let (plan, flagged) = d.decide_movement((10, 5), (12, 6), team_mover());
        assert!(matches!(plan, Plan::Pass) && flagged);
        let (plan, _) = d.decide_movement((10, 5), (12, 6), Mover::WILD);
        assert!(matches!(plan, Plan::Walk(0)));
    }

    #[test]
    fn a_terrain_blocked_candidate_re_enables_the_dropped_turn() {
        // Same layout with a wall at (11,5) instead of the monster: the terrain block re-enables
        // both turns (`02190FEC`), so the team member walks down too.
        let mut g = with_partner((12, 6), (10, 5), &[]);
        let d = g.dungeon_mut().unwrap();
        for p in [(11, 6), (11, 5)] {
            d.floor.tile_mut(p.0, p.1).unwrap().terrain = floor::TERRAIN_IMPASSABLE_WALL;
        }
        let (plan, _) = d.decide_movement((10, 5), (12, 6), team_mover());
        assert!(matches!(plan, Plan::Walk(0)));
    }

    #[test]
    fn bide_forced_move_uses_linked_head_without_weighted_pick() {
        let (mut g, moves) = duel(
            &[
                (
                    move_effects::GROWL,
                    MoveSlot::HOLDS_MOVE | SLOT_AI_ENABLED,
                    10,
                ),
                (
                    move_effects::EMBER,
                    MoveSlot::HOLDS_MOVE | MoveSlot::LINKED | SLOT_AI_ENABLED,
                    10,
                ),
            ],
            &[(move_effects::GROWL, 10), (move_effects::EMBER, 20)],
        );
        let mut tables = crate::combat::tests::tables();
        tables.bide_moves[0] = (move_effects::EMBER, 2);
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let d = g.dungeon_mut().unwrap();
        d.wild[0].info.direction = 6; // Left towards (10, 10)
        d.wild[0].info.status.enraged = 2;
        d.wild[0].info.bide_move_slot = 1; // Linked to slot 0 (head = Growl)
        assert!(d.choose_ai_move(Slot::Wild(0), &data));
        d.flush_moves();
        assert_eq!(d.wild[0].info.moves[0].pp, 9, "linked head Growl used");
        assert!(d.team[0].info.offensive_stages[0] < 10);
    }

    #[test]
    fn move_usability_checks_disabled_sealed_taunt_and_encore() {
        let (_, mut moves) = duel(&[], &[(move_effects::GROWL, 10), (move_effects::EMBER, 10)]);
        moves[usize::from(move_effects::EMBER)].ignores_taunted = true;

        let mut info = wild_monster(7, 4, (11, 10)).info;
        info.moves[0] = MoveSlot {
            flags: MoveSlot::HOLDS_MOVE | SLOT_AI_ENABLED,
            flags2: 0,
            id: move_effects::GROWL,
            pp: 10,
            ginseng: 0,
        };
        info.moves[1] = MoveSlot {
            flags: MoveSlot::HOLDS_MOVE | SLOT_AI_ENABLED,
            flags2: 0,
            id: move_effects::EMBER,
            pp: 10,
            ginseng: 0,
        };

        assert!(move_slot_usable(&info, 0, false, &moves));
        info.moves[0].flags |= MoveSlot::DISABLED;
        assert!(!move_slot_usable(&info, 0, false, &moves));
        info.moves[0].flags &= !MoveSlot::DISABLED;

        info.moves[0].flags2 |= MoveSlot::SEALED;
        assert!(!move_slot_usable(&info, 0, false, &moves));
        info.moves[0].flags2 &= !MoveSlot::SEALED;

        // Taunt (`cringe == 5`) blocks Growl (`ignores_taunted == false`) and allows Ember.
        info.status.cringe = 5;
        assert!(!move_slot_usable(&info, 0, false, &moves));
        assert!(move_slot_usable(&info, 1, false, &moves));

        // Encore (`cringe == 6`) allows only the `LAST_USED` slot.
        info.status.cringe = 6;
        info.moves[1].flags |= MoveSlot::LAST_USED;
        assert!(!move_slot_usable(&info, 0, false, &moves));
        assert!(move_slot_usable(&info, 1, false, &moves));
    }

    #[test]
    fn pp_checker_disables_low_pp_linked_chain() {
        let mut info = wild_monster(7, 4, (11, 10)).info;
        info.iq_skills = 1 << IQ_PP_CHECKER;
        info.moves[0] = MoveSlot {
            flags: MoveSlot::HOLDS_MOVE | SLOT_AI_ENABLED,
            flags2: 0,
            id: move_effects::GROWL,
            pp: 5,
            ginseng: 0,
        };
        info.moves[1] = MoveSlot {
            flags: MoveSlot::HOLDS_MOVE | MoveSlot::LINKED | SLOT_AI_ENABLED,
            flags2: 0,
            id: move_effects::EMBER,
            pp: 1,
            ginseng: 0,
        };
        assert_eq!(can_use_link_flags(&info), [false, false, true, true]);
        info.moves[1].pp = 2;
        assert_eq!(can_use_link_flags(&info), [true, true, true, true]);
    }

    #[test]
    fn exclusive_move_user_suppresses_regular_attack_and_fallback() {
        // Move in slot 0 has no target (`0x40` with no foe in range); Exclusive Move-User must
        // neither include the regular attack weight nor fall back to the regular attack.
        let (mut g, mut moves) = duel(
            &[(
                move_effects::GROWL,
                MoveSlot::HOLDS_MOVE | SLOT_AI_ENABLED,
                10,
            )],
            &[(move_effects::GROWL, 10)],
        );
        // Set Growl targeting to self-only? No, put foe out of range (area 0x00, no adjacent foe).
        // Better: make an adjacent foe, but give slot 0 targeting `0x40` with condition `0x400`
        // (asleep) + IQ Status Checker so the move finds no target, while regular attack WOULD
        // hit the adjacent foe if allowed!
        moves[usize::from(move_effects::GROWL)].targeting[1] = 0x0400;
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let d = g.dungeon_mut().unwrap();
        d.wild[0].info.iq_skills = (1 << IQ_EXCLUSIVE_MOVE_USER) | (1 << IQ_STATUS_CHECKER);
        let hp_before = d.team[0].info.hp;
        assert!(!d.choose_ai_move(Slot::Wild(0), &data));
        assert_eq!(d.team[0].info.hp, hp_before);
    }

    #[test]
    fn weak_type_picker_weights_and_filters_to_max() {
        // Partner (`Slot::Team(1)`) targeting a wild foe (`not_team_member == true`, as
        // `021921B0` gates on `target+6 != 0`). Ember (type 2) is super effective (cell 3) vs
        // Grass (type 4), while Bubble (type 3) is neutral (cell 2). Regular attack gets weight 2,
        // Bubble gets 4, Ember gets 5, so Weak-Type Picker filters to Ember deterministically.
        let mut g = with_partner((5, 5), (10, 10), &[(11, 10)]);
        let (_, mut moves) = duel(&[], &[(move_effects::BUBBLE, 50), (move_effects::EMBER, 1)]);
        moves[usize::from(move_effects::BUBBLE)].kind = 3;
        moves[usize::from(move_effects::EMBER)].kind = 2;
        let mut tables = crate::combat::tests::tables();
        tables.type_chart[2][4] = 3; // Fire vs Grass = super effective
        let data = CombatData {
            tables: &tables,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let d = g.dungeon_mut().unwrap();
        d.team[1].info.iq_skills = 1 << IQ_WEAK_TYPE_PICKER;
        d.team[1].info.moves[0] = MoveSlot {
            flags: MoveSlot::HOLDS_MOVE | SLOT_AI_ENABLED,
            flags2: 0,
            id: move_effects::BUBBLE,
            pp: 10,
            ginseng: 0,
        };
        d.team[1].info.moves[1] = MoveSlot {
            flags: MoveSlot::HOLDS_MOVE | SLOT_AI_ENABLED,
            flags2: 0,
            id: move_effects::EMBER,
            pp: 10,
            ginseng: 0,
        };
        d.wild[0].info.types = [4, 0];
        assert!(d.choose_ai_move(Slot::Team(1), &data));
        d.flush_moves();
        assert_eq!(d.team[1].info.moves[0].pp, 10, "Bubble filtered out");
        assert_eq!(d.team[1].info.moves[1].pp, 9, "Ember chosen");
    }

    #[test]
    fn weak_target_picker_picks_lower_hp_adjacent_foe() {
        // Partner at (11, 10) between two wild foes at (10, 10) [dir 6] and (12, 10) [dir 2].
        let mut g = with_partner((5, 5), (11, 10), &[(10, 10), (12, 10)]);
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &[],
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let d = g.dungeon_mut().unwrap();
        d.team[1].info.iq_skills = 1 << IQ_WEAK_TARGET_PICKER;
        d.wild[0].info.hp = 100;
        d.wild[1].info.hp = 15;
        assert_eq!(d.regular_attack_direction(Slot::Team(1), &data), Some(2));
        d.wild[0].info.hp = 5;
        assert_eq!(d.regular_attack_direction(Slot::Team(1), &data), Some(6));
    }

    #[test]
    fn target_search_handles_two_ahead_line_room_and_self_areas() {
        let mut g = room_with((10, 10), &[(12, 10)]);
        let (_, mut moves) = duel(
            &[],
            &[(move_effects::EMBER, 10), (move_effects::FOCUS_ENERGY, 10)],
        );
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &[],
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let em_idx = usize::from(move_effects::EMBER);

        // 0x40: 2 tiles ahead (direction 6 = Left, from (12,10) to (10,10)).
        moves[em_idx].targeting[1] = 0x0040;
        {
            let d = g.dungeon_mut().unwrap();
            let dir = d.search_move_target(Slot::Wild(0), &moves[em_idx], &data);
            assert_eq!(dir.map(|(dir, _)| dir), Some(6));
        }

        // 0x50: line up to 10 tiles; blocked by wall with IQ_COURSE_CHECKER.
        moves[em_idx].targeting[1] = 0x0050;
        {
            let d = g.dungeon_mut().unwrap();
            d.wild[0].pos = (15, 10);
            assert_eq!(
                d.search_move_target(Slot::Wild(0), &moves[em_idx], &data)
                    .map(|(dir, _)| dir),
                Some(6)
            );
            d.floor.tile_mut(13, 10).unwrap().terrain = 0;
            d.wild[0].info.iq_skills = 1 << IQ_COURSE_CHECKER;
            assert_eq!(
                d.search_move_target(Slot::Wild(0), &moves[em_idx], &data),
                None
            );
        }

        // 0x30: room/in-view even off-line at (10, 10) vs (15, 12).
        moves[em_idx].targeting[1] = 0x0030;
        {
            let d = g.dungeon_mut().unwrap();
            d.wild[0].pos = (15, 12);
            d.wild[0].info.direction = 3;
            assert_eq!(
                d.search_move_target(Slot::Wild(0), &moves[em_idx], &data)
                    .map(|(dir, _)| dir),
                Some(3)
            );
        }

        // 0x70: self target class 3.
        let fe_idx = usize::from(move_effects::FOCUS_ENERGY);
        moves[fe_idx].targeting[1] = 0x0073;
        {
            let d = g.dungeon_mut().unwrap();
            assert_eq!(
                d.search_move_target(Slot::Wild(0), &moves[fe_idx], &data)
                    .map(|(dir, _)| dir),
                Some(3)
            );
        }
    }

    #[test]
    fn target_search_enforces_0xf00_conditions() {
        let mut g = room_with((10, 10), &[(11, 10)]);
        let (_, mut moves) = duel(&[], &[(move_effects::EMBER, 10)]);
        let tables = crate::combat::tests::tables();
        let data = CombatData {
            tables: &tables,
            moves: &[],
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let em_idx = usize::from(move_effects::EMBER);

        // 0x100: random chance (< accuracy[2]), checked even without Status Checker.
        moves[em_idx].targeting[1] = 0x0100;
        moves[em_idx].accuracy[2] = 0;
        assert_eq!(
            g.dungeon_mut()
                .unwrap()
                .search_move_target(Slot::Wild(0), &moves[em_idx], &data),
            None
        );
        moves[em_idx].accuracy[2] = 100;
        assert!(
            g.dungeon_mut()
                .unwrap()
                .search_move_target(Slot::Wild(0), &moves[em_idx], &data)
                .is_some()
        );

        // Enable IQ_STATUS_CHECKER for 0x200..0x600.
        let d = g.dungeon_mut().unwrap();
        d.wild[0].info.iq_skills = 1 << IQ_STATUS_CHECKER;
        d.team[0].info.max_hp = 100;
        d.team[0].info.hp = 50;

        // 0x200: HP <= 25%.
        moves[em_idx].targeting[1] = 0x0200;
        assert_eq!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data),
            None
        );
        d.team[0].info.hp = 25;
        assert!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data)
                .is_some()
        );
        d.team[0].info.hp = 50;

        // 0x300: negative status.
        moves[em_idx].targeting[1] = 0x0300;
        assert_eq!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data),
            None
        );
        d.team[0].info.status.burn_class = status::BURN;
        assert!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data)
                .is_some()
        );
        d.team[0].info.status.burn_class = 0;

        // 0x400: asleep (`+0x99` in {1, 3, 5}).
        moves[em_idx].targeting[1] = 0x0400;
        assert_eq!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data),
            None
        );
        d.team[0].info.status.sleep = status::SLEEP;
        assert!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data)
                .is_some()
        );
        d.team[0].info.status.sleep = 0;

        // 0x500: HP <= 25% or negative status.
        moves[em_idx].targeting[1] = 0x0500;
        assert_eq!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data),
            None
        );
        d.team[0].info.status.cringe = status::FLINCH;
        assert!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data)
                .is_some()
        );
        d.team[0].info.status.cringe = 0;

        // 0x600: unexposed Ghost.
        moves[em_idx].targeting[1] = 0x0600;
        assert_eq!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data),
            None
        );
        d.team[0].info.types = [GHOST_TYPE, 0];
        assert!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data)
                .is_some()
        );
        d.team[0].info.exposed = true;
        assert_eq!(
            d.search_move_target(Slot::Wild(0), &moves[em_idx], &data),
            None
        );
    }
}
