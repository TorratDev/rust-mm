//! Golden-trace format, schema version 3. The spec is `docs/golden-traces.md`.
//!
//! A trace is JSON Lines: one header object, then one object per
//! `RunFractionalTurn_Async` call. Each row carries the leader's action records
//! for that turn. This crate reads and writes the format and checks the values
//! the spec states. It holds no game data.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]

use std::fmt;
use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};

/// The schema version this crate reads and writes.
pub const SCHEMA_VERSION: u32 = 3;

/// Input key names, as they appear in the `FRAME KEY ...` lines.
pub const KEYS: [&str; 12] = [
    "A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L", "X", "Y",
];

/// The first line of a trace file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Header {
    pub schema_version: u32,
    pub rom: Rom,
    pub emulator: Emulator,
    pub scenario: String,
    pub initial_seed: InitialSeed,
    pub inputs: Inputs,
}

/// The ROM the trace was captured from, by SHA-1 (40 lowercase hex digits).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rom {
    pub sha1: String,
}

/// The emulator that captured the trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Emulator {
    pub name: String,
    pub version: String,
}

/// The boot seed: 6 bytes copied from `source` (an 8-digit hex RAM address) at boot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitialSeed {
    pub source: String,
    pub bytes: String,
}

/// The input command lists, each line in the `FRAME KEY ...` format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inputs {
    pub boot: Vec<String>,
    pub turn: Vec<String>,
}

/// One turn: the state read when `RunFractionalTurn_Async` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnRow {
    pub fractional_turn: i16,
    pub run_seed: u32,
    pub floor_seed: u32,
    #[serde(rename = "sPRNGState")]
    pub s_prng_state: u32,
    pub dungeon_rng: u32,
    pub dungeon_preseed: u32,
    /// Four slots, `null` where no team member is set.
    pub team: [Option<Entity>; 4],
    /// Only the set slots; empty slots are left out.
    pub wild: Vec<Entity>,
    /// First 16 hex digits of SHA-256 over the tile grid (see the spec).
    pub tiles_sha256: String,
    /// Frame counter of the capture run.
    pub frame: u64,
    /// The leader's action records for this turn, in the order the game chose them.
    /// Empty when the leader does not act. Each record is written after its row.
    pub actions: Vec<Action>,
    /// The item state of this turn. Absent (not captured) rows are not compared. Optional so
    /// that rows without it still read.
    #[serde(default)]
    pub items: Option<ItemsRow>,
    /// Active floor traps (up to 64). Optional so rows without it still read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traps: Option<Vec<TrapRow>>,
    /// Stairs position on the floor. Absent when unset (`-1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stairs: Option<PosRow>,
}

/// One leader action, from the leader's entity info when the game chooses it.
/// The field meanings are in the spec (`docs/golden-traces.md`, "Action record").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Action {
    /// Raw action id, not named here (info `+0x42`).
    pub id: u16,
    /// The direction the game stored, 0 to 7 (info `+0x44`).
    pub direction: u8,
    /// Action parameter byte (info `+0x46`).
    pub param: u8,
    /// Move slot (info `+0x4C`).
    pub slot: u8,
}

/// One monster, item or trap, read through its entity pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entity {
    #[serde(rename = "type")]
    pub kind: u32,
    pub x: i16,
    pub y: i16,
    pub species: i16,
    pub level: u8,
    pub hp: i16,
    pub max_hp: i16,
    pub speed_stage: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub belly: Option<BellyRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statuses: Option<StatusesRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moves: Option<[MoveRow; 4]>,
}

/// Belly and max-belly fixed-point values (`+0x10E`, `+0x112`) plus empty flag (`+0x118`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BellyRow {
    pub whole: i16,
    pub frac: i16,
    pub max_whole: i16,
    pub max_frac: i16,
    pub empty: bool,
}

/// Status bytes and turn counters from entity info (`+0x99..+0xED`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusesRow {
    pub sleep: u8,
    pub sleep_turns: u8,
    pub burn: u8,
    pub burn_turns: u8,
    pub burn_damage_countdown: u8,
    pub bad_poison_damage_index: u8,
    pub frozen: u8,
    pub frozen_turns: u8,
    pub cringe: u8,
    pub cringe_turns: u8,
    pub bide: u8,
    pub bide_turns: u8,
    pub reflect: u8,
    pub reflect_turns: u8,
    pub curse: u8,
    pub curse_turns: u8,
    pub leech_seed: u8,
    pub leech_seed_turns: u8,
    pub sure_shot: u8,
    pub sure_shot_turns: u8,
    pub invisible: u8,
    pub invisible_turns: u8,
    pub blinker: u8,
    pub blinker_turns: u8,
    pub muzzled: u8,
    pub muzzled_turns: u8,
    pub terrified_turns: u8,
    pub speed_up_counters: [u8; 5],
    pub speed_down_counters: [u8; 5],
}

/// One 6-byte move slot from entity info (`+0xF4 + 6*i`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveRow {
    pub flags: u8,
    pub flags2: u8,
    pub id: u16,
    pub pp: u8,
    pub ginseng: u8,
}

/// One active trap on the floor (`gDungeon+0x114B4`, info at `gDungeon+0x3426 + 2*i`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrapRow {
    pub x: i16,
    pub y: i16,
    pub id: u8,
    pub flags: u8,
    pub visible: bool,
}

/// A 2D tile coordinate (used for `stairs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PosRow {
    pub x: i16,
    pub y: i16,
}

/// One item: the game's three bytes (flags, quantity, id), as the sim's `Item` holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ItemRow {
    pub flags: u8,
    pub qty: u8,
    pub id: u8,
}

/// One floor item: its tile and the item on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FloorItemRow {
    pub x: i16,
    pub y: i16,
    pub item: ItemRow,
}

/// The team's items: the money, the bag, the held item of each team slot, the floor item slots
/// and `numItems`. An empty slot is `null`. The bag has 20 slots and the floor 64; a list
/// shorter than that leaves the rest empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ItemsRow {
    pub money: i32,
    pub bag: Vec<Option<ItemRow>>,
    pub held: Vec<Option<ItemRow>>,
    pub floor: Vec<Option<FloorItemRow>>,
    pub num_items: u16,
}

/// A whole trace: the header and its rows in capture order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trace {
    pub header: Header,
    pub rows: Vec<TurnRow>,
}

/// One parsed `FRAME KEY ...` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputLine {
    pub frame: u64,
    /// Upper-case key names held from `frame`. Empty means all keys released.
    pub keys: Vec<String>,
}

#[derive(Debug)]
pub enum TraceError {
    Io(io::Error),
    /// A line that is not valid JSON or does not match the row or header shape.
    Json {
        line: usize,
        source: serde_json::Error,
    },
    /// Writing a value failed. Should not happen for the types here.
    Encode(serde_json::Error),
    /// The first line is not a header (no `schemaVersion`).
    MissingHeader,
    /// The header's `schemaVersion` is not one this crate reads.
    UnsupportedSchema(u64),
    /// A value breaks a rule the spec states.
    Invalid(String),
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json { line, source } => write!(f, "line {line}: {source}"),
            Self::Encode(e) => write!(f, "cannot encode trace: {e}"),
            Self::MissingHeader => write!(f, "first line is not a header (no schemaVersion)"),
            Self::UnsupportedSchema(v) => {
                write!(
                    f,
                    "schemaVersion {v} is not supported (this reader reads {SCHEMA_VERSION})"
                )
            }
            Self::Invalid(reason) => write!(f, "invalid trace: {reason}"),
        }
    }
}

impl std::error::Error for TraceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Json { source, .. } | Self::Encode(source) => Some(source),
            _ => None,
        }
    }
}

impl From<io::Error> for TraceError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Reads a whole trace. Blank lines are skipped.
pub fn read_trace<R: BufRead>(reader: R) -> Result<Trace, TraceError> {
    let mut header = None;
    let mut rows = Vec::new();
    for (index, text) in reader.lines().enumerate() {
        let text = text?;
        let line = index + 1;
        if text.trim().is_empty() {
            continue;
        }
        if header.is_none() {
            header = Some(parse_header(&text, line)?);
        } else {
            rows.push(
                serde_json::from_str(&text).map_err(|source| TraceError::Json { line, source })?,
            );
        }
    }
    let trace = Trace {
        header: header.ok_or(TraceError::MissingHeader)?,
        rows,
    };
    validate(&trace)?;
    Ok(trace)
}

/// Writes a trace as JSON Lines, after checking it.
pub fn write_trace<W: Write>(mut writer: W, trace: &Trace) -> Result<(), TraceError> {
    validate(trace)?;
    let header = serde_json::to_string(&trace.header).map_err(TraceError::Encode)?;
    writeln!(writer, "{header}")?;
    for row in &trace.rows {
        let text = serde_json::to_string(row).map_err(TraceError::Encode)?;
        writeln!(writer, "{text}")?;
    }
    Ok(())
}

/// Parses one `FRAME KEY ...` line. A lone `-` after the frame releases all keys.
pub fn parse_input_line(text: &str) -> Result<InputLine, TraceError> {
    let invalid = |why: &str| TraceError::Invalid(format!("input line {text:?}: {why}"));
    let mut words = text.split_whitespace();
    let frame = words
        .next()
        .and_then(|w| w.parse::<u64>().ok())
        .ok_or_else(|| invalid("frame must be a number"))?;
    let names: Vec<String> = words.map(str::to_ascii_uppercase).collect();
    if names.is_empty() {
        return Err(invalid("no keys (use `-` to release all)"));
    }
    if names == ["-"] {
        return Ok(InputLine {
            frame,
            keys: Vec::new(),
        });
    }
    for name in &names {
        if !KEYS.contains(&name.as_str()) {
            return Err(invalid(&format!("unknown key {name}")));
        }
    }
    Ok(InputLine { frame, keys: names })
}

fn parse_header(text: &str, line: usize) -> Result<Header, TraceError> {
    let json = |source| TraceError::Json { line, source };
    let value: serde_json::Value = serde_json::from_str(text).map_err(json)?;
    match value
        .get("schemaVersion")
        .and_then(serde_json::Value::as_u64)
    {
        None => return Err(TraceError::MissingHeader),
        Some(v) if v != u64::from(SCHEMA_VERSION) => return Err(TraceError::UnsupportedSchema(v)),
        Some(_) => {}
    }
    serde_json::from_value(value).map_err(json)
}

fn validate(trace: &Trace) -> Result<(), TraceError> {
    let header = &trace.header;
    if header.schema_version != SCHEMA_VERSION {
        return Err(TraceError::UnsupportedSchema(u64::from(
            header.schema_version,
        )));
    }
    let invalid = |what: &str| Err(TraceError::Invalid(what.to_owned()));
    if !is_lower_hex(&header.rom.sha1, 40) {
        return invalid("rom.sha1 must be 40 lowercase hex digits");
    }
    if !is_hex(&header.initial_seed.source, 8) {
        return invalid("initialSeed.source must be an 8-digit hex address");
    }
    if !is_lower_hex(&header.initial_seed.bytes, 12) {
        return invalid("initialSeed.bytes must be 12 hex digits (6 bytes)");
    }
    for line in &header.inputs.boot {
        parse_input_line(line)?;
    }
    for line in &header.inputs.turn {
        parse_input_line(line)?;
    }
    for row in &trace.rows {
        if !is_lower_hex(&row.tiles_sha256, 16) {
            return invalid("tilesSha256 must be 16 lowercase hex digits");
        }
        if row.wild.len() > 16 {
            return invalid("wild has more than 16 entries");
        }
        if row.traps.as_ref().is_some_and(|t| t.len() > 64) {
            return invalid("traps has more than 64 entries");
        }
        if row.actions.iter().any(|a| a.direction > 7) {
            return invalid("action direction must be 0 to 7");
        }
    }
    Ok(())
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_lower_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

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
                boot: vec!["0 -".to_owned(), "10 A".to_owned()],
                turn: vec!["0 A RIGHT".to_owned(), "4 -".to_owned()],
            },
        }
    }

    fn entity(species: i16) -> Entity {
        Entity {
            kind: 1,
            x: 10,
            y: -12,
            species,
            level: 5,
            hp: 20,
            max_hp: 25,
            speed_stage: 1,
            belly: None,
            statuses: None,
            moves: None,
        }
    }

    fn row(frame: u64, s_prng: u32) -> TurnRow {
        TurnRow {
            fractional_turn: 0,
            run_seed: 123_456,
            floor_seed: 654_321,
            s_prng_state: s_prng,
            dungeon_rng: 0xAAAA_AAAA,
            dungeon_preseed: 0x5555_5555,
            team: [Some(entity(1)), None, None, None],
            wild: vec![entity(2)],
            tiles_sha256: "0123456789abcdef".to_owned(),
            frame,
            actions: Vec::new(),
            items: None,
            traps: None,
            stairs: None,
        }
    }

    fn action(direction: u8) -> Action {
        Action {
            id: 0x14,
            direction,
            param: 1,
            slot: 2,
        }
    }

    #[test]
    fn round_trip_header_and_two_rows() {
        let mut second = row(43, 2);
        second.actions = vec![action(4)];
        let trace = Trace {
            header: header(),
            rows: vec![row(42, 1), second],
        };
        let mut bytes = Vec::new();
        write_trace(&mut bytes, &trace).expect("write");
        let back = read_trace(bytes.as_slice()).expect("read");
        assert_eq!(back, trace);
    }

    #[test]
    fn rejects_unknown_schema_version() {
        for version in [0_u64, 1, 2, 4] {
            let mut value = serde_json::to_value(header()).expect("to_value");
            value["schemaVersion"] = serde_json::json!(version);
            let text = format!("{value}\n");
            match read_trace(text.as_bytes()) {
                Err(TraceError::UnsupportedSchema(v)) => assert_eq!(v, version),
                other => {
                    panic!("schemaVersion {version}: expected UnsupportedSchema, got {other:?}")
                }
            }
        }
    }

    #[test]
    fn round_trip_v3_fields() {
        let mut leader = entity(158);
        leader.belly = Some(BellyRow {
            whole: 99,
            frac: 6000,
            max_whole: 100,
            max_frac: 0,
            empty: false,
        });
        leader.statuses = Some(StatusesRow {
            sleep: 1,
            sleep_turns: 3,
            speed_up_counters: [2, 0, 0, 0, 0],
            ..StatusesRow::default()
        });
        leader.moves = Some([
            MoveRow {
                flags: 5,
                flags2: 2,
                id: 10,
                pp: 30,
                ginseng: 0,
            },
            MoveRow::default(),
            MoveRow::default(),
            MoveRow::default(),
        ]);
        let mut r = row(42, 1);
        r.team[0] = Some(leader);
        r.traps = Some(vec![TrapRow {
            x: 12,
            y: 14,
            id: 6,
            flags: 0,
            visible: true,
        }]);
        r.stairs = Some(PosRow { x: 25, y: 18 });
        let trace = Trace {
            header: header(),
            rows: vec![r],
        };
        let mut bytes = Vec::new();
        write_trace(&mut bytes, &trace).expect("write");
        let back = read_trace(bytes.as_slice()).expect("read");
        assert_eq!(back, trace);
    }

    #[test]
    fn rejects_too_many_traps_and_unknown_v3_fields() {
        let mut bad = row(1, 1);
        bad.traps = Some(vec![
            TrapRow {
                x: 1,
                y: 2,
                id: 3,
                flags: 0,
                visible: false,
            };
            65
        ]);
        let trace = Trace {
            header: header(),
            rows: vec![bad],
        };
        assert!(matches!(validate(&trace), Err(TraceError::Invalid(_))));
        assert!(
            serde_json::from_str::<BellyRow>(
                r#"{"whole":100,"frac":0,"maxWhole":100,"maxFrac":0,"empty":false,"extra":1}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<TrapRow>(
                r#"{"x":1,"y":2,"id":3,"flags":0,"visible":true,"extra":1}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<PosRow>(r#"{"x":1,"y":2,"z":3}"#).is_err());
    }

    #[test]
    fn accepts_row_with_one_action_as_capture_writes_it() {
        // `json.dumps(row, sort_keys=True)` as capture_golden.py writes it: retail_trace.py's
        // row plus `actions`. One team member, no wild Pokemon, one leader action.
        let line = r#"{"actions": [{"direction": 4, "id": 20, "param": 1, "slot": 0}], "dungeonPreseed": 1431655765, "dungeonRng": 2863311531, "floorSeed": 654321, "fractionalTurn": 0, "frame": 42, "runSeed": 123456, "sPRNGState": 3735928559, "team": [{"hp": 20, "level": 5, "maxHp": 25, "species": 1, "speedStage": 6, "type": 1, "x": 10, "y": 12}, null, null, null], "tilesSha256": "0123456789abcdef", "wild": []}"#;
        let parsed: TurnRow = serde_json::from_str(line).expect("v2 row");
        assert_eq!(parsed.s_prng_state, 3_735_928_559);
        assert_eq!(parsed.frame, 42);
        assert_eq!(parsed.team[0].map(|e| e.max_hp), Some(25));
        assert!(parsed.team[1].is_none());
        assert!(parsed.wild.is_empty());
        let expected = Action {
            id: 20,
            direction: 4,
            param: 1,
            slot: 0,
        };
        assert_eq!(parsed.actions, vec![expected]);
    }

    #[test]
    fn row_without_actions_key_is_rejected() {
        // A v1-shaped row: the key is required in v2, so a missing key is an error.
        let line = r#"{"dungeonPreseed": 1, "dungeonRng": 2, "floorSeed": 3, "fractionalTurn": 0, "frame": 4, "runSeed": 5, "sPRNGState": 6, "team": [null, null, null, null], "tilesSha256": "0123456789abcdef", "wild": []}"#;
        assert!(serde_json::from_str::<TurnRow>(line).is_err());
    }

    #[test]
    fn rejects_unknown_row_field_such_as_inventory() {
        let line = r#"{"actions": [], "dungeonPreseed": 1, "dungeonRng": 2, "floorSeed": 3, "fractionalTurn": 0, "frame": 4, "inventory": [], "runSeed": 5, "sPRNGState": 6, "team": [null, null, null, null], "tilesSha256": "0123456789abcdef", "wild": []}"#;
        assert!(serde_json::from_str::<TurnRow>(line).is_err());
    }

    #[test]
    fn rejects_unknown_action_field() {
        let line = r#"{"direction": 4, "id": 20, "kind": "move", "param": 1, "slot": 0}"#;
        assert!(serde_json::from_str::<Action>(line).is_err());
    }

    #[test]
    fn rejects_action_direction_above_seven() {
        let mut bad = row(1, 1);
        bad.actions = vec![action(8)];
        let trace = Trace {
            header: header(),
            rows: vec![bad],
        };
        assert!(matches!(validate(&trace), Err(TraceError::Invalid(_))));
    }

    #[test]
    fn rejects_bad_tiles_hash_and_sha1() {
        let mut bad_row = row(1, 1);
        bad_row.tiles_sha256 = "0123456789ABCDEF".to_owned();
        let trace = Trace {
            header: header(),
            rows: vec![bad_row],
        };
        assert!(matches!(validate(&trace), Err(TraceError::Invalid(_))));

        let mut too_many_wild = row(1, 1);
        too_many_wild.wild = vec![entity(2); 17];
        let trace = Trace {
            header: header(),
            rows: vec![too_many_wild],
        };
        assert!(matches!(validate(&trace), Err(TraceError::Invalid(_))));

        let mut bad_header = header();
        bad_header.rom.sha1 = "xyz".to_owned();
        let trace = Trace {
            header: bad_header,
            rows: vec![],
        };
        assert!(matches!(validate(&trace), Err(TraceError::Invalid(_))));
    }

    #[test]
    fn first_line_must_be_a_header() {
        let text = r#"{"dungeonPreseed": 1, "frame": 4}"#;
        assert!(matches!(
            read_trace(text.as_bytes()),
            Err(TraceError::MissingHeader)
        ));
    }

    #[test]
    fn parses_input_lines() {
        let line = parse_input_line("20 A right").expect("valid");
        assert_eq!(
            line,
            InputLine {
                frame: 20,
                keys: vec!["A".to_owned(), "RIGHT".to_owned()]
            }
        );
        assert_eq!(
            parse_input_line("40 -").expect("release").keys,
            Vec::<String>::new()
        );
        assert!(parse_input_line("40 JUMP").is_err());
        assert!(parse_input_line("40").is_err());
        assert!(parse_input_line("x A").is_err());
    }
}
