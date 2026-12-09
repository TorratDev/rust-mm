//! `rescue-trace-harness capture`: records a golden trace (schema v3, docs/golden-traces.md)
//! from the retail ROM on the dust emulator. Port of `scripts/capture_golden.py` and
//! `verification/v7-trace/retail_trace.py` (#661).
//!
//! Plays a scripted input sequence in dust (`dust-headless`, through `rescue-emu-probe`) and
//! writes one JSON Lines row each time `RunFractionalTurn_Async` runs. Each row's `actions`
//! holds the leader's action records read at [`ACTION_HOOK`] for that turn.
//!
//! Two steps:
//!
//! 1. Make a dust save state at the first dungeon floor, once per ROM and firmware:
//!    `capture ROM --make-state STATE` (DeSmuME `.dst` files do not load in dust).
//! 2. Record a trace from it: `capture ROM OUT --state STATE --scenario NAME`.
//!
//! The boot presses each key when the game's global LCG reaches DeSmuME's value for it
//! (`--boot-sync`, see [`crate::boot_sync`]), so dust makes DeSmuME's quiz answers and draws
//! its run seed; `--boot-sync none` replays the boot inputs by frame number instead.
//!
//! Without `--state` the boot is replayed from power-on instead. The boot seed is the
//! 6 bytes at `027FFCF4`, read before any input (docs/re/rng.md); it comes from the firmware
//! MAC, so pass DeSmuME's firmware with `--firmware` to get DeSmuME's seed.
//!
//! The ROM must be the supported dump. The output holds decoded state from the user's own
//! dump: keep it, the states and the firmware out of the repository (docs/legal.md).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::boot_sync;
use rescue_emu_probe::{
    self as rt, Emu, LaunchOptions, Ram, SessionOptions, parse_inputs, poke::Poke, snapshot,
};
use rescue_nds::rom::{Sha1, identify_bytes};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const SCHEMA_VERSION: u32 = rescue_trace::SCHEMA_VERSION;
/// After the call that chooses one leader action (overlay 1, #367).
pub const ACTION_HOOK: u32 = 0x0214_10D4;
pub const SEED_LEN: u32 = 6;
pub const EMULATOR_NAME: &str = "dust (dust-headless)";
/// The dust commit `dust-client` is pinned to in the workspace `Cargo.toml`; keep them equal.
pub const DUST_REV: &str = "b9052c9d37f7c2aff3d16e25e14cac41ae15750a";

const USAGE: &str = "usage: rescue-trace-harness capture ROM --make-state STATE [--settle-frames N]
       rescue-trace-harness capture ROM OUT [--state STATE] [--scenario NAME]
                                    [--turn-inputs FILE] [--frames N] [--turn-reference TRACE]
                                    [--poke-bag ID:QTY]...
  common: [--firmware FILE] [--boot-inputs FILE] [--boot-sync FILE|none]
          [--max-boot-frames N]; dust-headless from $DUST_HEADLESS or PATH";

/// `gDungeon + 0x64C`: gates bag access and tutorial dialogs in story dungeons (docs/re/items.md).
const BAG_GATE: u32 = 0x64C;
/// Number of bag slots in the team inventory (`0x20` slots max in Red/Blue; Blue floor bag is 20).
const MAX_BAG_SLOTS: usize = 20;

/// Parsed `capture` arguments.
#[derive(Debug, PartialEq)]
pub struct Args {
    pub rom: PathBuf,
    pub out: Option<PathBuf>,
    pub make_state: Option<PathBuf>,
    pub state: Option<PathBuf>,
    pub scenario: String,
    pub boot_inputs: PathBuf,
    /// DeSmuME's LCG reference for the boot; `None` replays the boot by frame number.
    pub boot_sync: Option<PathBuf>,
    pub turn_inputs: PathBuf,
    /// A trace of the same scenario from another emulator: each turn input is then timed from
    /// the turn row before it in that trace, not from the state.
    pub turn_reference: Option<PathBuf>,
    pub frames: u32,
    pub max_boot_frames: u32,
    /// With `--make-state`: frames run after the dungeon setup before saving (the team spawns
    /// about 40 frames after it; an RL start state needs the team, #667).
    pub settle_frames: u32,
    pub firmware: Option<PathBuf>,
    /// Seed bag items `(id, qty)` poked 60 frames after entering the dungeon, opening the bag gate.
    pub poke_bag: Vec<(u8, u8)>,
}

/// `verification/v7-trace` in this checkout, for the default input files.
fn v7_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../verification/v7-trace")
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        rom: PathBuf::new(),
        out: None,
        make_state: None,
        state: None,
        scenario: "turn_inputs".to_owned(),
        boot_inputs: v7_dir().join("boot_to_dungeon.txt"),
        boot_sync: Some(v7_dir().join("boot_to_dungeon.sync.txt")),
        turn_inputs: v7_dir().join("turn_inputs.txt"),
        turn_reference: None,
        frames: 3000,
        max_boot_frames: 30000,
        settle_frames: 0,
        firmware: None,
        poke_bag: Vec::new(),
    };
    let mut positional = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if !arg.starts_with("--") {
            positional.push(PathBuf::from(arg));
            continue;
        }
        let value = it
            .next()
            .ok_or_else(|| format!("{arg} needs a value\n{USAGE}"))?;
        let number = || {
            value
                .parse()
                .map_err(|_| format!("{arg}: not a number: {value}"))
        };
        match arg.as_str() {
            "--make-state" => a.make_state = Some(value.into()),
            "--state" => a.state = Some(value.into()),
            "--scenario" => a.scenario = value.clone(),
            "--boot-inputs" => a.boot_inputs = value.into(),
            "--boot-sync" => a.boot_sync = (value != "none").then(|| value.into()),
            "--turn-inputs" => a.turn_inputs = value.into(),
            "--turn-reference" => a.turn_reference = Some(value.into()),
            "--frames" => a.frames = number()?,
            "--max-boot-frames" => a.max_boot_frames = number()?,
            "--settle-frames" => a.settle_frames = number()?,
            "--firmware" => a.firmware = Some(value.into()),
            "--poke-bag" => {
                if a.poke_bag.len() >= MAX_BAG_SLOTS {
                    return Err(format!(
                        "--poke-bag: at most {MAX_BAG_SLOTS} items fit in the bag"
                    ));
                }
                a.poke_bag.push(parse_bag_item(value)?);
            }
            _ => return Err(format!("unknown option {arg}\n{USAGE}")),
        }
    }
    let mut positional = positional.into_iter();
    a.rom = positional.next().ok_or(USAGE)?;
    a.out = positional.next();
    if positional.next().is_some() || (a.out.is_none() == a.make_state.is_none()) {
        return Err(format!("give exactly one of OUT and --make-state\n{USAGE}"));
    }
    if a.make_state.is_some() && !a.poke_bag.is_empty() {
        return Err(format!(
            "--poke-bag is only used when recording a trace\n{USAGE}"
        ));
    }
    Ok(a)
}

fn parse_bag_item(value: &str) -> Result<(u8, u8), String> {
    let (id_str, qty_str) = value
        .split_once(':')
        .ok_or_else(|| format!("--poke-bag expects ID:QTY, got {value}"))?;
    let id = match id_str
        .strip_prefix("0x")
        .or_else(|| id_str.strip_prefix("0X"))
    {
        Some(hex) => u8::from_str_radix(hex, 16),
        None => id_str.parse(),
    }
    .map_err(|_| format!("--poke-bag: invalid item id {id_str}"))?;
    let qty = qty_str
        .parse()
        .map_err(|_| format!("--poke-bag: invalid qty {qty_str}"))?;
    if id == 0 {
        return Err("--poke-bag: item id must be non-zero".to_owned());
    }
    Ok((id, qty))
}

fn poke_bag_items(ram: &Ram, items: &[(u8, u8)]) -> Result<(), String> {
    let dg = ram.u32(rt::G_DUNGEON).map_err(|e| e.to_string())?;
    let inv = ram.u32(rt::INV_PTR).map_err(|e| e.to_string())?;
    if dg == 0 || inv == 0 {
        return Err("poke-bag: dungeon or inventory pointer is null at frame 60".to_owned());
    }
    for (slot, &(id, qty)) in items.iter().enumerate() {
        let base = inv + slot as u32 * 3;
        ram.poke_u8(base, 1).map_err(|e| e.to_string())?;
        ram.poke_u8(base + 1, qty).map_err(|e| e.to_string())?;
        ram.poke_u8(base + 2, id).map_err(|e| e.to_string())?;
    }
    ram.poke_u8(dg + BAG_GATE, 1).map_err(|e| e.to_string())?;
    Ok(())
}

/// Runs `capture`. `Err` on any failure (exit 2 in the CLI).
pub fn run(args: &[String]) -> Result<(), String> {
    let a = parse_args(args)?;
    let rom = std::fs::read(&a.rom).map_err(|e| format!("{}: {e}", a.rom.display()))?;
    let sha1 = identify_bytes(&rom)
        .map_err(|e| format!("{}: {e}", a.rom.display()))?
        .dump()
        .sha1
        .to_string();
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware: a.firmware.clone(),
            ..Default::default()
        },
    };
    let emu = Emu::launch(&a.rom, &opts).map_err(|e| e.to_string())?;
    match &a.make_state {
        Some(state) => make_state(&emu, &a, state, &sha1),
        None => record(&emu, &a, &sha1),
    }
}

/// Input lines in the header format: `FRAME KEY ...`, no comments, no blank lines.
pub fn input_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|raw| raw.split('#').next().unwrap_or("").split_whitespace())
        .map(|words| words.collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect()
}

fn read_input_lines(path: &Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(input_lines(&text))
}

fn inputs(path: &Path) -> Result<BTreeMap<u32, u32>, String> {
    parse_inputs(path).map_err(|e| e.to_string())
}

fn first_input_frame(lines: &[String]) -> Result<u32, String> {
    lines
        .iter()
        .filter_map(|line| line.split(' ').next()?.parse().ok())
        .min()
        .ok_or_else(|| "the boot inputs are empty".to_owned())
}

/// Runs frames with no input until the boot seed is set; it must be set before any input.
fn read_seed(emu: &Emu, before_frame: u32) -> Result<(Vec<u8>, u32), String> {
    let ram = emu.ram();
    for f in 0..before_frame {
        emu.cycle().map_err(|e| e.to_string())?;
        let seed = ram
            .bytes(rt::SEED_SOURCE, SEED_LEN)
            .map_err(|e| e.to_string())?;
        if seed.iter().any(|&b| b != 0) {
            return Ok((seed, f));
        }
    }
    Err(format!(
        "boot seed at {:08X} stayed 0 before the first input frame (is --firmware a dump with a MAC?)",
        rt::SEED_SOURCE
    ))
}

/// Plays the boot from the frame after the seed until the dungeon exists: synced to DeSmuME's
/// LCG with `--boot-sync`, else by frame number.
fn boot(
    emu: &Emu,
    a: &Args,
    boot_lines: &[String],
    seed: &[u8],
    seed_frame: u32,
) -> Result<boot_sync::Boot, String> {
    let Some(path) = &a.boot_sync else {
        let boot = inputs(&a.boot_inputs)?;
        let frame = boot_to_dungeon(emu, &boot, seed_frame + 1, a.max_boot_frames)?;
        return Ok(boot_sync::Boot {
            frame,
            run_seed_pinned: None,
            moved: Vec::new(),
            inputs: boot
                .range(seed_frame + 1..=frame)
                .map(|(&f, &m)| (f, m))
                .collect(),
        });
    };
    let sync = read_sync(path, boot_lines, seed)?;
    boot_sync::boot(emu, &sync, seed_frame + 1, a.max_boot_frames)
}

/// Reads a sync file and checks it against the boot inputs and the boot seed.
fn read_sync(path: &Path, boot_lines: &[String], seed: &[u8]) -> Result<boot_sync::Sync, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let sync = boot_sync::parse_sync(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    boot_sync::check_matches(&sync, boot_lines)?;
    let mac: [u8; 6] = seed.try_into().map_err(|_| "boot seed is not 6 bytes")?;
    if rt::seed_state(&mac) != sync.seed {
        return Err(format!(
            "boot seed {} gives LCG seed {:08X}, the sync file has {:08X} (pass DeSmuME's firmware with --firmware)",
            hex(seed),
            rt::seed_state(&mac),
            sync.seed
        ));
    }
    Ok(sync)
}

/// The synced boot from power-on with the committed `boot_to_dungeon.txt` and its sync file,
/// for the probes (#665): `emu` must be fresh, launched with DeSmuME's firmware.
pub fn synced_boot(emu: &Emu, watch: boot_sync::Watch<'_>) -> Result<boot_sync::Boot, String> {
    let dir = v7_dir();
    let boot_lines = read_input_lines(&dir.join("boot_to_dungeon.txt"))?;
    let (seed, seed_frame) = read_seed(emu, first_input_frame(&boot_lines)?)?;
    let sync = read_sync(&dir.join("boot_to_dungeon.sync.txt"), &boot_lines, &seed)?;
    let booted = boot_sync::boot_with(emu, &sync, seed_frame + 1, 30000, watch)?;
    report_boot(&booted);
    Ok(booted)
}

/// Replays boot inputs from power-on (absolute frame numbers) until the dungeon exists.
fn boot_to_dungeon(
    emu: &Emu,
    boot: &BTreeMap<u32, u32>,
    start: u32,
    max: u32,
) -> Result<u32, String> {
    let ram = emu.ram();
    for f in start..max {
        if let Some(&mask) = boot.get(&f) {
            emu.keypad_update(mask).map_err(|e| e.to_string())?;
        }
        emu.cycle().map_err(|e| e.to_string())?;
        if f % 10 == 0 && ram.u32(rt::G_DUNGEON).map_err(|e| e.to_string())? != 0 {
            return Ok(f);
        }
    }
    Err("no dungeon reached; check the ROM and the boot inputs".to_owned())
}

/// The leader's action record (info +0x42 id, +0x44 direction, +0x46 param, +0x4C slot), or
/// `None` when team slot 0 has no valid entity.
fn leader_action(ram: &Ram, dungeon: u32) -> rt::Result<Option<Value>> {
    let leader = ram.u32(dungeon + rt::TEAM)?;
    if leader == 0 || ram.u32(leader)? == 0 {
        return Ok(None); // EntityIsValid: type != 0
    }
    let info = ram.u32(leader + rt::ENTITY_INFO)?;
    Ok(Some(json!({
        "id": ram.u16(info + 0x42)?,
        "direction": ram.u8(info + 0x44)?,
        "param": ram.u8(info + 0x46)?,
        "slot": ram.u8(info + 0x4C)?,
    })))
}

fn make_state(emu: &Emu, a: &Args, state: &Path, sha1: &str) -> Result<(), String> {
    let boot_lines = read_input_lines(&a.boot_inputs)?;
    let (seed, seed_frame) = read_seed(emu, first_input_frame(&boot_lines)?)?;
    let booted = boot(emu, a, &boot_lines, &seed, seed_frame)?;
    let dungeon_frame = booted.frame;
    for _ in 0..a.settle_frames {
        emu.cycle().map_err(|e| e.to_string())?;
    }
    emu.save_state(state).map_err(|e| e.to_string())?;
    let side = json!({
        "rom": {"sha1": sha1}, "bootInputs": boot_lines,
        "initialSeed": hex(&seed), "dungeonFrame": dungeon_frame,
        "bootSync": a.boot_sync.is_some(), "settleFrames": a.settle_frames,
        "movedPresses": booted.moved.iter()
            .map(|(line, frames)| json!({"line": line, "frames": frames}))
            .collect::<Vec<_>>(),
        "runSeedPinnedFrom": booted.run_seed_pinned.map(|v| format!("{v:08x}")),
        "dustBootInputs": booted.inputs.iter()
            .map(|&(frame, mask)| input_line(frame, mask))
            .collect::<Vec<_>>(),
    });
    report_boot(&booted);
    let side_path = sidecar(state);
    std::fs::write(&side_path, format!("{side:#}\n"))
        .map_err(|e| format!("{}: {e}", side_path.display()))?;
    eprintln!(
        "state saved at dungeon frame {dungeon_frame} + {}: {}",
        a.settle_frames,
        state.display()
    );
    Ok(())
}

/// A `FRAME KEY ...` input line (`-` for no key), as `parse_inputs` reads it.
pub fn input_line(frame: u32, mask: u32) -> String {
    const NAMES: [&str; 12] = [
        "A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L", "X", "Y",
    ];
    let keys: Vec<&str> = (0..12)
        .filter(|b| mask >> b & 1 != 0)
        .map(|b| NAMES[b])
        .collect();
    if keys.is_empty() {
        format!("{frame} -")
    } else {
        format!("{frame} {}", keys.join(" "))
    }
}

/// Prints what the synced boot changed (moved presses, the run-seed pin).
fn report_boot(booted: &boot_sync::Boot) {
    for (line, frames) in &booted.moved {
        eprintln!("boot line \"{line}\" pressed {frames:+} frames off its LCG index");
    }
    if let Some(v) = booted.run_seed_pinned {
        eprintln!("run-seed draw: dust's LCG {v:08X} set to DeSmuME's");
    }
}

/// The header's `emulator.version`; it notes a pinned run seed (dust's own LCG state there).
pub fn emulator_version(run_seed_pinned_from: Option<&str>) -> String {
    match run_seed_pinned_from {
        Some(v) => format!("dust {DUST_REV}; run seed pinned from {v}"),
        None => format!("dust {DUST_REV}"),
    }
}

fn sidecar(state: &Path) -> PathBuf {
    let mut name = state.as_os_str().to_owned();
    name.push(".json");
    name.into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What the two hooks share during a recording.
#[derive(Default)]
struct Recording {
    rows: Vec<Value>,
    frame: u32,
    tiles_seed: Option<u64>,
    tiles_hash: String,
    problems: Vec<String>,
}

fn lock(rec: &Mutex<Recording>) -> MutexGuard<'_, Recording> {
    rec.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record(emu: &Emu, a: &Args, sha1: &str) -> Result<(), String> {
    let mut pinned: Option<String> = None;
    let boot_lines = match &a.state {
        Some(state) => {
            let side_path = sidecar(state);
            let text = std::fs::read_to_string(&side_path)
                .map_err(|e| format!("{}: {e}", side_path.display()))?;
            let side: Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", side_path.display()))?;
            if side["rom"]["sha1"] != sha1 {
                return Err("the state was made from a different ROM".to_owned());
            }
            pinned = side["runSeedPinnedFrom"].as_str().map(str::to_owned);
            serde_json::from_value(side["bootInputs"].clone())
                .map_err(|e| format!("{}: bootInputs: {e}", side_path.display()))?
        }
        None => read_input_lines(&a.boot_inputs)?,
    };
    let turn_lines = read_input_lines(&a.turn_inputs)?;
    let turns = inputs(&a.turn_inputs)?;
    let anchored = match &a.turn_reference {
        Some(path) => {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            Some(anchor_inputs(&turns, &row_frames(&text)?))
        }
        None => None,
    };

    let (seed, seed_frame) = read_seed(emu, first_input_frame(&boot_lines)?)?;
    match &a.state {
        Some(state) => emu.load_state(state).map_err(|e| e.to_string())?,
        None => {
            let booted = boot(emu, a, &boot_lines, &seed, seed_frame)?;
            report_boot(&booted);
            pinned = booted.run_seed_pinned.map(|v| format!("{v:08x}"));
        }
    }

    let rec = Arc::new(Mutex::new(Recording::default()));
    let shared = Arc::clone(&rec);
    let turn_hook = move |ram: &Ram, _: &rt::Hit| -> rt::Result<()> {
        let dungeon = ram.u32(rt::G_DUNGEON)?;
        if dungeon == 0 {
            return Ok(());
        }
        let mut row = snapshot(ram, dungeon)?;
        let mut r = lock(&shared);
        if row["floorSeed"].as_u64() != r.tiles_seed {
            r.tiles_seed = row["floorSeed"].as_u64();
            let tiles = ram.bytes(dungeon + rt::TILES, rt::TILES_LEN)?;
            r.tiles_hash = hex(&Sha256::digest(&tiles))[..16].to_owned();
        }
        row["tilesSha256"] = json!(r.tiles_hash);
        row["frame"] = json!(r.frame);
        row["actions"] = json!([]);
        r.rows.push(row);
        Ok(())
    };
    let shared = Arc::clone(&rec);
    let action_hook = move |ram: &Ram, _: &rt::Hit| -> rt::Result<()> {
        let dungeon = ram.u32(rt::G_DUNGEON)?;
        if dungeon == 0 || lock(&shared).rows.is_empty() {
            return Ok(());
        }
        let action = leader_action(ram, dungeon)?;
        let mut r = lock(&shared);
        match action {
            Some(action) => {
                if let Some(Value::Array(actions)) =
                    r.rows.last_mut().map(|row| &mut row["actions"])
                {
                    actions.push(action);
                }
            }
            None => {
                let frame = r.frame;
                r.problems
                    .push(format!("frame {frame}: action hook found no leader"));
            }
        }
        Ok(())
    };
    emu.register_exec(rt::TRIGGER, turn_hook)
        .map_err(|e| e.to_string())?;
    emu.register_exec(ACTION_HOOK, action_hook)
        .map_err(|e| e.to_string())?;
    // Anchored inputs: (next input, dust frame of each row so far is in `rec`).
    let mut next = 0;
    for f in 0..a.frames {
        if f == 60 && !a.poke_bag.is_empty() {
            poke_bag_items(&emu.ram(), &a.poke_bag)?;
        }
        lock(&rec).frame = f;
        match &anchored {
            None => {
                if let Some(&mask) = turns.get(&f) {
                    emu.keypad_update(mask).map_err(|e| e.to_string())?;
                }
            }
            Some(list) => {
                let r = lock(&rec);
                while let Some(input) = list.get(next) {
                    let base = match input.rows {
                        0 => 0,
                        n if r.rows.len() >= n => {
                            r.rows[n - 1]["frame"].as_u64().unwrap_or(0) as u32
                        }
                        _ => break,
                    };
                    if f < base + input.offset {
                        break;
                    }
                    emu.keypad_update(input.mask).map_err(|e| e.to_string())?;
                    next += 1;
                }
            }
        }
        emu.cycle().map_err(|e| e.to_string())?;
    }

    let r = lock(&rec);
    if r.rows.is_empty() {
        return Err("no RunFractionalTurn_Async call was seen; check the turn inputs".to_owned());
    }
    if !r.problems.is_empty() {
        let first: Vec<_> = r.problems.iter().take(10).cloned().collect();
        return Err(format!(
            "leader action capture failed:\n{}",
            first.join("\n")
        ));
    }
    let header = json!({
        "schemaVersion": SCHEMA_VERSION,
        "rom": {"sha1": sha1},
        "emulator": {"name": EMULATOR_NAME, "version": emulator_version(pinned.as_deref())},
        "scenario": a.scenario,
        "initialSeed": {"source": format!("{:08X}", rt::SEED_SOURCE), "bytes": hex(&seed)},
        "inputs": {"boot": boot_lines, "turn": turn_lines},
    });
    // serde_json's map is sorted, so this is capture_golden.py's sort_keys output.
    let mut text = format!("{header}\n");
    for row in &r.rows {
        text.push_str(&format!("{row}\n"));
    }
    let out = a.out.as_deref().ok_or(USAGE)?;
    std::fs::write(out, &text).map_err(|e| format!("{}: {e}", out.display()))?;
    check_read_back(out, sha1, r.rows.len())?;
    eprintln!(
        "{} rows, sha1 {}",
        r.rows.len(),
        Sha1::of_bytes(text.as_bytes())
    );
    Ok(())
}

/// One turn input timed from a reference trace: applied `offset` frames after the dust frame of
/// row `rows` (counting from 1; 0 means from the state).
#[derive(Debug, PartialEq)]
pub struct AnchoredInput {
    pub rows: usize,
    pub offset: u32,
    pub mask: u32,
}

/// The `frame` of each row of a golden trace (JSON Lines, header first).
pub fn row_frames(text: &str) -> Result<Vec<u32>, String> {
    text.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let row: Value =
                serde_json::from_str(l).map_err(|e| format!("reference trace: {e}"))?;
            row["frame"]
                .as_u64()
                .and_then(|f| u32::try_from(f).ok())
                .ok_or_else(|| "reference trace: a row has no frame".to_owned())
        })
        .collect()
}

/// Times each input from the last reference row before its frame (a row at frame F fires
/// after the input of frame F). The emulators run turns at different speeds (dust has no lag
/// frames where DeSmuME has), so frame numbers from the state drift apart over a scenario;
/// the turn rows do not.
pub fn anchor_inputs(inputs: &BTreeMap<u32, u32>, row_frames: &[u32]) -> Vec<AnchoredInput> {
    inputs
        .iter()
        .map(|(&frame, &mask)| {
            let rows = row_frames.partition_point(|&r| r < frame);
            let base = rows.checked_sub(1).map_or(0, |i| row_frames[i]);
            AnchoredInput {
                rows,
                offset: frame - base,
                mask,
            }
        })
        .collect()
}

/// Reads the file back with `rescue-trace` and compares it with what was written.
fn check_read_back(path: &Path, sha1: &str, rows: usize) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let trace = rescue_trace::read_trace(std::io::BufReader::new(file))
        .map_err(|e| format!("rescue-trace rejected the file: {e}"))?;
    if trace.rows.len() != rows
        || trace.header.rom.sha1 != sha1
        || trace.header.schema_version != SCHEMA_VERSION
    {
        return Err(format!(
            "read-back mismatch: wrote {rows} rows for {sha1}, read {} rows for {} (schema {})",
            trace.rows.len(),
            trace.header.rom.sha1,
            trace.header.schema_version
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_record_and_make_state() {
        let a = parse_args(&args(&[
            "rom.nds",
            "out.jsonl",
            "--state",
            "s",
            "--frames",
            "800",
            "--firmware",
            "fw.bin",
        ]))
        .unwrap();
        assert_eq!(a.out, Some("out.jsonl".into()));
        assert_eq!(a.state, Some("s".into()));
        assert_eq!(a.frames, 800);
        assert_eq!(a.firmware, Some("fw.bin".into()));
        let a = parse_args(&args(&["rom.nds", "--make-state", "s"])).unwrap();
        assert_eq!((a.out, a.make_state), (None, Some("s".into())));
        assert!(a.boot_sync.is_some());
        let a = parse_args(&args(&[
            "rom.nds",
            "--make-state",
            "s",
            "--boot-sync",
            "none",
        ]))
        .unwrap();
        assert_eq!(a.boot_sync, None);
        let a = parse_args(&args(&[
            "rom.nds",
            "--make-state",
            "s",
            "--settle-frames",
            "160",
        ]));
        assert_eq!(a.unwrap().settle_frames, 160);
    }

    #[test]
    fn rejects_bad_usage() {
        assert!(parse_args(&args(&["rom.nds"])).is_err());
        assert!(parse_args(&args(&["rom.nds", "out", "--make-state", "s"])).is_err());
        assert!(parse_args(&args(&["rom.nds", "out", "--frames", "x"])).is_err());
        assert!(parse_args(&args(&["rom.nds", "out", "--bogus", "1"])).is_err());
    }

    #[test]
    fn version_notes_a_pinned_run_seed() {
        assert_eq!(emulator_version(None), format!("dust {DUST_REV}"));
        assert!(emulator_version(Some("fb433107")).ends_with("; run seed pinned from fb433107"));
    }

    #[test]
    fn anchors_inputs_on_reference_rows() {
        let trace = "{\"h\":1}\n{\"frame\":315}\n{\"frame\":315}\n{\"frame\":401}\n";
        let frames = row_frames(trace).unwrap();
        assert_eq!(frames, [315, 315, 401]);
        let inputs = BTreeMap::from([(300, 1), (315, 0), (400, 0x80), (406, 0)]);
        let got = anchor_inputs(&inputs, &frames);
        let want = |rows, offset, mask| AnchoredInput { rows, offset, mask };
        assert_eq!(
            got,
            [
                want(0, 300, 1),
                want(0, 315, 0),
                want(2, 85, 0x80),
                want(3, 5, 0)
            ]
        );
    }

    #[test]
    fn input_lines_drop_comments_and_blanks() {
        let lines = input_lines("# c\n0  A B # x\n\n4 -\n");
        assert_eq!(lines, ["0 A B", "4 -"]);
        assert_eq!(first_input_frame(&lines), Ok(0));
    }

    #[test]
    fn input_line_round_trips() {
        for line in ["900 START", "906 -", "30 A UP"] {
            let (&f, &m) = rt::parse_inputs_str(line).unwrap().iter().next().unwrap();
            assert_eq!(input_line(f, m), line);
        }
    }

    #[test]
    fn default_input_files_exist() {
        let a = parse_args(&args(&["rom.nds", "out"])).unwrap();
        assert!(a.boot_inputs.is_file() && a.turn_inputs.is_file());
    }

    #[test]
    fn parses_poke_bag_items() {
        let a = parse_args(&args(&[
            "rom.nds",
            "out",
            "--poke-bag",
            "0x37:1",
            "--poke-bag",
            "1:5",
        ]))
        .unwrap();
        assert_eq!(a.poke_bag, [(0x37, 1), (1, 5)]);
        assert!(parse_args(&args(&["rom.nds", "out", "--poke-bag", "bad"])).is_err());
        assert!(parse_args(&args(&["rom.nds", "out", "--poke-bag", "0:1"])).is_err());
        assert!(
            parse_args(&args(&[
                "rom.nds",
                "--make-state",
                "s",
                "--poke-bag",
                "1:1"
            ]))
            .is_err()
        );
    }
}
