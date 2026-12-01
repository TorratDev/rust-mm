//! Capture CalcDamage hits on retail Blue (#185), port of `verification/v7-trace/combat_hits.py`
//! to dust (#664).
//!
//! Boots the ROM and plays boot_to_dungeon.txt (or loads `--state`, a dust state made at the
//! first dungeon frame), then plays the turn inputs on the first floor. An entry hook on
//! CalcDamage (ov_0001::0217BD94) records the arguments, the attacker and target info structs
//! (entity+0x70), gDungeonRngState and the return address. Return hooks at the four call sites
//! record the dmg_struct and the gDungeon working values. One JSON line per hit goes to
//! OUT/hits.jsonl. With a leader flag set (--focus, --flinch, --paralysis), each leader entry to
//! the move gate (02172ADC) and to the attack it calls (0215B384) goes to OUT/gate.jsonl with the
//! flinch and paralysis bytes (#624). Each change of the leader's entity, position, HP bytes
//! +0x0E..+0x13 or paralysis bytes goes to OUT/watch.jsonl. Every call to the Attack / Sp. Atk
//! lowerer (02189534) goes to OUT/gate.jsonl as fn 'lower'. At the first hit the lookup tables
//! are read from RAM into OUT/tables.json (overlay 1 is resident there during a dungeon).
//!
//! Nothing from the ROM is written into the repository: OUT must be outside it.
//!
//! Usage: `combat_hits ROM OUT [--frames N] [--inputs FILE] [--paralysis] [--flinch]
//! [--focus none|on|off] [--firmware FW] [--state STATE]`

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, G_DUNGEON, LaunchOptions, Ram, Result, SessionOptions, parse_inputs};
use serde_json::{Map, Value, json};

const HERE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../verification/v7-trace");
const CALC_DAMAGE: u32 = 0x0217_BD94;
/// Literal holding &gDungeon, as CalcDamage loads it.
const GDUNGEON_PTR: u32 = 0x0217_C79C;
/// gDungeonRngState.
const RNG_STATE: u32 = 0x021B_3F58;
/// Flinch / paralysis gate (#624); void, the refusal is the branch it takes.
const MOVE_GATE: u32 = 0x0217_2ADC;
/// Lowers the target's Attack (stat 0) or Sp. Atk stage.
const LOWER_OFFENSE: u32 = 0x0218_9534;
/// The attack call the gate makes only when not refused.
const GATE_ATTACK: u32 = 0x0215_B384;
/// BL sites, from the x-ref.
const RET_SITES: [u32; 4] = [0x0215_67C8, 0x0216_1B50, 0x0216_1D5C, 0x0215_672C];
const INFO_LEN: u32 = 0x140;
/// damageCalcWorkingValues.
const GD_LO: u32 = 0x134;
const GD_HI: u32 = 0x16C;
/// Lookup tables in overlay 1: type chart 18x18 s16, effectiveness 4x4 s32, stat stages 21 x s24.8.
const TABLES: [(&str, u32, u32); 5] = [
    ("typeChart", 0x021A_AEE8, 18 * 18 * 2),
    ("effectiveness", 0x021A_A588, 4 * 4 * 4),
    ("atkStageMul", 0x021A_A660, 21 * 4),
    ("defStageMul", 0x021A_A6B4, 21 * 4),
    ("physicalByType", 0x0209_1E78, 18), // 1 = physical; the table the pointer at 0x02008C70 holds
];

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

type Out = Arc<Mutex<BufWriter<File>>>;

fn line(out: &Out, v: &Value) -> Result<()> {
    let mut o = out.lock().unwrap_or_else(PoisonError::into_inner);
    writeln!(o, "{v}")?;
    o.flush()?;
    Ok(())
}

#[derive(Default)]
struct St {
    frame: u32,
    pending: Option<Map<String, Value>>,
    tables_done: bool,
    entry: u64,
    hit: u64,
    leader: u32,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("combat_hits: {e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut pos = Vec::new();
    let (mut frames, mut inputs, mut firmware, mut state) =
        (9000u32, format!("{HERE}/combat_inputs.txt"), None, None);
    let (mut paralysis, mut flinch, mut focus) = (false, false, "none".to_owned());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--frames" => frames = val()?.parse()?,
            "--inputs" => inputs = val()?,
            "--firmware" => firmware = Some(val()?.into()),
            "--state" => state = Some(val()?),
            "--paralysis" => paralysis = true,
            "--flinch" => flinch = true,
            "--focus" => focus = val()?,
            _ => pos.push(a),
        }
    }
    let [rom, out_dir] = pos.as_slice() else {
        return Err("usage: combat_hits ROM OUT [--frames N] [--inputs FILE] [--paralysis] [--flinch] [--focus none|on|off] [--firmware FW] [--state STATE]".into());
    };
    if !["none", "on", "off"].contains(&focus.as_str()) {
        return Err(format!("bad --focus {focus}").into());
    }
    let out_dir = Path::new(out_dir);
    std::fs::create_dir_all(out_dir)?;
    let create = |name: &str| -> std::io::Result<Out> {
        Ok(Arc::new(Mutex::new(BufWriter::new(File::create(
            out_dir.join(name),
        )?))))
    };
    let opts = LaunchOptions {
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
        ..Default::default()
    };
    let emu = Emu::launch(rom, &opts)?;
    let ram = emu.ram();
    let st = Arc::new(Mutex::new(St::default()));
    let out = create("hits.jsonl")?;
    let gate_out = create("gate.jsonl")?;
    let tables_path = out_dir.join("tables.json");

    let hook_all = |emu: &Emu| -> Result<()> {
        let (s, g) = (Arc::clone(&st), Arc::clone(&gate_out));
        // every call, any entity: who lowers whose Attack or Sp. Atk (#624)
        emu.register_exec(LOWER_OFFENSE, move |ram, hit| {
            let r = &hit.regs.gprs;
            let t = ram.u32(r[1] + 0x70)?;
            let frame = lock(&s).frame;
            line(&g, &json!({"frame": frame, "fn": "lower", "lr": r[14], "user": r[0],
                "target": r[1], "stat": r[2], "amount": r[3], "t_1c": hex(&ram.bytes(t + 0x1C, 4)?)}))
        })?;
        for (addr, name) in [(MOVE_GATE, "gate"), (GATE_ATTACK, "attack")] {
            let (s, g) = (Arc::clone(&st), Arc::clone(&gate_out));
            emu.register_exec(addr, move |ram, hit| {
                let r = &hit.regs.gprs;
                let (frame, leader) = {
                    let s = lock(&s);
                    (s.frame, s.leader)
                };
                if leader != 0 && r[0] == leader {
                    let info = ram.u32(leader + 0x70)?;
                    line(
                        &g,
                        &json!({"frame": frame, "fn": name, "lr": r[14],
                        "ac": ram.u8(info + 0xAC)?, "ad": ram.u8(info + 0xAD)?,
                        "9b": ram.u8(info + 0x9B)?, "9c": ram.u8(info + 0x9C)?}),
                    )?;
                }
                Ok(())
            })?;
        }
        let s = Arc::clone(&st);
        let tables_path = tables_path.clone();
        emu.register_exec(CALC_DAMAGE, move |ram: &Ram, hit| -> Result<()> {
            let r = &hit.regs.gprs;
            let sp = r[13];
            let (attacker, target) = (r[0], r[1]);
            let a_info = ram.u32(attacker + 0x70)?;
            let t_info = ram.u32(target + 0x70)?;
            let mut s = lock(&s);
            let rec = json!({
                "frame": s.frame,
                "lr": r[14],
                "attacker": attacker,
                "target": target,
                "moveType": r[2] & 0xFF,
                "movePower": r[3],
                "critChance": ram.u32(sp)?,
                "dmgStruct": ram.u32(sp + 4)?,
                "arg8": ram.u32(sp + 8)?,
                "moveId": ram.u16(sp + 0xC)?,
                "arg10": ram.u8(sp + 0x10)?,
                "rng_before": hex(&ram.bytes(RNG_STATE, 4)?),
                "a_info": hex(&ram.bytes(a_info, INFO_LEN)?),
                "t_info": hex(&ram.bytes(t_info, INFO_LEN)?),
            });
            s.pending = rec.as_object().cloned();
            s.entry += 1;
            if !s.tables_done {
                s.tables_done = true;
                let mut tables = Map::new();
                for (name, addr, n) in TABLES {
                    tables.insert(name.into(), hex(&ram.bytes(addr, n)?).into());
                }
                // the literal itself is the odds (#624)
                tables.insert("focusOdds_0217C7C8".into(), ram.u32(0x0217_C7C8)?.into());
                // literal points at the 48.16 crit factor
                let crit = ram.u32(0x0217_C7F4)?;
                tables.insert("critMul_0217C7F4".into(), hex(&ram.bytes(crit, 8)?).into());
                std::fs::write(&tables_path, Value::Object(tables).to_string())?;
            }
            Ok(())
        })?;
        for site in RET_SITES {
            let site = site + 4;
            let (s, o) = (Arc::clone(&st), Arc::clone(&out));
            emu.register_exec(site, move |ram, _| {
                let mut s = lock(&s);
                if s.pending.as_ref().and_then(|p| p["lr"].as_u64()) != Some(u64::from(site)) {
                    return Ok(());
                }
                let mut rec = s.pending.take().unwrap_or_default();
                let gd = ram.u32(ram.u32(GDUNGEON_PTR)?)?;
                rec.insert("site".into(), format!("{site:#x}").into());
                rec.insert("rng_after".into(), hex(&ram.bytes(RNG_STATE, 4)?).into());
                let dmg = rec
                    .remove("dmgStruct")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                rec.insert("dmg_struct".into(), hex(&ram.bytes(dmg, 16)?).into());
                rec.insert(
                    "gDungeon_0x134_0x16C".into(),
                    hex(&ram.bytes(gd + GD_LO, GD_HI - GD_LO)?).into(),
                );
                line(&o, &Value::Object(rec))?;
                s.hit += 1;
                Ok(())
            })?;
        }
        Ok(())
    };

    if let Some(state) = &state {
        emu.load_state(state)?;
        hook_all(&emu)?; // after the load: dust drops overlay hooks across a load
        println!("dungeon state {state}");
    } else {
        hook_all(&emu)?;
        // Boot until the dungeon struct exists, the same as retail_trace.py.
        let boot = parse_inputs(format!("{HERE}/boot_to_dungeon.txt"))?;
        let start = std::time::Instant::now();
        let mut reached = false;
        for f in 0..30000 {
            if let Some(&m) = boot.get(&f) {
                emu.keypad_update(m)?;
            }
            emu.cycle()?;
            if f % 10 == 0 && ram.u32(G_DUNGEON)? != 0 {
                println!("dungeon frame {f} ({:.1}s)", start.elapsed().as_secs_f64());
                reached = true;
                break;
            }
        }
        if !reached {
            return Err("no dungeon reached".into());
        }
    }

    let flags = focus != "none" || flinch || paralysis;
    if flags {
        // let the team fill in after the dungeon struct appears (as status_probe does)
        for _ in 0..120 {
            emu.cycle()?;
        }
        let gd = ram.u32(G_DUNGEON)?;
        let leader_info = ram.u32(ram.u32(gd + 0x11314)? + 0x70)?;
        if leader_info < 0x0200_0000 {
            return Err(format!("leader info pointer not valid yet: {leader_info:#x}").into());
        }
        if focus != "none" {
            let v = if focus == "on" { 4 } else { 0 };
            ram.write_u8(leader_info + 0xC4, v)?;
            ram.write_u8(leader_info + 0xC5, v)?;
            println!("leader info {leader_info:#x} +0xC4 set to {v}");
        }
        if paralysis {
            ram.write_u8(leader_info + 0x9B, 4)?;
            ram.write_u8(leader_info + 0x9C, 9)?;
            println!("leader info {leader_info:#x} +0x9B set to 4");
        }
        if flinch {
            ram.write_u8(leader_info + 0xAC, 1)?;
            ram.write_u8(leader_info + 0xAD, 9)?; // long window: the first attack comes near frame 1530
            println!("leader info {leader_info:#x} +0xAC set to 1");
        }
    }
    let gd = ram.u32(G_DUNGEON)?;
    let leader = if flags { ram.u32(gd + 0x11314)? } else { 0 };
    lock(&st).leader = leader;

    let turns = parse_inputs(&inputs)?;
    let mut watch_out = BufWriter::new(File::create(out_dir.join("watch.jsonl"))?);
    let mut last = None;
    for f in 0..frames {
        lock(&st).frame = f;
        if let Some(&m) = turns.get(&f) {
            emu.keypad_update(m)?;
        }
        emu.cycle()?;
        if leader != 0 {
            let ent = ram.u32(ram.u32(G_DUNGEON)? + 0x11314)?;
            let info = if ent >= 0x0200_0000 {
                ram.u32(ent + 0x70)?
            } else {
                0
            };
            let st = if info != 0 {
                json!({"ent": ent, "pos": hex(&ram.bytes(ent + 4, 4)?),
                    "hp_0e_14": hex(&ram.bytes(info + 0x0E, 6)?),
                    "9b": ram.u8(info + 0x9B)?, "9c": ram.u8(info + 0x9C)?})
            } else {
                json!({"ent": ent, "pos": "", "hp_0e_14": "", "9b": -1, "9c": -1})
            };
            if last.as_ref() != Some(&st) {
                let mut row = st.as_object().cloned().unwrap_or_default();
                row.insert("frame".into(), f.into());
                writeln!(watch_out, "{}", Value::Object(row))?;
                last = Some(st);
            }
        }
    }
    watch_out.flush()?;
    let s = lock(&st);
    println!("{frames} turn frames: {} entries, {} hits", s.entry, s.hit);
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
