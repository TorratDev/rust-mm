//! Replays golden-trace rows against `rescue_sim` snapshots and reports the first row that
//! differs. The comparison is here, not in `main.rs`, so tests can call it without a process.
//!
//! The sim side is built from the trace: the first row gives the start state ([`start`]), and
//! each row's leader actions are mapped to commands ([`actions`]) and applied to it. Each row
//! is compared before its actions are applied, so a row is checked against the sim state that
//! the game's previous row and actions produced.

#![forbid(unsafe_code)]

pub mod actions;
pub mod boot_sync;
pub mod capture;
pub mod combat;
pub mod floor;
pub mod scenario;
pub mod start;
pub mod tiles;

#[cfg(test)]
mod replay_tests;

use std::fmt;
use std::io::{self, BufRead};

use rescue_nds::rom::KnownDump;
use rescue_sim::combat::CombatData;
use rescue_sim::command::{Command, Direction, Outcome};
use rescue_sim::floor_gen::FloorProperties;
use rescue_sim::items::{BAG_SLOTS, FLOOR_ITEM_SLOTS, FloorItem, Item, ItemsSnapshot};
use rescue_sim::state::{GameState, Monster, Snapshot, TEAM_SLOTS};
use rescue_sim::throw::{ThrowParams, ThrowResult};
use rescue_trace::{Entity, FloorItemRow, Header, ItemRow, ItemsRow, TurnRow};

use crate::actions::{ActionError, command_for, command_name, throw_for};
use crate::start::{RowError, state_from_row, team_index};

/// Row fields the comparison does not check, with the reason. `render_divergence` does not
/// print these; the CLI prints the count on a match.
pub const SKIPPED_FIELDS: &[(&str, &str)] = &[
    (
        "sPRNGState",
        "global LCG; stepped per frame and by sprite callers, not by turn logic, so its advance between rows is not predictable (docs/re/rng.md, During a floor, #351)",
    ),
    (
        "dungeonPreseed",
        "the preseed generator is not in the snapshot (restore rebuilds it from floorsEntered)",
    ),
    (
        "turn counter",
        "the sim counts commands that take a turn; fractionalTurn is the game's 0-23 cycle, a different unit",
    ),
    (
        "runSeed",
        "in the snapshot as runSeed, but not in #331's comparison list",
    ),
    (
        "floorSeed",
        "the snapshot keeps the floor generator's current state, not the seed it started from",
    ),
    (
        "fractionalTurn",
        "game turn fraction (0-23); the sim has no field for it yet",
    ),
    ("frame", "capture-run frame counter, not game state"),
    (
        "tilesSha256",
        "a hash over the tile grid; the comparison is per field",
    ),
    ("type", "entity kind; the snapshot does not store it"),
    (
        "speedStage",
        "speed stage; the snapshot's entity info leaves it out",
    ),
    (
        "belly",
        "entity belly; captured in v3 but not yet compared by compare_row",
    ),
    (
        "statuses",
        "entity status bytes and counters; captured in v3 but not yet compared by compare_row",
    ),
    (
        "moves",
        "entity move slots; captured in v3 but not yet compared by compare_row",
    ),
    (
        "traps",
        "floor traps; captured in v3 but not yet compared by compare_row",
    ),
    (
        "stairs",
        "floor stairs position; captured in v3 but not yet compared by compare_row",
    ),
];

/// Why a harness run cannot compare the files it was given.
#[derive(Debug)]
pub enum HarnessError {
    Io(io::Error),
    /// The ROM SHA-1 is not one of the supported dumps.
    UnknownRom {
        sha1: String,
    },
    /// A line of the sim-states file is not a snapshot.
    BadStates {
        line: usize,
        source: serde_json::Error,
    },
    /// The sim-states file does not hold one snapshot per row.
    StateCount {
        rows: usize,
        states: usize,
    },
    /// The first row cannot start a sim state (see [`state_from_row`]).
    Start(RowError),
    /// An action record of a row has no command (see [`ActionError`]).
    Action {
        row: usize,
        index: usize,
        source: ActionError,
    },
}

impl fmt::Display for HarnessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::UnknownRom { sha1 } => write!(
                f,
                "trace is for ROM SHA-1 {sha1}, which is not a supported dump (see docs/supported-dumps.md)"
            ),
            Self::BadStates { line, source } => write!(f, "sim states, line {line}: {source}"),
            Self::StateCount { rows, states } => write!(
                f,
                "trace has {rows} turn rows but the sim-states file has {states} snapshots"
            ),
            Self::Start(e) => write!(f, "row 1 cannot start the sim: {e}"),
            Self::Action { row, index, source } => {
                write!(f, "row {row}, action {index}: {source}")
            }
        }
    }
}

impl std::error::Error for HarnessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::BadStates { source, .. } => Some(source),
            Self::Start(e) => Some(e),
            Self::Action { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// One field that differs. `path` names it in the row, for example `team[0].hp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDiff {
    pub path: String,
    /// The value in the trace (retail).
    pub expected: String,
    /// The value in the sim.
    pub actual: String,
}

/// The first row that differs from its sim state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    /// 1-based turn row number (the header is not counted).
    pub row: usize,
    pub frame: u64,
    pub fractional_turn: i16,
    pub diffs: Vec<FieldDiff>,
}

/// Compares one row with one sim snapshot and returns every field that differs.
/// Fields in [`SKIPPED_FIELDS`] are not compared.
#[must_use]
pub fn compare_row(row: &TurnRow, state: &Snapshot) -> Vec<FieldDiff> {
    let mut diffs = Vec::new();
    let Some(dungeon) = &state.dungeon else {
        push(&mut diffs, "dungeon", "present", "absent");
        return diffs;
    };
    check(
        &mut diffs,
        "dungeonRng",
        i64::from(row.dungeon_rng),
        i64::from(dungeon.rng),
    );
    // The sim's team has no empty slots, so each trace slot is looked up at its own index.
    let index = team_index(&row.team);
    for (slot, expected) in row.team.iter().enumerate() {
        let actual = index[slot].and_then(|i| dungeon.team.get(i));
        compare_monster(&mut diffs, &format!("team[{slot}]"), *expected, actual);
    }
    let mapped = index.iter().flatten().count();
    for extra in dungeon.team.len().min(mapped)..dungeon.team.len() {
        push(&mut diffs, &format!("team[{extra}]"), "absent", "present");
    }
    for index in 0..dungeon.wild.len().max(row.wild.len()) {
        let expected = row.wild.get(index).copied();
        compare_monster(
            &mut diffs,
            &format!("wild[{index}]"),
            expected,
            dungeon.wild.get(index),
        );
    }
    if let Some(items) = &row.items {
        compare_items(&mut diffs, items, &dungeon.items);
    }
    diffs
}

/// Compares the money, the bag, the held items, the floor item slots and `numItems`. A list in
/// the row that is longer than the sim's slots is compared past them, against empty.
fn compare_items(diffs: &mut Vec<FieldDiff>, expected: &ItemsRow, actual: &ItemsSnapshot) {
    check(
        diffs,
        "items.money",
        i64::from(expected.money),
        i64::from(actual.bag.money),
    );
    check(
        diffs,
        "items.numItems",
        i64::from(expected.num_items),
        i64::from(actual.num_items),
    );
    for index in 0..expected.bag.len().max(BAG_SLOTS) {
        let slot = actual.bag.slots.get(index).filter(|i| i.exists()).copied();
        let row = expected.bag.get(index).copied().flatten();
        compare_item(diffs, &format!("items.bag[{index}]"), row, slot);
    }
    for index in 0..expected.held.len().max(TEAM_SLOTS) {
        let held = actual.held.get(index).filter(|i| i.exists()).copied();
        let row = expected.held.get(index).copied().flatten();
        compare_item(diffs, &format!("items.held[{index}]"), row, held);
    }
    for index in 0..expected.floor.len().max(FLOOR_ITEM_SLOTS) {
        let floor = actual.floor.get(index).copied().flatten();
        let row = expected.floor.get(index).copied().flatten();
        compare_floor_item(diffs, &format!("items.floor[{index}]"), row, floor);
    }
}

fn compare_item(
    diffs: &mut Vec<FieldDiff>,
    path: &str,
    expected: Option<ItemRow>,
    actual: Option<Item>,
) {
    match (expected, actual) {
        (None, None) => {}
        (Some(_), None) => push(diffs, path, "present", "absent"),
        (None, Some(_)) => push(diffs, path, "absent", "present"),
        (Some(e), Some(a)) => {
            check(
                diffs,
                &format!("{path}.flags"),
                i64::from(e.flags),
                i64::from(a.flags),
            );
            check(
                diffs,
                &format!("{path}.qty"),
                i64::from(e.qty),
                i64::from(a.qty),
            );
            check(
                diffs,
                &format!("{path}.id"),
                i64::from(e.id),
                i64::from(a.id),
            );
        }
    }
}

fn compare_floor_item(
    diffs: &mut Vec<FieldDiff>,
    path: &str,
    expected: Option<FloorItemRow>,
    actual: Option<FloorItem>,
) {
    match (expected, actual) {
        (None, None) => {}
        (Some(_), None) => push(diffs, path, "present", "absent"),
        (None, Some(_)) => push(diffs, path, "absent", "present"),
        (Some(e), Some(a)) => {
            check(
                diffs,
                &format!("{path}.x"),
                i64::from(e.x),
                i64::from(a.pos.0),
            );
            check(
                diffs,
                &format!("{path}.y"),
                i64::from(e.y),
                i64::from(a.pos.1),
            );
            compare_item(diffs, &format!("{path}.item"), Some(e.item), Some(a.item));
        }
    }
}

/// Compares the leader (`team[0]`) only: position, species, level, HP and max HP. The belly is
/// not in the trace, and the other monsters and the RNG are left out, so a row can match while
/// the monsters are still unmodelled (#73). Used by [`Scope::Leader`].
#[must_use]
pub fn compare_leader(row: &TurnRow, state: &Snapshot) -> Vec<FieldDiff> {
    let mut diffs = Vec::new();
    let Some(dungeon) = &state.dungeon else {
        push(&mut diffs, "dungeon", "present", "absent");
        return diffs;
    };
    let index = team_index(&row.team);
    let actual = index[0].and_then(|i| dungeon.team.get(i));
    compare_monster(&mut diffs, "team[0]", row.team[0], actual);
    diffs
}

/// Which fields [`replay_with`] compares on each row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Every field [`compare_row`] checks. This is the gate for a full match (#73).
    All,
    /// The leader only, see [`compare_leader`].
    Leader,
    /// The leader's HP and the HP of the wild monster its attack lands on, see
    /// [`compare_attack_hp`] (#424).
    AttackHp,
}

/// The result of [`replay`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replay {
    /// Every row matched the sim.
    Match { rows: usize },
    /// The first row that differs from the sim.
    Divergence(Divergence),
    /// The sim answered `NotModelled` for a command from `row`: a gap in the sim, not a
    /// difference in the game's state.
    SimGap { row: usize, command: &'static str },
}

/// Replays the trace from its first row. Each row is compared with the sim, then its actions
/// are mapped and applied in order, then the next row is compared. A command the sim refuses
/// (`Blocked`) changes nothing, so the next comparison reports the difference. A command the
/// sim does not model (`NotModelled`) stops the replay. Actions of the last row are applied
/// but nothing compares them. `properties` gives the first floor (see [`floor`]); `None`
/// leaves it empty.
///
/// The sim stands on the leader's next gate after each command, while the game's rows run on
/// through the fractional turns in between. So a row is compared where the sim's clock is. A
/// row between two gates (not a gate of the leader's speed stage) is skipped, since the game
/// shows it before the leader's end-of-turn, which the sim has already applied. A gate row on
/// another clock is a divergence in `fractionalTurn`, unless no command has run yet: the sim
/// then still stands on the start clock and has not reached its first gate, so the row is
/// compared as it is.
///
/// Compares every field ([`Scope::All`]); see [`replay_with`] for the other scopes.
pub fn replay(
    rows: &[TurnRow],
    properties: Option<&FloorProperties>,
) -> Result<Replay, HarnessError> {
    replay_with(rows, properties, Scope::All)
}

/// [`replay`] with the fields compared on each row given by `scope`. The clock rules are the
/// same for every scope.
pub fn replay_with(
    rows: &[TurnRow],
    properties: Option<&FloorProperties>,
    scope: Scope,
) -> Result<Replay, HarnessError> {
    replay_combat(rows, properties, scope, None)
}

/// [`replay_with`] with the attack path: with `combat`, an attack command runs through
/// `step_with` and its damage is modelled (#424); without it, an attack is a sim gap.
pub fn replay_combat(
    rows: &[TurnRow],
    properties: Option<&FloorProperties>,
    scope: Scope,
    combat: Option<&CombatData<'_>>,
) -> Result<Replay, HarnessError> {
    let Some(first) = rows.first() else {
        return Ok(Replay::Match { rows: 0 });
    };
    let state = state_from_row(first, properties).map_err(HarnessError::Start)?;
    replay_from(state, rows, scope, combat)
}

/// [`replay_combat`] from a start state the caller has prepared (see [`combat::replay_enemies`]).
pub(crate) fn replay_from(
    state: GameState,
    rows: &[TurnRow],
    scope: Scope,
    combat: Option<&CombatData<'_>>,
) -> Result<Replay, HarnessError> {
    replay_from_with(state, rows, scope, combat, None)
}

/// [`replay_from`] with optional throw parameters for item-throw actions (`0x0B`, `0x27`, `0x41`).
pub(crate) fn replay_from_with(
    mut state: GameState,
    rows: &[TurnRow],
    scope: Scope,
    combat: Option<&CombatData<'_>>,
    throw: Option<&ThrowParams>,
) -> Result<Replay, HarnessError> {
    let mut applied = false;
    // The tile the last attack lands on, read before it ran (see `leader_target`).
    let mut target: Option<(i16, i16)> = None;
    for (index, row) in rows.iter().enumerate() {
        let number = index + 1;
        let diffs = clock_check(&state, row, applied, || {
            compare(scope, row, &state.snapshot(), target)
        });
        if !diffs.is_empty() {
            return Ok(Replay::Divergence(Divergence {
                row: number,
                frame: row.frame,
                fractional_turn: row.fractional_turn,
                diffs,
            }));
        }
        for (position, action) in row.actions.iter().enumerate() {
            if let (Some(params), Some(data)) = (throw, combat)
                && let Some(parsed) = throw_for(action)
            {
                let (source, dir) = parsed.map_err(|source| HarnessError::Action {
                    row: number,
                    index: position + 1,
                    source,
                })?;
                applied = true;
                if state.throw_item(source, dir, None, params, data) == ThrowResult::Unmodelled {
                    return Ok(Replay::SimGap {
                        row: number,
                        command: "Throw",
                    });
                }
                continue;
            }
            let command = command_for(action).map_err(|source| HarnessError::Action {
                row: number,
                index: position + 1,
                source,
            })?;
            applied = true;
            if let Command::Attack(dir) = command {
                target = leader_target(&state, dir);
            }
            let outcome = match combat {
                Some(data) => state.step_with(command, data),
                None => state.step(command),
            };
            if outcome == Outcome::NotModelled {
                return Ok(Replay::SimGap {
                    row: number,
                    command: command_name(&command),
                });
            }
        }
    }
    Ok(Replay::Match { rows: rows.len() })
}

/// The diffs of one row at the sim's clock (see [`replay`]). `compare` runs only when the row is
/// compared: on a gate row, or on any row when the sim's clock is the row's.
pub(crate) fn clock_check(
    state: &GameState,
    row: &TurnRow,
    applied: bool,
    compare: impl FnOnce() -> Vec<FieldDiff>,
) -> Vec<FieldDiff> {
    match state.dungeon() {
        Some(d) if i16::from(d.fractional_turn()) != row.fractional_turn => {
            let gate = u8::try_from(row.fractional_turn).is_ok_and(|k| d.leader_gate(k));
            if !gate {
                Vec::new()
            } else if !applied {
                compare()
            } else {
                let mut clock = Vec::new();
                push(
                    &mut clock,
                    "fractionalTurn",
                    &row.fractional_turn.to_string(),
                    &d.fractional_turn().to_string(),
                );
                clock
            }
        }
        _ => compare(),
    }
}

/// Compares the rows in order and returns the first divergent one, or `None` on a match.
/// `states` must hold one snapshot per row.
pub fn diff_trace(
    rows: &[TurnRow],
    states: &[Snapshot],
) -> Result<Option<Divergence>, HarnessError> {
    if rows.len() != states.len() {
        return Err(HarnessError::StateCount {
            rows: rows.len(),
            states: states.len(),
        });
    }
    for (index, (row, state)) in rows.iter().zip(states).enumerate() {
        let diffs = compare_row(row, state);
        if !diffs.is_empty() {
            return Ok(Some(Divergence {
                row: index + 1,
                frame: row.frame,
                fractional_turn: row.fractional_turn,
                diffs,
            }));
        }
    }
    Ok(None)
}

/// Checks the header's ROM against the supported dumps.
pub fn check_rom(header: &Header, supported: &[KnownDump]) -> Result<(), HarnessError> {
    if supported
        .iter()
        .any(|d| d.sha1.to_string() == header.rom.sha1)
    {
        Ok(())
    } else {
        Err(HarnessError::UnknownRom {
            sha1: header.rom.sha1.clone(),
        })
    }
}

/// Reads one snapshot per line. Blank lines are skipped.
pub fn read_states<R: BufRead>(reader: R) -> Result<Vec<Snapshot>, HarnessError> {
    let mut states = Vec::new();
    for (index, text) in reader.lines().enumerate() {
        let text = text.map_err(HarnessError::Io)?;
        if text.trim().is_empty() {
            continue;
        }
        let state = serde_json::from_str(&text).map_err(|source| HarnessError::BadStates {
            line: index + 1,
            source,
        })?;
        states.push(state);
    }
    Ok(states)
}

/// The report for a divergence: the row, then one line per differing field.
#[must_use]
pub fn render_divergence(divergence: &Divergence) -> String {
    let mut out = format!(
        "divergence at row {} (frame {}, fractionalTurn {})\n",
        divergence.row, divergence.frame, divergence.fractional_turn
    );
    for diff in &divergence.diffs {
        out.push_str(&format!(
            "  {}: expected {}, actual {}\n",
            diff.path, diff.expected, diff.actual
        ));
    }
    out
}

/// The report for a sim gap: the row and the command the sim does not model.
#[must_use]
pub fn render_sim_gap(row: usize, command: &str) -> String {
    format!(
        "sim gap at row {row}: {command} is not modelled by the sim yet
"
    )
}

fn compare(
    scope: Scope,
    row: &TurnRow,
    state: &Snapshot,
    target: Option<(i16, i16)>,
) -> Vec<FieldDiff> {
    match scope {
        Scope::All => compare_row(row, state),
        Scope::Leader => compare_leader(row, state),
        Scope::AttackHp => compare_attack_hp(row, state, target),
    }
}

/// The tile a Regular Attack in `dir` from the leader lands on (#424). The leader does not move
/// while it attacks, so the tile is read before the command runs. `None` without a dungeon or
/// a leader, or when the tile is off the `i16` range.
fn leader_target(state: &GameState, dir: Direction) -> Option<(i16, i16)> {
    let leader = state.dungeon()?.team().first()?;
    let (dx, dy) = dir.delta();
    let x = i16::try_from(i32::from(leader.pos.0) + dx).ok()?;
    let y = i16::try_from(i32::from(leader.pos.1) + dy).ok()?;
    Some((x, y))
}

/// Compares the leader's HP (`team[0]`) and the HP of the wild monster on `target`, the tile the
/// leader's attack lands on (#424). Only HP is compared: a row can match while the monsters'
/// own attacks are unmodelled (#73), and the target is found by tile, since a monster the
/// game removes is no longer in the trace's `wild` list. Used by [`Scope::AttackHp`].
#[must_use]
pub fn compare_attack_hp(
    row: &TurnRow,
    state: &Snapshot,
    target: Option<(i16, i16)>,
) -> Vec<FieldDiff> {
    let mut diffs = Vec::new();
    let Some(dungeon) = &state.dungeon else {
        push(&mut diffs, "dungeon", "present", "absent");
        return diffs;
    };
    let index = team_index(&row.team);
    let leader = index[0].and_then(|i| dungeon.team.get(i));
    compare_hp(&mut diffs, "team[0]", row.team[0], leader);
    if let Some(tile) = target {
        let expected = row.wild.iter().find(|e| (e.x, e.y) == tile).copied();
        let actual = dungeon.wild.iter().find(|m| m.pos == tile);
        compare_hp(
            &mut diffs,
            &format!("wild[{},{}]", tile.0, tile.1),
            expected,
            actual,
        );
    }
    diffs
}

/// HP of one monster, or its absence, against the trace's entity.
fn compare_hp(
    diffs: &mut Vec<FieldDiff>,
    path: &str,
    expected: Option<Entity>,
    actual: Option<&Monster>,
) {
    match (expected, actual) {
        (None, None) => {}
        (Some(_), None) => push(diffs, path, "present", "absent"),
        (None, Some(_)) => push(diffs, path, "absent", "present"),
        (Some(e), Some(m)) => check(
            diffs,
            &format!("{path}.hp"),
            i64::from(e.hp),
            i64::from(m.info.hp),
        ),
    }
}

fn compare_monster(
    diffs: &mut Vec<FieldDiff>,
    path: &str,
    expected: Option<Entity>,
    actual: Option<&Monster>,
) {
    match (expected, actual) {
        (None, None) => {}
        (Some(_), None) => push(diffs, path, "present", "absent"),
        (None, Some(_)) => push(diffs, path, "absent", "present"),
        (Some(e), Some(m)) => {
            check(
                diffs,
                &format!("{path}.x"),
                i64::from(e.x),
                i64::from(m.pos.0),
            );
            check(
                diffs,
                &format!("{path}.y"),
                i64::from(e.y),
                i64::from(m.pos.1),
            );
            check(
                diffs,
                &format!("{path}.species"),
                i64::from(e.species),
                i64::from(m.info.species),
            );
            check(
                diffs,
                &format!("{path}.level"),
                i64::from(e.level),
                i64::from(m.info.level),
            );
            check(
                diffs,
                &format!("{path}.hp"),
                i64::from(e.hp),
                i64::from(m.info.hp),
            );
            check(
                diffs,
                &format!("{path}.maxHp"),
                i64::from(e.max_hp),
                i64::from(m.info.max_hp),
            );
        }
    }
}

fn check(diffs: &mut Vec<FieldDiff>, path: &str, expected: i64, actual: i64) {
    if expected != actual {
        push(diffs, path, &expected.to_string(), &actual.to_string());
    }
}

fn push(diffs: &mut Vec<FieldDiff>, path: &str, expected: &str, actual: &str) {
    diffs.push(FieldDiff {
        path: path.to_owned(),
        expected: expected.to_owned(),
        actual: actual.to_owned(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rescue_nds::rom::SUPPORTED_DUMPS;
    use rescue_sim::state::{DungeonSnapshot, EntityInfo, FloorSnapshot, MoveSlot};
    use rescue_trace::{Emulator, InitialSeed, Inputs, Rom, SCHEMA_VERSION};

    const SHA1: &str = "0123456789abcdef0123456789abcdef01234567";

    fn header() -> Header {
        Header {
            schema_version: SCHEMA_VERSION,
            rom: Rom {
                sha1: SHA1.to_owned(),
            },
            emulator: Emulator {
                name: "synthetic".to_owned(),
                version: "0.0".to_owned(),
            },
            scenario: "synthetic-scenario".to_owned(),
            initial_seed: InitialSeed {
                source: "027FFCF4".to_owned(),
                bytes: "0011223344aa".to_owned(),
            },
            inputs: Inputs {
                boot: vec!["0 -".to_owned()],
                turn: vec!["0 A".to_owned()],
            },
        }
    }

    fn entity(x: i16, hp: i16) -> Entity {
        Entity {
            kind: 1,
            x,
            y: -12,
            species: 2,
            level: 5,
            hp,
            max_hp: 25,
            speed_stage: 1,
            belly: None,
            statuses: None,
            moves: None,
        }
    }

    fn row(frame: u64, hp: i16) -> TurnRow {
        TurnRow {
            fractional_turn: 3,
            run_seed: 123_456,
            floor_seed: 654_321,
            s_prng_state: 7,
            dungeon_rng: 0xAAAA_AAAA,
            dungeon_preseed: 0x5555_5555,
            team: [Some(entity(10, hp)), None, None, None],
            wild: vec![entity(4, 9)],
            tiles_sha256: "0123456789abcdef".to_owned(),
            frame,
            actions: Vec::new(),
            items: None,
            traps: None,
            stairs: None,
        }
    }

    fn monster(e: Entity) -> Monster {
        Monster {
            pos: (e.x, e.y),
            visible: true,
            info: EntityInfo {
                species: e.species as u16,
                apparent_species: e.species as u16,
                not_team_member: false,
                is_team_leader: false,
                level: e.level,
                iq: 0,
                hp: e.hp,
                max_hp: e.max_hp,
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
                regen_speed: 0,
                exp: 0,
                exp_gained: 0,
                iq_skills: 0,
                bide_move_slot: 0,
                exposed: false,
            },
        }
    }

    /// The snapshot that matches `row` exactly.
    fn state_for(row: &TurnRow) -> Snapshot {
        Snapshot {
            global: 7,
            run_seed: 123_456,
            floors_entered: 1,
            floors: Vec::new(),
            dungeon: Some(DungeonSnapshot {
                rng: row.dungeon_rng,
                floor: FloorSnapshot {
                    tiles: Vec::new(),
                    stairs: None,
                    rooms: Vec::new(),
                },
                team: row.team.iter().flatten().copied().map(monster).collect(),
                wild: row.wild.iter().copied().map(monster).collect(),
                turn: 0,
                fractional_turn: 0,
                pending_end_of_turns: 0,
                leader_speed: 0,
                speed_stage: None,
                shop_pass: false,
                monster_house_room: 0xFF,
                player_spawn: None,
                stairs_spawn: None,
                stairs_pending: false,
                darkness: 0,
                items: ItemsSnapshot::default(),
            }),
        }
    }

    #[test]
    fn matching_rows_have_no_diff() {
        let rows = vec![row(1, 20), row(2, 19)];
        let states: Vec<Snapshot> = rows.iter().map(state_for).collect();
        assert!(compare_row(&rows[0], &states[0]).is_empty());
        assert_eq!(diff_trace(&rows, &states).expect("same count"), None);
    }

    #[test]
    fn one_edited_field_is_the_first_divergence() {
        let rows = vec![row(1, 20), row(2, 19)];
        let mut states: Vec<Snapshot> = rows.iter().map(state_for).collect();
        // The sim says the leader has 18 HP on the second row.
        states[1].dungeon.as_mut().expect("dungeon").team[0].info.hp = 18;
        let divergence = diff_trace(&rows, &states)
            .expect("same count")
            .expect("row 2 differs");
        assert_eq!(divergence.row, 2);
        assert_eq!(divergence.frame, 2);
        assert_eq!(divergence.fractional_turn, 3);
        assert_eq!(
            divergence.diffs,
            vec![FieldDiff {
                path: "team[0].hp".to_owned(),
                expected: "19".to_owned(),
                actual: "18".to_owned(),
            }]
        );
        let text = render_divergence(&divergence);
        assert!(text.starts_with("divergence at row 2 (frame 2, fractionalTurn 3)\n"));
        assert!(text.contains("  team[0].hp: expected 19, actual 18\n"));
    }

    #[test]
    fn missing_wild_monster_and_rng_are_reported_by_path() {
        let rows = [row(1, 20)];
        let mut state = state_for(&rows[0]);
        let dungeon = state.dungeon.as_mut().expect("dungeon");
        dungeon.wild.clear();
        dungeon.rng ^= 1;
        let diffs = compare_row(&rows[0], &state);
        assert_eq!(
            diffs,
            vec![
                FieldDiff {
                    path: "dungeonRng".to_owned(),
                    expected: 0xAAAA_AAAA_i64.to_string(),
                    actual: (0xAAAA_AAAA_i64 ^ 1).to_string(),
                },
                FieldDiff {
                    path: "wild[0]".to_owned(),
                    expected: "present".to_owned(),
                    actual: "absent".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn state_count_must_match_row_count() {
        let rows = vec![row(1, 20), row(2, 19)];
        let states = vec![state_for(&rows[0])];
        assert!(matches!(
            diff_trace(&rows, &states),
            Err(HarnessError::StateCount { rows: 2, states: 1 })
        ));
    }

    #[test]
    fn bad_header_is_refused() {
        // Unknown ROM SHA-1.
        assert!(check_rom(&header(), SUPPORTED_DUMPS).is_err());
        let mut known = header();
        known.rom.sha1 = SUPPORTED_DUMPS[0].sha1.to_string();
        assert!(check_rom(&known, SUPPORTED_DUMPS).is_ok());
        // Wrong schema version (v1 is refused now that v2 is the version read).
        let mut value = serde_json::to_value(header()).expect("to_value");
        value["schemaVersion"] = serde_json::json!(1);
        let text = format!("{value}\n");
        assert!(matches!(
            rescue_trace::read_trace(text.as_bytes()),
            Err(rescue_trace::TraceError::UnsupportedSchema(1))
        ));
    }

    #[test]
    fn states_file_round_trips_and_bad_line_is_located() {
        let rows = [row(1, 20)];
        let state = state_for(&rows[0]);
        let good = serde_json::to_string(&state).expect("encode");
        let text = format!("{good}\n\n{{not json\n");
        match read_states(text.as_bytes()) {
            Err(HarnessError::BadStates { line, .. }) => assert_eq!(line, 3),
            other => panic!("expected BadStates on line 3, got {other:?}"),
        }
        let back = read_states(format!("{good}\n").as_bytes()).expect("one snapshot");
        assert_eq!(back, vec![state]);
    }
}
