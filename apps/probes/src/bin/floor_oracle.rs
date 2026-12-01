//! Floor-generation oracle on the supported Blue dump (#48). Port of
//! `verification/v7-trace/floor_oracle.py` on dust (#663).
//!
//! Gets to the first dungeon floor (a dust state with --state, else BOOT_INPUTS replayed by
//! frame from power-on until the dungeon exists), keeps that point, and then, for every
//! requested case, reloads it, forces the dungeon RNG state when GenerateFloor
//! (ov_0001::02151E7C) starts, and lets the game generate the floor. At the first turn
//! (RunFractionalTurn_Async) it records one JSON line: rngAtGenerate, layoutSha256 (tile
//! grid with the graphics-variant byte +0x04 zeroed), fieldSha256, layoutFnv1a, stairs,
//! rooms, terrainCounts, rngSteps, and generateEnd (the same at GenerateFloor's return,
//! 0x021525B4). See the Python probe for the field definitions. Hashes and counts only,
//! never the grid itself (docs/legal.md).
//!
//! Usage: floor_oracle ROM OUT.jsonl [--seeds S,S,...] [--globals G,G,...] [--layouts L,L,...]
//!                     [--boot-inputs FILE] [--max-boot-frames N] [--state STATE] [--firmware FW]
//!
//! On dust use --state with a `capture --make-state` state (the boot there is synced to
//! DeSmuME's LCG and the run seed pinned, so the natural floor is DeSmuME's).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{
    Emu, G_DUNGEON, G_DUNGEON_RNG, LcgClock, Ram, Result, S_PRNG, TRIGGER, keymask, keys,
    parse_inputs,
    poke::{Poke, take_firmware},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const GENERATE_FLOOR: u32 = 0x0215_1E7C;
/// After CloseFile, GenerateFloor's last call (floor_stages).
const GENERATE_FLOOR_END: u32 = 0x0215_25B4;
const TILES: u32 = 0x34B8;
const STAIRS: u32 = 0xC0BC;
/// The floor properties GenerateFloor reads (SpawnNonEnemies' r0), in the dungeon struct.
const PROPS: u32 = 0x1A2F6;
const TILE_SIZE: usize = 0x14;
const TILE_COUNT: usize = 56 * 32;
const FIELDS: [(&str, usize, usize); 8] = [
    ("terrain", 0x0, 2),
    ("spawnOrVisibility", 0x2, 2),
    ("graphicsVariant", 0x4, 1),
    ("room", 0x5, 1),
    ("walkable", 0x6, 4),
    ("unkE", 0xA, 2),
    ("monster", 0xC, 4),
    ("object", 0x10, 4),
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `steps_to` of retail_trace.py: LCG steps from `a` to `b`, `None` past 200000.
fn steps_to(a: u32, b: u32) -> Option<u64> {
    LcgClock::new(a).advance_to(b, 200_000)
}

fn describe(grid: &[u8], stairs: [i16; 2]) -> Value {
    let tiles: Vec<&[u8]> = grid.chunks(TILE_SIZE).take(TILE_COUNT).collect();
    let mut layout = Vec::with_capacity(grid.len());
    let mut fnv: u64 = 0xCBF2_9CE4_8422_2325;
    for t in &tiles {
        let mut z = t.to_vec();
        z[4] = 0;
        for &b in &z[..12] {
            fnv = (fnv ^ u64::from(b)).wrapping_mul(0x100_0000_01B3);
        }
        layout.extend_from_slice(&z);
    }
    let mut terrain: BTreeMap<String, usize> = BTreeMap::new();
    for t in &tiles {
        *terrain
            .entry((u16::from_le_bytes([t[0], t[1]]) & 3).to_string())
            .or_default() += 1;
    }
    let fields: BTreeMap<&str, String> = FIELDS
        .iter()
        .map(|&(name, o, n)| {
            let bytes: Vec<u8> = tiles
                .iter()
                .flat_map(|t| t[o..o + n].iter().copied())
                .collect();
            (name, hex(&Sha256::digest(&bytes))[..8].to_owned())
        })
        .collect();
    let rooms: BTreeSet<u8> = tiles.iter().map(|t| t[5]).filter(|&r| r != 0xFF).collect();
    json!({
        "layoutSha256": hex(&Sha256::digest(&layout))[..16],
        "layoutFnv1a": format!("{fnv:016x}"),
        "fieldSha256": fields,
        "terrainCounts": terrain,
        "rooms": rooms.len(),
        "stairs": stairs,
    })
}

fn grid_and_stairs(ram: &Ram) -> Result<Value> {
    let d = ram.u32(G_DUNGEON)?;
    let grid = ram.bytes(d + TILES, (TILE_COUNT * TILE_SIZE) as u32)?;
    Ok(describe(
        &grid,
        [ram.s16(d + STAIRS)?, ram.s16(d + STAIRS + 2)?],
    ))
}

fn lock(r: &Mutex<Value>) -> std::sync::MutexGuard<'_, Value> {
    r.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `int(x, 0)` over a comma list.
fn ints(s: &str) -> std::result::Result<Vec<Option<u32>>, std::num::ParseIntError> {
    let v: Vec<Option<u32>> = s
        .split(',')
        .filter(|x| !x.is_empty())
        .map(
            |x| match x.strip_prefix("0x").or_else(|| x.strip_prefix("0X")) {
                Some(h) => u32::from_str_radix(h, 16).map(Some),
                None => x.parse().map(Some),
            },
        )
        .collect::<std::result::Result<_, _>>()?;
    Ok(if v.is_empty() { vec![None] } else { v })
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let usage = "usage: floor_oracle ROM OUT.jsonl [--seeds S,...] [--globals G,...] [--layouts L,...] \
                 [--boot-inputs FILE] [--max-boot-frames N] [--state STATE] [--firmware FW]";
    let (mut seeds, mut globals, mut layouts) = (vec![None], vec![None], vec![None]);
    let mut boot_inputs = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../verification/v7-trace/boot_to_dungeon.txt"
    )
    .to_owned();
    let (mut max_boot_frames, mut state) = (30000u32, None);
    let mut pos = Vec::new();
    let mut it = args.into_iter().skip(1);
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or(usage);
        match a.as_str() {
            "--seeds" => seeds = ints(&val()?)?,
            "--globals" => globals = ints(&val()?)?,
            "--layouts" => layouts = ints(&val()?)?,
            "--boot-inputs" => boot_inputs = val()?,
            "--max-boot-frames" => max_boot_frames = val()?.parse()?,
            "--state" => state = Some(val()?),
            _ => pos.push(a),
        }
    }
    let [rom, out_path] = pos.as_slice() else {
        return Err(usage.into());
    };

    let emu = Emu::launch(rom, &opts)?;
    let ram = emu.ram();
    if let Some(state) = &state {
        emu.load_state(std::fs::canonicalize(state)?)?;
    } else {
        let boot = parse_inputs(&boot_inputs)?;
        let mut reached = false;
        for f in 0..max_boot_frames {
            if let Some(&mask) = boot.get(&f) {
                emu.keypad_update(mask)?;
            }
            emu.cycle()?;
            if f % 10 == 0 && ram.u32(G_DUNGEON)? != 0 {
                reached = true;
                break;
            }
        }
        if !reached {
            return Err("no dungeon reached; check the ROM and the boot inputs".into());
        }
    }
    let start = emu.save_state_bytes()?;

    let a_key = keymask(keys::A);
    let mut rows: Vec<Value> = Vec::new();
    for &seed in &seeds {
        for &glob in &globals {
            for &lay in &layouts {
                emu.load_state_bytes(&start)?;
                let row = Arc::new(Mutex::new(json!({"seed": seed, "global": glob})));
                let r = Arc::clone(&row);
                let h1 = emu.register_exec(GENERATE_FLOOR, move |ram, _| {
                    if let Some(seed) = seed {
                        ram.write_u32(G_DUNGEON_RNG, seed)?;
                    }
                    if let Some(glob) = glob {
                        ram.write_u32(S_PRNG, glob)?;
                    }
                    let props = ram.u32(G_DUNGEON)? + PROPS;
                    if let Some(lay) = lay {
                        ram.poke_u8(props, lay as u8)?;
                    }
                    let mut row = lock(&r);
                    row["layout"] = json!(ram.u8(props)?);
                    row["rngAtGenerate"] = json!(ram.u32(G_DUNGEON_RNG)?);
                    Ok(())
                })?;
                let r = Arc::clone(&row);
                let h2 = emu.register_exec(GENERATE_FLOOR_END, move |ram, _| {
                    let mut row = lock(&r);
                    let Some(at) = row.get("rngAtGenerate").and_then(Value::as_u64) else {
                        return Ok(());
                    };
                    if row.get("generateEnd").is_some() {
                        return Ok(());
                    }
                    let mut end = grid_and_stairs(ram)?;
                    end["rngSteps"] = json!(steps_to(at as u32, ram.u32(G_DUNGEON_RNG)?));
                    row["generateEnd"] = end;
                    Ok(())
                })?;
                let r = Arc::clone(&row);
                let h3 = emu.register_exec(TRIGGER, move |ram, _| {
                    let mut row = lock(&r);
                    let Some(at) = row.get("rngAtGenerate").and_then(Value::as_u64) else {
                        return Ok(());
                    };
                    if row.get("layoutSha256").is_some() {
                        return Ok(());
                    }
                    let Value::Object(d) = grid_and_stairs(ram)? else {
                        return Ok(());
                    };
                    if let Some(o) = row.as_object_mut() {
                        o.extend(d);
                    }
                    row["rngSteps"] = json!(steps_to(at as u32, ram.u32(G_DUNGEON_RNG)?));
                    Ok(())
                })?;
                for f in 0..3000 {
                    emu.keypad_update(if f % 30 < 4 { a_key } else { 0 })?;
                    emu.cycle()?;
                    if lock(&row).get("layoutSha256").is_some() {
                        break;
                    }
                }
                for h in [h1, h2, h3] {
                    emu.block_on(emu.session().remove_hook(h))?;
                }
                rows.push(lock(&row).clone());
            }
        }
    }

    let mut out = File::create(out_path)?;
    for row in &rows {
        writeln!(out, "{row}")?;
    }
    let mut by_seed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in &rows {
        by_seed
            .entry(format!(
                "{}/{}",
                row["seed"],
                row.get("layout").unwrap_or(&Value::Null)
            ))
            .or_default()
            .insert(
                row.get("layoutSha256")
                    .map(Value::to_string)
                    .unwrap_or_default(),
            );
    }
    let distinct: BTreeSet<String> = rows
        .iter()
        .map(|r| {
            r.get("layoutSha256")
                .map(Value::to_string)
                .unwrap_or_default()
        })
        .collect();
    eprintln!(
        "{}",
        json!({
            "cases": rows.len(),
            "layoutIndependentOfGlobalRng": by_seed.values().all(|v| v.len() == 1),
            "distinctLayouts": distinct.len(),
        })
    );
    Ok(())
}
