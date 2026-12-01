//! Stage-by-stage floor-generation oracle on the supported Blue dump (#48). Port of
//! `verification/v7-trace/floor_stages.py` on dust (#663).
//!
//! Gets to the first dungeon floor (a dust state with --state, else BOOT_INPUTS replayed by
//! frame) and records, at the entry of every floor-generation step (GenerateFloor, its layout
//! generators, the 13 steps of GenerateStandardFloor, the spawn steps, the end of the floor),
//! at GenerateFloor's return and at the first turn, the dungeon RNG state, the arguments
//! r0-r3, the first two stack words, and the number of dungeon RNG steps since the previous
//! entry. The --force-* options are described in the Python probe.
//!
//! Usage: floor_stages ROM OUT.jsonl [--seed S] [--force-chance 8=P,9=P,10=P] [--maze-gate]
//!                     [--force-structures N] [--force-secondary N]
//!                     [--force-spawn ITEMS,BURIED,TRAPS[,TRAPFLAG]] [--force-enemies N]
//!                     [--force-unreachable] [--force-shop-chances C1,...,C9]
//!                     [--boot-inputs FILE] [--max-boot-frames N] [--state STATE] [--firmware FW]
//! Output: one JSON line per checkpoint; only states, counts and arguments.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{
    Emu, G_DUNGEON, G_DUNGEON_RNG, LcgClock, Ram, Result, TRIGGER, keymask, keys, parse_inputs,
    poke::{Poke, take_firmware},
};
use serde_json::{Value, json};

const STEPS: [(u32, &str); 36] = [
    (0x0215_1E7C, "GenerateFloor"),
    (0x0214_BDBC, "ResetFloor"),
    (0x0215_0958, "ProcessFixedRoom"),
    (0x0215_1BF4, "GenerateStandardFloor"),
    (0x0214_FEB0, "std1_GridBounds"),
    (0x0214_FD7C, "std2_InitGrid"),
    (0x0214_FB4C, "std3"),
    (0x0214_F7A8, "std4"),
    (0x0214_F6A0, "std5"),
    (0x0214_E824, "std6"),
    (0x0214_DB54, "std7"),
    (0x0214_CF2C, "std8"),
    (0x0214_D448, "std9"),
    (0x0214_D190, "std10"),
    (0x0214_FF30, "std11"),
    (0x0214_E3DC, "std12"),
    (0x0214_F6F0, "std13"),
    (0x0215_06B0, "GenerateOneRoomMonsterHouseFloor"),
    (0x0215_174C, "GenerateOuterRingFloor"),
    (0x0215_12B4, "GenerateCrossroadsFloor"),
    (0x0215_04F4, "GenerateTwoRoomsWithMonsterHouseFloor"),
    (0x0215_1160, "GenerateLineFloor"),
    (0x0215_0FC0, "GenerateCrossFloor"),
    (0x0215_0DFC, "GenerateBeetleFloor"),
    (0x0215_0A10, "GenerateOuterRoomsFloor"),
    (0x0214_9A70, "ResetInnerBoundaryTileRows"),
    (0x0214_C0E0, "EnsureImpassableTilesAreWalls"),
    (0x0214_D900, "FinalizeJunctions"),
    (0x0214_AAF8, "GenerateSecondaryTerrainFormations"),
    (0x0214_B650, "SpawnNonEnemies"),
    (0x0214_B338, "SpawnEnemies"),
    (0x0214_C1A8, "ResolveInvalidSpawns"),
    (0x0214_A760, "StairsAlwaysReachable"),
    (0x0214_9AF8, "FinishShop"),
    // After CloseFile, GenerateFloor's last call.
    (0x0215_25B4, "GenerateFloorEnd"),
    (TRIGGER, "FirstTurn"),
];

/// The probe's --force-* options.
#[derive(Default)]
struct Force {
    seed: Option<u32>,
    chance: BTreeMap<u32, u32>,
    maze_gate: bool,
    structures: Option<u32>,
    secondary: Option<u8>,
    spawn: Vec<u8>,
    enemies: Option<u8>,
    shop_chances: Vec<u16>,
    unreachable: bool,
}

/// FNV-1a 64 over the given bytes of each of the 56 x 32 tiles, row by row.
fn tiles_fnv(ram: &Ram, offsets: &[usize]) -> Result<String> {
    let base = ram.u32(G_DUNGEON)? + 0x34B8;
    let grid = ram.bytes(base, 32 * 0x460)?;
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for t in grid.chunks(0x14) {
        for &o in offsets {
            h = (h ^ u64::from(t[o])).wrapping_mul(0x100_0000_01B3);
        }
    }
    Ok(format!("{h:016x}"))
}

/// terrainFlags (u16 LE) and room (u8). Same hash as floor::tiles_fnv1a in Rust.
fn tiles_fnv1a(ram: &Ram) -> Result<String> {
    tiles_fnv(ram, &[0, 1, 5])
}

/// The two bytes of the spawn markers (+2).
fn spawn_fnv1a(ram: &Ram) -> Result<String> {
    tiles_fnv(ram, &[2, 3])
}

fn pair(ram: &Ram, a: u32) -> Result<[i16; 2]> {
    Ok([ram.s16(a)?, ram.s16(a + 2)?])
}

fn rect(ram: &Ram, a: u32) -> Result<[i32; 4]> {
    let w = |o: u32| ram.u32(a + o).map(|v| v as i32);
    Ok([w(0)?, w(4)?, w(8)?, w(12)?])
}

/// One checkpoint's entry; `None` when the hook must not log.
fn entry(
    ram: &Ram,
    regs: &[u32],
    name: &str,
    force: &Force,
    log: &[Value],
) -> Result<Option<Value>> {
    if name == "GenerateFloor"
        && let Some(seed) = force.seed
    {
        ram.write_u32(G_DUNGEON_RNG, seed)?;
    }
    if name == "FirstTurn" && !log.iter().any(|e| e["step"] == "GenerateFloor") {
        return Ok(None);
    }
    let sp = regs[13];
    let mut e = json!({"step": name, "rng": ram.u32(G_DUNGEON_RNG)?,
        // py-desmume reads registers signed.
        "args": [regs[0] as i32, regs[1] as i32, regs[2] as i32, regs[3] as i32],
        "stackArgs": [ram.u32(sp)?, ram.u32(sp + 4)?]});
    let step_no = name.strip_prefix("std").and_then(|n| n.parse::<u32>().ok());
    if let Some(&chance) = step_no.and_then(|n| force.chance.get(&n)) {
        ram.set_reg(3, chance)?;
        e["args"][3] = json!(chance);
    }
    if name == "std12"
        && let Some(n) = force.structures
    {
        let (grid, gx, gy) = (regs[0], regs[1], regs[2]);
        for x in 0..gx {
            for y in 0..gy {
                let cell = grid + x * 0x1C2 + y * 0x1E;
                ram.poke_u8(cell + 0x1C, u8::from((x + y) % 3 == 0))?;
                ram.poke_u8(cell + 0x1D, 1)?;
            }
        }
        ram.write_u32(0x021B_45C0, n)?;
    }
    if name == "GenerateSecondaryTerrainFormations"
        && let Some(n) = force.secondary
    {
        let props = regs[1];
        ram.poke_u8(props + 0xD, ram.u8(props + 0xD)? | 1)?;
        ram.poke_u8(props + 0x15, n)?;
    }
    if name == "SpawnNonEnemies" {
        let (props, dun) = (regs[0], ram.u32(G_DUNGEON)?);
        for (off, &v) in [0xF, 0x14, 0x10].iter().zip(&force.spawn) {
            ram.poke_u8(props + off, v)?;
        }
        if let Some(&flag) = force.spawn.get(3) {
            ram.poke_u8(dun + 0x64D, flag)?;
        }
        e["spawn"] = json!({
            "itemless": regs[1] & 0xFF,
            "items": ram.u8(props + 0xF)?,
            "traps": ram.u8(props + 0x10)?,
            "buried": ram.u8(props + 0x14)?,
            "trapFlag": ram.u8(dun + 0x64D)?,
            "houseLimit": ram.s16(0x021A_A194)?,
        });
    }
    if name == "SpawnEnemies" {
        let (props, dun) = (regs[0], ram.u32(G_DUNGEON)?);
        if let Some(n) = force.enemies.filter(|&n| n != 0) {
            ram.poke_u8(props + 6, n)?;
        }
        e["enemies"] = json!({
            "itemless": regs[1] & 0xFF,
            "density": ram.u8(props + 6)?,
            "hasHouse": ram.u8(dun + 0x34A8)?,
            "extra": ram.s16(dun + 0x678)?,
            "houseLimit": ram.s16(0x021A_A088)?,
        });
        e["spawned"] = json!({
            "spawnFnv1a": spawn_fnv1a(ram)?,
            "tilesFnv1a": tiles_fnv1a(ram)?,
            "pairA": pair(ram, dun + 0xC0B8)?,
            "pairB": pair(ram, dun + 0xC0BC)?,
            "stairsRoom": ram.u8(0x021B_4598)?,
            "houseRoom": ram.u8(dun + 0x34AC)?,
        });
    }
    if matches!(
        name,
        "ResolveInvalidSpawns" | "StairsAlwaysReachable" | "GenerateFloorEnd"
    ) {
        e["placed"] = json!({"spawnFnv1a": spawn_fnv1a(ram)?, "tilesFnv1a": tiles_fnv1a(ram)?});
    }
    if name == "FinishShop" {
        let props = regs[0];
        let kind = ram.u8(props + 0x18)?;
        let table = 0x021A_AA38 + u32::from(kind) * 0x12;
        for (i, &v) in (0u32..).zip(&force.shop_chances) {
            ram.poke_u16(table + 2 * i, v)?;
        }
        e["shop"] = json!({
            "rect": rect(ram, 0x021B_45CC)?,
            "kind": kind,
            "tilesFnv1a": tiles_fnv1a(ram)?,
            "spawnFnv1a": spawn_fnv1a(ram)?,
        });
    }
    if name == "GenerateFloorEnd" {
        let dun = ram.u32(G_DUNGEON)?;
        e["end"] = json!({
            "pairA": pair(ram, dun + 0xC0B8)?,
            "pairB": pair(ram, dun + 0xC0BC)?,
            "rect": rect(ram, 0x021B_45CC)?,
            "flag34AA": ram.u8(dun + 0x34AA)?,
        });
    }
    if name == "std8" && force.maze_gate {
        ram.poke_u16(ram.u32(G_DUNGEON)? + 0x34B6, 0xFFFF)?;
    }
    if matches!(
        name,
        "std7"
            | "std8"
            | "std9"
            | "std10"
            | "std11"
            | "std12"
            | "std13"
            | "ResetInnerBoundaryTileRows"
            | "EnsureImpassableTilesAreWalls"
            | "FinalizeJunctions"
            | "GenerateSecondaryTerrainFormations"
            | "SpawnNonEnemies"
    ) {
        e["tilesFnv1a"] = json!(tiles_fnv1a(ram)?);
    }
    if matches!(name, "std8" | "std9" | "std10" | "std11") {
        let dun = ram.u32(G_DUNGEON)?;
        let flags = [0x021B_4590, 0x021B_4594, 0x021B_458C]
            .iter()
            .map(|&a| ram.u8(a))
            .collect::<Result<Vec<_>>>()?;
        e["state"] = json!({
            "attempt34B6": ram.s16(dun + 0x34B6)?,
            "flags": flags,
            "pair": [ram.u16(0x021B_45C8)?, ram.u16(0x021B_45CA)?],
            "rect": rect(ram, 0x021B_45CC)?,
            "houseRoom": ram.u8(dun + 0x34AC)?,
            "bounds": rect(ram, dun + 0xC0E0)?,
        });
    }
    Ok(Some(e))
}

fn lock(s: &Mutex<(Vec<Value>, bool)>) -> std::sync::MutexGuard<'_, (Vec<Value>, bool)> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

fn int0(s: &str) -> std::result::Result<u32, std::num::ParseIntError> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => s.parse(),
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let usage = "usage: floor_stages ROM OUT.jsonl [--seed S] [--force-chance 8=P,...] [--maze-gate] \
                 [--force-structures N] [--force-secondary N] [--force-spawn I,B,T[,F]] \
                 [--force-enemies N] [--force-unreachable] [--force-shop-chances C1,...,C9] \
                 [--boot-inputs FILE] [--max-boot-frames N] [--state STATE] [--firmware FW]";
    let mut force = Force::default();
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
        let list = |s: String| -> Vec<String> {
            s.split(',')
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect()
        };
        match a.as_str() {
            "--seed" => force.seed = Some(int0(&val()?)?),
            "--force-chance" => {
                for kv in list(val()?) {
                    let (k, v) = kv.split_once('=').ok_or(usage)?;
                    force.chance.insert(k.parse()?, v.parse()?);
                }
            }
            "--maze-gate" => force.maze_gate = true,
            "--force-structures" => force.structures = Some(val()?.parse()?),
            "--force-secondary" => force.secondary = Some(val()?.parse()?),
            "--force-spawn" => {
                force.spawn = list(val()?)
                    .iter()
                    .map(|v| v.parse())
                    .collect::<std::result::Result<_, _>>()?;
            }
            "--force-enemies" => force.enemies = Some(val()?.parse()?),
            "--force-shop-chances" => {
                force.shop_chances = list(val()?)
                    .iter()
                    .map(|v| v.parse())
                    .collect::<std::result::Result<_, _>>()?;
            }
            "--force-unreachable" => force.unreachable = true,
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

    // (log, done)
    let shared = Arc::new(Mutex::new((Vec::<Value>::new(), false)));
    let force = Arc::new(force);
    for (addr, name) in STEPS {
        let (s, force) = (Arc::clone(&shared), Arc::clone(&force));
        emu.register_exec(addr, move |ram, hit| {
            let mut s = lock(&s);
            if s.1 {
                return Ok(());
            }
            if let Some(e) = entry(ram, &hit.regs.gprs, name, &force, &s.0)? {
                if name == "FirstTurn" {
                    s.1 = true;
                }
                s.0.push(e);
            }
            Ok(())
        })?;
    }
    if force.unreachable {
        // The stairs check's `cmp r0, #0` right after the StairsAlwaysReachable call.
        emu.register_exec(0x0215_24A8, |ram, _| ram.set_reg(0, 0))?;
    }
    let a_key = keymask(keys::A);
    for f in 0..3000 {
        emu.keypad_update(if f % 30 < 4 { a_key } else { 0 })?;
        emu.cycle()?;
        if lock(&shared).1 {
            break;
        }
    }

    let s = lock(&shared);
    let mut out = File::create(out_path)?;
    let (mut prev, mut total) = (None::<u32>, 0u64);
    for e in &s.0 {
        let mut e = e.clone();
        let rng = e["rng"].as_u64().unwrap_or_default() as u32;
        let steps = prev.and_then(|p| LcgClock::new(p).advance_to(rng, 200_000));
        total += steps.unwrap_or(0);
        e["stepsSincePrev"] = json!(steps);
        prev = Some(rng);
        writeln!(out, "{e}")?;
    }
    eprintln!("{}", json!({"checkpoints": s.0.len(), "totalSteps": total}));
    Ok(())
}
