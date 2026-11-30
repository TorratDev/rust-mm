//! Runtime hooks for the dungeon-evolution notes (#573, docs/re/progression/p6-evolution.md
//! P6.2), ported from `verification/v7-trace/evolution_probe.py` to dust (#665).
//!
//! FORCED run, not a natural one: with --force, info+0x11B is set to 1 on every team/wild
//! entity and gDungeon+0xD to 1 at the first floor, so 02183BB4 takes its evolution branch.
//! Boot: boot_to_dungeon.txt to the first floor (the LCG-synced boot of `rescue-trace-harness
//! capture`), 60 frames, then the savestate (made on the first run, loaded afterwards if
//! --savestate exists; a dust state). --state STATE starts from a boot-end dust state
//! (`capture --make-state`) and runs the 60 frames after it. Then combat_attack_inputs.txt for
//! --frames frames.
//!
//! Exec hooks (retail EUR dump):
//!   02183BB4  evolution pass entry (records gDungeon+0xD, +0x10 and each slot's species)
//!   02001738  candidate list;  0219D058  DungeonRandInt (r0 = candidate count)
//!   02183DE0  return of 021389A0 (--force-returns sets r0 = 1)
//!   02183DF8  return of 02178C04 inside 02183BB4 (--force-returns sets r0 = 1)
//!   02182900  apply (entry: r1 = entity; snapshots info species/target/HP/EXP/level)
//!   0218293C  return of 02178C04 inside apply (--force-returns sets r0 = 1)
//!   02182A74  common apply join; snapshots the same fields after apply
//!   02178C04  also reads gDungeon+0x158DC+species*4, its loaded-sprite pointer slot.
//!
//! `f` is dust's frame during the boot, then counts on from the boot end as in the Python.
//!
//! Usage: evolution_probe ROM OUT.json --firmware FW [--force] [--force-returns] [--frames N]
//!                        [--savestate PATH | --state PATH]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::progression::Ctx;
use rescue_emu_probe::{
    Emu, G_DUNGEON, Hit, LaunchOptions, Ram, Result as EmuResult, SessionOptions, parse_inputs,
};
use rescue_trace_harness::boot_sync::Watch;
use rescue_trace_harness::capture::synced_boot;
use serde_json::{Value, json};

const ENTITY_ARRAY: u32 = 0x11364;
const INFO_SPECIES: u32 = 2;
const INFO_TARGET: u32 = 0x4;
const INFO_LEVEL: u32 = 0x9;
const INFO_HP: u32 = 0xE;
const INFO_MAX_HP: u32 = 0x10;
const INFO_EXP_TOTAL: u32 = 0x18;
const INFO_FORCE: u32 = 0x11B;
const INFO_PENDING_EXP: u32 = 0x1C8;
const DUNGEON_FLAG: u32 = 0xD;
const DUNGEON_MODE: u32 = 0x10;
const SPRITE_POINTERS: u32 = 0x158DC;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn entities(ram: &Ram) -> EmuResult<Vec<(u32, u32, u32)>> {
    let d = ram.u32(G_DUNGEON)?;
    let mut out = Vec::new();
    for i in 0..20 {
        let e = ram.u32(d + ENTITY_ARRAY + i * 4)?;
        if e != 0 {
            out.push((i, e, ram.u32(e + 0x70)?));
        }
    }
    Ok(out)
}

fn apply_snapshot(ram: &Ram, inf: u32) -> EmuResult<Value> {
    Ok(
        json!({"species": ram.s16(inf + INFO_SPECIES)?, "target": ram.s16(inf + INFO_TARGET)?,
              "hp": ram.s16(inf + INFO_HP)?, "max_hp": ram.s16(inf + INFO_MAX_HP)?,
              "exp": ram.u32(inf + INFO_EXP_TOTAL)?, "level": ram.u8(inf + INFO_LEVEL)?}),
    )
}

#[derive(Default)]
struct St {
    ev: Vec<Value>,
    /// Index in `ev` of the open apply call and its info pointer.
    pending_apply: Option<(usize, u32)>,
}

#[derive(Default)]
struct Phase {
    f: AtomicU64,
    own: AtomicBool,
}

impl Phase {
    fn f(&self, hit: &Hit) -> u64 {
        if self.own.load(Relaxed) {
            self.f.load(Relaxed)
        } else {
            hit.frame
        }
    }
}

type Extra = fn(&Ctx, &Hit, &mut Value, &mut St, usize, bool) -> EmuResult<()>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("evolution_probe: {e}");
            ExitCode::from(2)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<(), String> {
    let usage = "usage: evolution_probe ROM OUT.json --firmware FW [--force] [--force-returns] [--frames N] [--savestate PATH | --state PATH]";
    let (mut pos, mut firmware, mut savestate, mut state) =
        (Vec::new(), None, None::<PathBuf>, None::<PathBuf>);
    let (mut force, mut force_returns, mut frames) = (false, false, 480u32);
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--firmware" => firmware = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--savestate" => savestate = Some(it.next().ok_or(usage)?.into()),
            "--state" => state = Some(it.next().ok_or(usage)?.into()),
            "--force" => force = true,
            "--force-returns" => force_returns = true,
            "--frames" => frames = it.next().and_then(|v| v.parse().ok()).ok_or(usage)?,
            _ if arg.starts_with("--") => return Err(usage.into()),
            _ => pos.push(PathBuf::from(arg)),
        }
    }
    let [rom, out] = <[PathBuf; 2]>::try_from(pos).map_err(|_| usage)?;
    let e = |err: rescue_emu_probe::Error| err.to_string();
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(e)?;
    let ram = emu.ram();
    let st: Arc<Mutex<St>> = Arc::default();
    let ph: Arc<Phase> = Arc::default();
    let load = savestate.as_ref().filter(|p| p.exists()).or(state.as_ref());
    if let Some(p) = load {
        emu.load_state(p).map_err(e)?; // hooks after the load (dust quirk)
        ph.f.store(emu.frame().map_err(e)?, Relaxed);
        ph.own.store(true, Relaxed);
    }

    let hooks = emu.hooks();
    let add = |addr: u32, name: &'static str, extra: Option<Extra>| -> Result<(), String> {
        let (st, ph) = (Arc::clone(&st), Arc::clone(&ph));
        hooks
            .exec(addr, move |ctx, hit| {
                let r = &hit.regs.gprs;
                let mut x = json!({"h": name, "f": ph.f(hit), "r0": r[0], "r1": r[1], "r2": r[2],
                                   "lr": format!("{:#x}", r[14] & !1)});
                let mut s = lock(&st);
                let at = s.ev.len();
                if let Some(extra) = extra {
                    extra(ctx, hit, &mut x, &mut s, at, force_returns)?;
                }
                s.ev.push(x);
                Ok(())
            })
            .map(drop)
            .map_err(e)
    };
    let on_main: Extra = |ctx, _, x, _, _, _| {
        let ram = &ctx.ram;
        let d = ram.u32(G_DUNGEON)?;
        x["flag_D"] = ram.u8(d + DUNGEON_FLAG)?.into();
        x["mode_10"] = ram.u8(d + DUNGEON_MODE)?.into();
        let mut ents = Vec::new();
        for (i, _, inf) in entities(ram)? {
            ents.push(json!([
                i,
                ram.s16(inf + INFO_SPECIES)?,
                ram.u8(inf + INFO_LEVEL)?,
                ram.u8(inf + INFO_FORCE)?,
                ram.u32(inf + INFO_PENDING_EXP)?
            ]));
        }
        x["ents"] = ents.into();
        Ok(())
    };
    let on_apply: Extra = |ctx, hit, x, s, at, _| {
        let inf = ctx.ram.u32(hit.regs.gprs[1] + 0x70)?;
        x["info"] = format!("{inf:#x}").into();
        x["before"] = apply_snapshot(&ctx.ram, inf)?;
        s.pending_apply = Some((at, inf));
        Ok(())
    };
    let on_tbl: Extra = |ctx, hit, x, _, _, _| {
        let species = hit.regs.gprs[0];
        x["species"] = species.into();
        if species < 0x1A8 {
            let slot = ctx.ram.u32(G_DUNGEON)? + SPRITE_POINTERS + species * 4;
            x["sprite_slot"] = format!("{slot:#x}").into();
            x["sprite_ptr"] = format!("{:#x}", ctx.ram.u32(slot)?).into();
        }
        Ok(())
    };
    fn forced(
        ctx: &Ctx,
        hit: &Hit,
        x: &mut Value,
        key: &str,
        force_returns: bool,
    ) -> EmuResult<()> {
        x[key] = hit.regs.gprs[0].into();
        if force_returns {
            ctx.set_reg(0, 1)?;
            x["forced"] = 1.into();
        }
        Ok(())
    }
    add(0x02183BB4, "main", Some(on_main))?;
    add(0x02001738, "cand", None)?;
    add(0x0219D058, "rand", None)?;
    add(0x02182900, "apply", Some(on_apply))?;
    add(0x02178C04, "tbl", Some(on_tbl))?;
    add(
        0x02183DE0,
        "inlist_ret",
        Some(|c, h, x, _, _, f| forced(c, h, x, "ret", f)),
    )?;
    add(
        0x02183DF8,
        "tbl_ret",
        Some(|c, h, x, _, _, f| forced(c, h, x, "tblret", f)),
    )?;
    add(
        0x0218293C,
        "tbl_in_apply_ret",
        Some(|c, h, x, _, _, f| forced(c, h, x, "tbl2", f)),
    )?;
    let s = Arc::clone(&st);
    hooks
        .exec(0x02182A74, move |ctx, hit| {
            let mut s = lock(&s);
            if let Some((at, inf)) = s.pending_apply.take() {
                let after = apply_snapshot(&ctx.ram, inf)?;
                if let Some(x) = s.ev.get_mut(at) {
                    x["after"] = after;
                    x["exit"] = format!("{:#x}", hit.addr).into();
                }
            }
            Ok(())
        })
        .map_err(e)?;

    // A --savestate that exists is already past the 60 frames; a --state is a boot end.
    if !savestate.as_ref().is_some_and(|p| p.exists()) {
        if load.is_none() {
            let mut on_rewind = |f: u32| lock(&st).ev.retain(|x| x["f"].as_u64() < Some(f.into()));
            let watch = Watch {
                stop_frame: None,
                on_rewind: Some(&mut on_rewind),
            };
            let booted = synced_boot(&emu, watch)?;
            ph.f.store(booted.frame.into(), Relaxed);
            ph.own.store(true, Relaxed);
        }
        emu.keypad_update(0).map_err(e)?;
        for _ in 0..60 {
            emu.cycle().map_err(e)?;
        }
        if let Some(p) = &savestate {
            emu.save_state(std::path::absolute(p).map_err(|e| e.to_string())?)
                .map_err(e)?;
        }
    }

    let fmt_ents = |ram: &Ram| -> EmuResult<Vec<Value>> {
        entities(ram)?
            .into_iter()
            .map(|(i, _, inf)| {
                Ok(json!([
                    i,
                    ram.s16(inf + INFO_SPECIES)?,
                    ram.u8(inf + INFO_LEVEL)?
                ]))
            })
            .collect()
    };
    println!(
        "floor entities (slot, species, level): {}",
        json!(fmt_ents(&ram).map_err(e)?)
    );
    if force {
        let d = ram.u32(G_DUNGEON).map_err(e)?;
        for (_, _, inf) in entities(&ram).map_err(e)? {
            ram.write_u8(inf + INFO_FORCE, 1).map_err(e)?;
        }
        ram.write_u8(d + DUNGEON_FLAG, 1).map_err(e)?;
    }

    let turns = parse_inputs(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../verification/v7-trace/combat_attack_inputs.txt"),
    )
    .map_err(|e| e.to_string())?;
    for k in 0..frames {
        ph.f.fetch_add(1, Relaxed);
        if let Some(&mask) = turns.get(&k) {
            emu.keypad_update(mask).map_err(e)?;
        }
        emu.cycle().map_err(e)?;
    }

    let s = lock(&st);
    std::fs::write(
        &out,
        serde_json::to_string_pretty(&s.ev).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("{}: {e}", out.display()))?;
    let firsts: Vec<Value> =
        s.ev.iter()
            .take(40)
            .map(|x| json!([x["h"], x["f"]]))
            .collect();
    println!("events {} {}", s.ev.len(), json!(firsts));
    let mut end = Vec::new();
    for (i, _, inf) in entities(&ram).map_err(e)? {
        let r = |v: EmuResult<i16>| v.map_err(e);
        end.push(json!([
            i,
            r(ram.s16(inf + INFO_SPECIES))?,
            r(ram.s16(inf + INFO_TARGET))?,
            ram.u8(inf + INFO_LEVEL).map_err(e)?,
            ram.u8(inf + INFO_FORCE).map_err(e)?
        ]));
    }
    println!("END {}", json!(end));
    Ok(())
}
