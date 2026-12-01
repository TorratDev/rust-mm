//! Natural (unforced) recruit probe (#569, docs/re/progression/p3-recruiting.md P3), ported
//! from `verification/v7-trace/natural_recruit_probe.py` to dust (#665).
//!
//! Starts from a dust state taken in a dungeon (`rescue-trace-harness capture --make-state`;
//! DeSmuME `.dst` files do not load in dust), then plays the input file and logs the recruit
//! path as the game runs it. It forces nothing: no memory write, no gate, table or roll
//! override. Reads only.
//!
//! Hooks (ARM9, retail EUR dump). Entry hooks log r0..r2; return values come from a return hook
//! on the link register taken at entry. Gate hooks only log inside 0217F9B8 (in_recruit).
//!   0217F9B8 recruit entry (r0 recruiter, r1 target), return = result
//!   02006400 gate 1, recruitingEnabled for the dungeon id, return = byte
//!   0217F7EC gate 4, species gate; also "gate4:reads" on every call (species +0x12, +0x16,
//!            the owned byte of that area) and the return sites 0217FB40, 02172168, 0217F274
//!   020817E0 gate 5, adjacency helper;  02141C08 gate 7, reach
//!   021432E8 held-item search, logged for item id 0x2E, return = pointer
//!   0219D058 DungeonRandInt, logged only inside 0217F9B8 with cap 1000, return = roll
//!   020021B0 species recruit rate, return = rate (per mille)
//!   0217F388 join; inside it 021778F4 HandleFaint_Async, 02179990 spawn, 02153E80 prompt
//!
//! rate_total is rebuilt from its parts in the summary line (species rate, the held-item term at
//! 021AA1EC, the recruiter level term at 021AA96C + 2*level); success is rate_total > roll.
//! Refuses to run when recruitingEnabled is 0 in the state's dungeon, unless --allow-disabled
//! (negative control). `frame` counts from the state, as in the Python.
//!
//! Usage: natural_recruit_probe ROM STATE OUT.jsonl [--inputs FILE] [--frames N] [--allow-disabled]
//!                              [--firmware FW]
//! Keep ROM, STATE and OUT outside the repository.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::progression::Ctx;
use rescue_emu_probe::{
    Emu, G_DUNGEON, LaunchOptions, Result as EmuResult, SessionOptions, parse_inputs,
};
use serde_json::{Value, json};

const REC_TABLE: u32 = 0x0209281A;
const REC_STRIDE: u32 = 0x10;
const ID_OFS: u32 = 0x63C;
const FIXED_ROOM_OFS: u32 = 0x34B4;
const INFO_PTR_OFS: u32 = 0x70;
const INFO_LEVEL_OFS: u32 = 0x09;
const INFO_SPECIES_OFS: u32 = 0x02;
const HELD_ITEM_ID: u32 = 0x2E;
const HELD_ITEM_TERM: u32 = 0x021AA1EC;
const LEVEL_TABLE: u32 = 0x021AA96C;
const ROLL_CAP: u32 = 1000;
const RECRUIT: u32 = 0x0217F9B8;
const GATE_ENABLED: u32 = 0x02006400;
const GATE_SPECIES: u32 = 0x0217F7EC;
const GATE_ADJ: u32 = 0x020817E0;
const GATE_REACH: u32 = 0x02141C08;
const HELD_ITEM: u32 = 0x021432E8;
const ROLL: u32 = 0x0219D058;
const SPECIES_RATE: u32 = 0x020021B0;
const JOIN: u32 = 0x0217F388;
const FAINT: u32 = 0x021778F4;
const SPAWN: u32 = 0x02179990;
const PROMPT: u32 = 0x02153E80;
// Gate-4 friend-area reads (same chain as friend_areas_probe, p4-friend-areas.md P4)
const OWNED_PTR: u32 = 0x020DED04;
const SPECIES_FLAG_PTR: u32 = 0x020022A0;
const SPECIES_AREA_PTR: u32 = 0x020022F4;
const REC: u32 = 0x48;
const FRIEND: u32 = 0x12;
const AREA: u32 = 0x16;
const GATE_RET_SITES: [u32; 3] = [0x0217FB40, 0x02172168, 0x0217F274];

type OnRet = Box<dyn FnOnce(&Ctx, &mut St, u32) -> EmuResult<()> + Send>;

#[derive(Default)]
struct St {
    events: Vec<Value>,
    in_recruit: bool,
    in_join: bool,
    rate: Option<u32>,
    level_term: Option<i16>,
    item_held: Option<bool>,
    roll: Option<u32>,
    /// Return address -> stack of (name, on_return); one hook per address.
    pending: HashMap<u32, Vec<(String, Option<OnRet>)>>,
}

struct Shared {
    st: Mutex<St>,
    frame: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn dungeon_on(ctx: &Ctx) -> EmuResult<bool> {
    Ok(ctx.ram.u32(G_DUNGEON)? != 0)
}

fn log(ctx: &Ctx, sh: &Shared, st: &mut St, name: &str, kw: Value) -> EmuResult<()> {
    if dungeon_on(ctx)? {
        let mut e = json!({"hook": name, "frame": sh.frame.load(Relaxed)});
        if let (Some(e), Value::Object(kw)) = (e.as_object_mut(), kw) {
            e.extend(kw);
        }
        st.events.push(e);
    }
    Ok(())
}

fn want_return(
    ctx: &Ctx,
    sh: &Arc<Shared>,
    st: &mut St,
    lr: u32,
    name: String,
    on_ret: Option<OnRet>,
) -> EmuResult<()> {
    if let std::collections::hash_map::Entry::Vacant(v) = st.pending.entry(lr) {
        v.insert(Vec::new());
        let sh2 = Arc::clone(sh);
        ctx.hook(lr, move |ctx, hit| {
            let mut st = lock(&sh2.st);
            let Some((name, on_ret)) = st.pending.get_mut(&lr).and_then(Vec::pop) else {
                return Ok(());
            };
            let r = hit.regs.gprs[0];
            log(ctx, &sh2, &mut st, &format!("{name}:ret"), json!({"r0": r}))?;
            match on_ret {
                Some(f) => f(ctx, &mut st, r),
                None => Ok(()),
            }
        })?;
    }
    if let Some(q) = st.pending.get_mut(&lr) {
        q.push((name, on_ret));
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("natural_recruit_probe: {e}");
            ExitCode::from(2)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<(), String> {
    let usage = "usage: natural_recruit_probe ROM STATE OUT.jsonl [--inputs FILE] [--frames N] [--allow-disabled] [--firmware FW]";
    let v7 = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../verification/v7-trace");
    let (mut pos, mut firmware) = (Vec::new(), None);
    let (mut inputs, mut frames, mut allow_disabled) =
        (Some(v7.join("combat_attack_inputs.txt")), 3000u32, false);
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--inputs" => inputs = it.next().filter(|s| !s.is_empty()).map(PathBuf::from),
            "--frames" => frames = it.next().and_then(|v| v.parse().ok()).ok_or(usage)?,
            "--allow-disabled" => allow_disabled = true,
            "--firmware" => firmware = Some(PathBuf::from(it.next().ok_or(usage)?)),
            _ if arg.starts_with("--") => return Err(usage.into()),
            _ => pos.push(PathBuf::from(arg)),
        }
    }
    let [rom, state, out] = <[PathBuf; 3]>::try_from(pos).map_err(|_| usage)?;
    let e = |err: rescue_emu_probe::Error| err.to_string();
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(e)?;
    emu.load_state(&state)
        .map_err(|err| format!("could not load the state: {err}"))?;
    let ram = emu.ram();
    for _ in 0..3 {
        emu.cycle().map_err(e)?;
    }
    let d = ram.u32(G_DUNGEON).map_err(e)?;
    if d == 0 {
        return Err("no dungeon floor in this state".into());
    }
    let dungeon_id = ram.u8(d + ID_OFS).map_err(e)?;
    let enabled = ram
        .u8(REC_TABLE + u32::from(dungeon_id) * REC_STRIDE)
        .map_err(e)?;
    if enabled == 0 && !allow_disabled {
        return Err(format!(
            "recruitingEnabled is 0 in dungeon id {dungeon_id}: no natural recruit can happen here (use --allow-disabled for a negative control)"
        ));
    }

    let sh = Arc::new(Shared {
        st: Mutex::default(),
        frame: AtomicU64::new(0),
    });
    let hooks = emu.hooks();

    let s = Arc::clone(&sh);
    hooks
        .exec(RECRUIT, move |ctx, hit| {
            let mut st = lock(&s.st);
            if !dungeon_on(ctx)? || st.in_recruit {
                return Ok(());
            }
            let r = &hit.regs.gprs;
            let (rec, tgt) = (r[0], r[1]);
            let (info_r, info_t) = (ctx.ram.u32(rec + INFO_PTR_OFS)?, ctx.ram.u32(tgt + INFO_PTR_OFS)?);
            let lvl = ctx.ram.u8(info_r + INFO_LEVEL_OFS)?;
            st.in_recruit = true;
            st.rate = None;
            st.item_held = None;
            st.roll = None;
            st.level_term = Some(ctx.ram.s16(LEVEL_TABLE + 2 * u32::from(lvl))?);
            let kw = json!({"r0": rec, "r1": tgt, "species": ctx.ram.s16(info_t + INFO_SPECIES_OFS)?,
                "recruiter_level": lvl, "fixed_room": ctx.ram.s16(d + FIXED_ROOM_OFS)?,
                "x64D": ctx.ram.u8(d + 0x64D)?, "x64E": ctx.ram.u8(d + 0x64E)?,
                "x649": ctx.ram.u8(d + 0x649)?, "lr": format!("{:#x}", r[14] & !1)});
            log(ctx, &s, &mut st, &format!("{RECRUIT:08X}"), kw)?;
            let s2 = Arc::clone(&s);
            let on_ret: OnRet = Box::new(move |ctx, st, r| {
                let held = st.item_held;
                let item_term = if held == Some(true) { ctx.ram.s16(HELD_ITEM_TERM)? } else { 0 };
                let total = i64::from(st.rate.unwrap_or(0)) + i64::from(item_term) + i64::from(st.level_term.unwrap_or(0));
                let roll = st.roll;
                log(ctx, &s2, st, "RECRUIT:summary", json!({"result": r, "species_rate": st.rate,
                    "item_held": held, "item_term": item_term, "level_term": st.level_term,
                    "rate_total": total, "roll": roll,
                    "roll_passed": roll.is_some_and(|roll| total > i64::from(roll))}))?;
                st.in_recruit = false;
                Ok(())
            });
            want_return(ctx, &s, &mut st, r[14] & !1, format!("{RECRUIT:08X}"), Some(on_ret))
        })
        .map_err(e)?;

    let s = Arc::clone(&sh);
    hooks
        .exec(ROLL, move |ctx, hit| {
            let mut st = lock(&s.st);
            let r = &hit.regs.gprs;
            if st.in_recruit && r[0] == ROLL_CAP {
                let on_ret: OnRet = Box::new(|_, st, r| {
                    st.roll = Some(r);
                    Ok(())
                });
                want_return(
                    ctx,
                    &s,
                    &mut st,
                    r[14] & !1,
                    format!("{ROLL:08X}"),
                    Some(on_ret),
                )?;
                log(
                    ctx,
                    &s,
                    &mut st,
                    &format!("{ROLL:08X}"),
                    json!({"cap": r[0]}),
                )?;
            }
            Ok(())
        })
        .map_err(e)?;

    let s = Arc::clone(&sh);
    hooks
        .exec(JOIN, move |ctx, hit| {
            if !dungeon_on(ctx)? {
                return Ok(());
            }
            let mut st = lock(&s.st);
            st.in_join = true;
            let r = &hit.regs.gprs;
            let lr = r[14] & !1;
            log(
                ctx,
                &s,
                &mut st,
                &format!("{JOIN:08X}"),
                json!({"r0": r[0], "r1": r[1], "lr": format!("{lr:#x}")}),
            )?;
            let on_ret: OnRet = Box::new(|_, st, _| {
                st.in_join = false;
                Ok(())
            });
            want_return(ctx, &s, &mut st, lr, format!("{JOIN:08X}"), Some(on_ret))
        })
        .map_err(e)?;

    // (address, inside recruit, inside join, item filter, what the return sets)
    let gates: [(u32, bool, bool, bool, u8); 9] = [
        (GATE_ENABLED, true, false, false, 0),
        (GATE_SPECIES, true, false, false, 0),
        (GATE_ADJ, true, false, false, 0),
        (GATE_REACH, true, false, false, 0),
        (HELD_ITEM, true, false, true, 1),
        (SPECIES_RATE, true, false, false, 2),
        (FAINT, false, true, false, 0),
        (SPAWN, false, true, false, 0),
        (PROMPT, false, true, false, 0),
    ];
    for (addr, in_recruit, in_join, item, ret) in gates {
        let s = Arc::clone(&sh);
        hooks
            .exec(addr, move |ctx, hit| {
                if !dungeon_on(ctx)? {
                    return Ok(());
                }
                let mut st = lock(&s.st);
                let r = &hit.regs.gprs;
                let lr = r[14] & !1;
                if addr == GATE_SPECIES {
                    // P4 friend-area branch (#641): every gate-4 call, from any caller.
                    let sp = r[0] & 0xFFFF;
                    let sbase = ctx.ram.u32(ctx.ram.u32(SPECIES_FLAG_PTR)?)?;
                    let abase = ctx.ram.u32(ctx.ram.u32(SPECIES_AREA_PTR)?)?;
                    let plus12 = ctx.ram.u8(sbase + sp * REC + FRIEND)?;
                    let area = ctx.ram.u8(abase + sp * REC + AREA)?;
                    let owned = ctx.ram.u32(OWNED_PTR)?;
                    let owned_byte = if owned != 0 && area < 58 {
                        Some(ctx.ram.u8(owned + u32::from(area))?)
                    } else {
                        None
                    };
                    log(
                        ctx,
                        &s,
                        &mut st,
                        "gate4:reads",
                        json!({"species": sp, "plus12": plus12, "plus16": area,
                               "owned_byte": owned_byte, "lr": format!("{lr:#x}")}),
                    )?;
                }
                if (in_recruit && !st.in_recruit)
                    || (in_join && !st.in_join)
                    || (item && r[1] != HELD_ITEM_ID)
                {
                    return Ok(());
                }
                log(
                    ctx,
                    &s,
                    &mut st,
                    &format!("{addr:08X}"),
                    json!({"r0": r[0], "r1": r[1], "r2": r[2], "lr": format!("{lr:#x}")}),
                )?;
                let on_ret: Option<OnRet> = match ret {
                    1 => Some(Box::new(|_, st, r| {
                        st.item_held = Some(r != 0);
                        Ok(())
                    })),
                    2 => Some(Box::new(|_, st, r| {
                        st.rate = Some(r);
                        Ok(())
                    })),
                    _ => None,
                };
                want_return(ctx, &s, &mut st, lr, format!("{addr:08X}"), on_ret)
            })
            .map_err(e)?;
    }

    // P4 friend-area branch (#641): log the three known gate-4 return sites, while still
    // dispatching any pending `want_return` entries registered for the same address.
    for site in GATE_RET_SITES {
        lock(&sh.st).pending.entry(site).or_default();
        let s = Arc::clone(&sh);
        hooks
            .exec(site, move |ctx, hit| {
                let mut st = lock(&s.st);
                let r = hit.regs.gprs[0];
                log(
                    ctx,
                    &s,
                    &mut st,
                    &format!("gate4:{site:08X}"),
                    json!({"r0": r}),
                )?;
                if let Some((name, on_ret)) = st.pending.get_mut(&site).and_then(Vec::pop) {
                    log(ctx, &s, &mut st, &format!("{name}:ret"), json!({"r0": r}))?;
                    if let Some(f) = on_ret {
                        f(ctx, &mut st, r)?;
                    }
                }
                Ok(())
            })
            .map_err(e)?;
    }

    let turns = match &inputs {
        Some(p) => parse_inputs(p).map_err(|e| e.to_string())?,
        None => BTreeMap::new(),
    };
    for k in 0..frames {
        sh.frame.store(k.into(), Relaxed);
        if let Some(&mask) = turns.get(&k) {
            emu.keypad_update(mask).map_err(e)?;
        }
        emu.cycle().map_err(e)?;
    }
    emu.keypad_update(0).map_err(e)?;

    let header = json!({"dungeon_id": dungeon_id, "recruiting_enabled_nonzero": enabled != 0,
                        "frames": frames, "allow_disabled": allow_disabled});
    let st = lock(&sh.st);
    let mut o = std::fs::File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    writeln!(o, "{}", json!({"header": header})).map_err(|e| e.to_string())?;
    let mut counts = BTreeMap::<String, u32>::new();
    for ev in &st.events {
        writeln!(o, "{ev}").map_err(|e| e.to_string())?;
        *counts
            .entry(ev["hook"].as_str().unwrap_or("").to_owned())
            .or_default() += 1;
    }
    let summary = json!({"header": header, "event_counts": counts});
    println!(
        "{}",
        serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?
    );
    Ok(())
}
