//! Runtime hooks for the friend-area notes (#594, docs/re/progression/p4-friend-areas.md P4),
//! ported from `verification/v7-trace/friend_areas_probe.py` to dust (#665).
//!
//! One boot per run: boot_to_dungeon.txt from a fresh save until the first dungeon floor (the
//! LCG-synced boot of `rescue-trace-harness capture`, docs/golden-traces.md), 60 frames, a
//! snapshot of the owned set, then optional turn inputs from that frame. Exec hooks (retail EUR
//! dump, see the notes):
//!   owned set : 02069848 (bulk setter), 02009014 (setter, r0 = area), 02003510 (new hero/partner)
//!               At the first floor the 58 owned bytes at *020DED04 are read (area 0 = index 0).
//!   exit      : 0206DC20 (entry: r0, result code at gDungeon+0x60), 0206ED24, 0206ED3C, 0206ED4C,
//!               02177FD8, 02178068 (entry: r0 = flag)
//!   gate      : 0217F7EC (entry: r0 = species; record +0x12, +0x16 and the owned byte of that
//!               area), return sites 0217FB40, 02172168, 0217F274 (r0 = the gate's return value)
//!   areas     : at the floor, the area table through each reader's literal (02009110 field 3 u32,
//!               02009120 field 2 u8, capacity s16 before it; stride 8) and *(*020428E8)+0x234
//!   writes    : 020E7B6C+9 and +26 (owned bytes for areas 9 and 26 on the fresh-save path; the
//!               writer's pc is logged).
//!
//! A hook that never fires is reported as not reached, not as a negative result. The forced
//! options are as in the Python (each marked FORCED). Boot events carry dust's frame; after the
//! boot, `frame` counts as the Python does, from dust's boot end frame. With --state the boot is
//! skipped (a dust state from `capture --make-state`): the boot-time hooks then see nothing.
//!
//! Usage: friend_areas_probe ROM OUT.json --firmware FW [--state STATE] [--turn-inputs FILE]
//!                           [--frames N] [forced options as in the Python]
//! Keep ROM, OUT, states and the firmware outside the repository.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Cpu, Emu, G_DUNGEON, LaunchOptions, SessionOptions, TEAM, parse_inputs};
use rescue_trace_harness::boot_sync::Watch;
use rescue_trace_harness::capture::synced_boot;
use serde_json::{Value, json};

const OWNED_PTR: u32 = 0x020DED04;
const SPECIES_FLAG_PTR: u32 = 0x020022A0;
const SPECIES_AREA_PTR: u32 = 0x020022F4;
const REC: u32 = 0x48;
const FRIEND: u32 = 0x12;
const AREA: u32 = 0x16;
const N_AREAS: u32 = 58;
const SPECIES_COUNT: u32 = 0x1A8;
const FRESH_OWNED_BASE: u32 = 0x020E7B6C;
const MAIN_RAM: (u32, u32) = (0x02000000, 0x02400000);
const VRAM: (u32, u32) = (0x06000000, 0x06800000);
const SETTERS: [u32; 3] = [0x02069848, 0x02009014, 0x02003510];
const EXIT: [u32; 6] = [
    0x0206DC20, 0x0206ED24, 0x0206ED3C, 0x0206ED4C, 0x02177FD8, 0x02178068,
];
const GATE: u32 = 0x0217F7EC;
const GATE_RET: [u32; 3] = [0x0217FB40, 0x02172168, 0x0217F274];
const RESULT_CODE: u32 = 0x60;
const AREA_F3_LIT: u32 = 0x0200911C; // 02009110: u32 field 3 at base + area*8
const AREA_F2_LIT: u32 = 0x0200912C; // 02009120: u8 field 2 at base + area*8 (capacity s16 two bytes before)
const STORED_LIT: u32 = 0x020428E8; // 02042674: *(*lit)+0x234 is the value field 3 is compared with
const WRITE_WATCHES: [(u32, &str); 2] = [(9, "area9"), (26, "area26")];

#[derive(Default)]
struct Args {
    rom: PathBuf,
    out: PathBuf,
    firmware: Option<PathBuf>,
    state: Option<PathBuf>,
    turn_inputs: Option<PathBuf>,
    frames: u32,
    force_exit: Option<i32>,
    force_kind: u8,
    force_frame: u32,
    force_over: u32,
    force_stairs: bool,
    stairs_each_floor: bool,
    force_668_at_end: bool,
    force_plus6: i32,
    force_668: bool,
    force_leader_hp: i16,
    force_recruit_gate: bool,
    force_owned: i32,
}

/// What the hooks share.
#[derive(Default)]
struct St {
    events: Vec<Value>,
    writes: Vec<Value>,
    last_gate: serde_json::Map<String, Value>,
    entry: Option<(u32, u32)>,
    setup: Option<u32>,
    forced_end: Option<Value>,
    over_done: Option<Value>,
    mk_done: Option<Value>,
    gate_forced: Vec<Value>,
}

/// The frame the Python logs: dust's frame during the boot, else the probe's own count.
#[derive(Default)]
struct Phase {
    frame: AtomicU64,
    own: AtomicBool,
    floor: AtomicBool,
    turns: AtomicBool,
}

impl Phase {
    fn frame(&self, hit_frame: u64) -> u64 {
        if self.own.load(Relaxed) {
            self.frame.load(Relaxed)
        } else {
            hit_frame
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hx(v: u32) -> String {
    format!("{v:#x}")
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("friend_areas_probe: {e}");
            ExitCode::from(2)
        }
    }
}

fn parse() -> Result<Args, String> {
    let usage = "usage: friend_areas_probe ROM OUT.json --firmware FW [--state STATE] [--turn-inputs FILE] [--frames N] [--force-exit CODE] [--force-kind K] [--force-frame F] [--force-over V] [--force-stairs] [--stairs-each-floor] [--force-668-at-end] [--force-plus6 V] [--force-668] [--force-leader-hp HP] [--force-recruit-gate] [--force-owned AREA]";
    let v7 = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../verification/v7-trace");
    let mut a = Args {
        turn_inputs: Some(v7.join("combat_attack_inputs.txt")),
        frames: 1500,
        force_plus6: -1,
        force_owned: -1,
        ..Default::default()
    };
    let mut pos = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut val = || it.next().ok_or_else(|| usage.to_owned());
        let num = |s: String| s.parse::<i64>().map_err(|_| usage.to_owned());
        match arg.as_str() {
            "--firmware" => a.firmware = Some(val()?.into()),
            "--state" => a.state = Some(val()?.into()),
            "--turn-inputs" => {
                a.turn_inputs = Some(val()?).filter(|s| !s.is_empty()).map(Into::into)
            }
            "--frames" => a.frames = num(val()?)? as u32,
            "--force-exit" => a.force_exit = Some(num(val()?)? as i32),
            "--force-kind" => a.force_kind = num(val()?)? as u8,
            "--force-frame" => a.force_frame = num(val()?)? as u32,
            "--force-over" => a.force_over = num(val()?)? as u32,
            "--force-stairs" => a.force_stairs = true,
            "--stairs-each-floor" => a.stairs_each_floor = true,
            "--force-668-at-end" => a.force_668_at_end = true,
            "--force-plus6" => a.force_plus6 = num(val()?)? as i32,
            "--force-668" => a.force_668 = true,
            "--force-leader-hp" => a.force_leader_hp = num(val()?)? as i16,
            "--force-recruit-gate" => a.force_recruit_gate = true,
            "--force-owned" => a.force_owned = num(val()?)? as i32,
            _ if arg.starts_with("--") => return Err(usage.into()),
            _ => pos.push(PathBuf::from(arg)),
        }
    }
    [a.rom, a.out] = <[PathBuf; 2]>::try_from(pos).map_err(|_| usage)?;
    Ok(a)
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<(), String> {
    let a = parse()?;
    let e = |err: rescue_emu_probe::Error| err.to_string();
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware: a.firmware.clone(),
            ..Default::default()
        },
    };
    let emu = Emu::launch(&a.rom, &opts).map_err(e)?;
    let ram = emu.ram();
    let hooks = emu.hooks();
    let st: Arc<Mutex<St>> = Arc::default();
    let phase: Arc<Phase> = Arc::default();
    if let Some(state) = &a.state {
        emu.load_state(state).map_err(e)?; // hooks after the load (dust quirk)
    }

    for (off, label) in WRITE_WATCHES {
        let (st, phase) = (Arc::clone(&st), Arc::clone(&phase));
        hooks
            .write(FRESH_OWNED_BASE + off, 1, move |ctx, hit| {
                let w = json!({"hook": format!("write:{label}"), "frame": phase.frame(hit.frame),
                    "floor": phase.floor.load(Relaxed), "addr": hx(hit.addr),
                    "pc": hx(hit.regs.gprs[15] & !1), "value": ctx.ram.u8(hit.addr)?});
                lock(&st).writes.push(w);
                Ok(())
            })
            .map_err(e)?;
    }

    // One generic logging hook, with what each address adds.
    let add = |addr: u32, kind: &'static str| -> Result<(), String> {
        let (st, phase) = (Arc::clone(&st), Arc::clone(&phase));
        let name = format!("{addr:08X}");
        hooks
            .exec(addr, move |ctx, hit| {
                let r = &hit.regs.gprs;
                let mut ev = json!({"hook": name, "frame": phase.frame(hit.frame),
                    "floor": phase.floor.load(Relaxed), "r0": r[0], "r1": r[1],
                    "lr": hx(r[14] & !1)});
                let ram = &ctx.ram;
                let mut s = lock(&st);
                match kind {
                    "gate" => {
                        let sp = r[0];
                        let f12 =
                            ram.u8(ram.u32(ram.u32(SPECIES_FLAG_PTR)?)? + sp * REC + FRIEND)?;
                        let f16 = ram.u8(ram.u32(ram.u32(SPECIES_AREA_PTR)?)? + sp * REC + AREA)?;
                        let owned_ptr = ram.u32(OWNED_PTR)?;
                        let owned = if u32::from(f16) < N_AREAS && owned_ptr != 0 {
                            Some(ram.u8(owned_ptr + u32::from(f16))?)
                        } else {
                            None
                        };
                        ev["species"] = sp.into();
                        ev["plus12"] = f12.into();
                        ev["plus16"] = f16.into();
                        ev["owned_byte"] = owned.into();
                        s.last_gate = ev.as_object().cloned().unwrap_or_default();
                    }
                    "ret" => {
                        ev["gate_species"] =
                            s.last_gate.get("species").cloned().unwrap_or(Value::Null)
                    }
                    "exit" => {
                        let d = ram.u32(G_DUNGEON)?;
                        let entry = addr == EXIT[0];
                        if d != 0 && entry {
                            ev["code"] = ram.s16(d + RESULT_CODE)?.into();
                        }
                        if entry && s.entry.is_none() {
                            s.entry = Some((r[0], r[13]));
                        }
                        if entry {
                            s.setup = Some(r[0]); // RunDungeon_Async(setup): exit code at setup+0x60
                        } else if let Some(p) = s.setup.filter(|&p| p != 0) {
                            ev["setup_code"] = ram.s16(p + 0x60)?.into();
                        }
                    }
                    _ => {}
                }
                s.events.push(ev);
                Ok(())
            })
            .map(drop)
            .map_err(e)
    };
    for s in SETTERS {
        add(s, "")?;
    }
    for x in EXIT {
        add(x, "exit")?;
    }
    add(GATE, "gate")?;
    for r in GATE_RET {
        add(r, "ret")?;
    }

    // FORCED floor end (0206E6A8, the IsFloorOver return in the turn do-while).
    if a.force_kind != 0 {
        let (st, phase) = (Arc::clone(&st), Arc::clone(&phase));
        hooks
            .exec(0x0206E6A8, move |ctx, hit| {
                let mut s = lock(&st);
                if phase.turns.load(Relaxed) && s.forced_end.is_none() {
                    s.forced_end = Some(
                        json!({"frame": phase.frame(hit.frame), "r0_natural": hit.regs.gprs[0]}),
                    );
                    ctx.set_reg(0, 1)?;
                }
                Ok(())
            })
            .map_err(e)?;
    }
    // FORCED post-loop "game over" test return (0206EB70).
    if a.force_over != 0 || a.force_668_at_end {
        let (st, phase, over, force_mk) = (
            Arc::clone(&st),
            Arc::clone(&phase),
            a.force_over,
            a.force_668_at_end,
        );
        hooks
            .exec(0x0206EB70, move |ctx, hit| {
                let mut s = lock(&st);
                if force_mk && phase.turns.load(Relaxed) && s.mk_done.is_none() {
                    let g = ctx.ram.u32(G_DUNGEON)?;
                    s.mk_done = Some(json!({
                        "frame": phase.frame(hit.frame),
                        "natural": ctx.ram.u8(g + 0x668)?,
                    }));
                    ctx.ram.write_u8(g + 0x668, 1)?;
                }
                if over != 0 && phase.turns.load(Relaxed) && s.over_done.is_none() {
                    s.over_done = Some(
                        json!({"frame": phase.frame(hit.frame), "r0_natural": hit.regs.gprs[0]}),
                    );
                    ctx.set_reg(0, over)?;
                }
                Ok(())
            })
            .map_err(e)?;
    }
    // FORCED: recruitingEnabled (called at 0217FA70) returns 1.
    if a.force_recruit_gate {
        let (st, phase) = (Arc::clone(&st), Arc::clone(&phase));
        hooks
            .exec(0x0217FA74, move |ctx, hit| {
                if phase.turns.load(Relaxed) {
                    let g =
                        json!({"frame": phase.frame(hit.frame), "r0_natural": hit.regs.gprs[0]});
                    lock(&st).gate_forced.push(g);
                    ctx.set_reg(0, 1)?;
                }
                Ok(())
            })
            .map_err(e)?;
    }

    let t_boot = if a.state.is_some() {
        emu.frame().map_err(e)?
    } else {
        let mut on_rewind = |f: u32| {
            let mut s = lock(&st);
            s.events.retain(|e| e["frame"].as_u64() < Some(f.into()));
            s.writes.retain(|e| e["frame"].as_u64() < Some(f.into()));
            // Rewinds happen long after the setters; the gate and exit state is not rewound.
        };
        let watch = Watch {
            stop_frame: None,
            on_rewind: Some(&mut on_rewind),
        };
        u64::from(synced_boot(&emu, watch)?.frame)
    };
    phase.frame.store(t_boot, Relaxed);
    phase.own.store(true, Relaxed);
    emu.keypad_update(0).map_err(e)?;
    for _ in 0..60 {
        emu.cycle().map_err(e)?;
    }

    phase.floor.store(true, Relaxed);
    let u = |a: u32| ram.u32(a).map_err(e);
    let base = u(OWNED_PTR)?;
    let owned = if base != 0 {
        ram.bytes(base, N_AREAS).map_err(e)?
    } else {
        Vec::new()
    };
    let (lit_flag, lit_area) = (u(SPECIES_FLAG_PTR)?, u(SPECIES_AREA_PTR)?);
    let (flag_base, area_base) = (u(lit_flag)?, u(lit_area)?);
    let inw = |v: u32, w: (u32, u32)| w.0 <= v && v < w.1;
    // 0x06609AD0 is the monspara first record in VRAM; read the full 424-record table.
    let table = ram.bytes(flag_base, SPECIES_COUNT * REC).map_err(e)?;
    let flags: Vec<u8> = (0..SPECIES_COUNT)
        .map(|s| table[(s * REC + FRIEND) as usize])
        .collect();
    let mut hist = BTreeMap::<String, u32>::new();
    for v in &flags {
        *hist.entry(v.to_string()).or_default() += 1;
    }
    let nonzero: Vec<u32> = (0..SPECIES_COUNT)
        .filter(|&s| flags[s as usize] != 0)
        .collect();
    // Area table (P4 fields): each reader's own literal gives its base, stride 8, 58 areas.
    let (f3_base, f2_base) = (u(AREA_F3_LIT)?, u(AREA_F2_LIT)?);
    let capacity_sum: i32 = (0..N_AREAS)
        .map(|i| ram.s16(f2_base - 2 + i * 8).map(i32::from).map_err(e))
        .sum::<Result<_, _>>()?;
    let field2: Vec<u8> = (0..N_AREAS)
        .map(|i| ram.u8(f2_base + i * 8).map_err(e))
        .collect::<Result<_, _>>()?;
    let field3: Vec<u32> = (0..N_AREAS)
        .map(|i| ram.u32(f3_base + i * 8).map_err(e))
        .collect::<Result<_, _>>()?;
    let value_234 = u(u(u(STORED_LIT)?)? + 0x234)?;
    let area_table = json!({
        "field3_base": hx(f3_base),
        "field2_base": hx(f2_base),
        "capacity_sum": capacity_sum,
        "field2": field2,
        "field3": field3,
        "value_234": value_234,
    });
    let snapshot = json!({"frame": t_boot, "owned_ptr": hx(base), "area0": owned.first(),
        "owned_areas": owned.iter().enumerate().filter(|(_, v)| **v != 0).map(|(i, _)| i).collect::<Vec<_>>(),
        "literal_flag": hx(lit_flag), "literal_area": hx(lit_area),
        "cell_020DDF80": ram.bytes(0x020DDF80, 4).map_err(e)?.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        "roster_cell_020DDF84": hx(u(0x020DDF84)?),
        "species_base": hx(flag_base), "area_base": hx(area_base),
        "flag_base_in_main_ram": inw(flag_base, MAIN_RAM), "flag_base_in_vram": inw(flag_base, VRAM),
        "flag_base_mapped": inw(flag_base, MAIN_RAM) || inw(flag_base, VRAM),
        "area_base_in_main_ram": inw(area_base, MAIN_RAM), "area_base_in_vram": inw(area_base, VRAM),
        "area_base_mapped": inw(area_base, MAIN_RAM) || inw(area_base, VRAM),
        "friend_flag_values": hist, "friend_flag_nonzero": nonzero,
        "friend_flag_nonzero_count": nonzero.len(),
        "area_table": area_table});

    let turns = match &a.turn_inputs {
        Some(p) => parse_inputs(p).map_err(|e| e.to_string())?,
        None => BTreeMap::new(),
    };
    let set_reg = |reg: u32, v: u32| {
        emu.block_on(emu.session().set_reg(Cpu::Arm9, reg, v))
            .map_err(e)
    };
    let t0 = t_boot;
    let mut forced: Option<Value> = None;
    let (mut stairs_trace, mut each_floor) = (Vec::new(), Vec::new());
    let mut seen_floor: (Option<u8>, Option<u32>) = (None, None);
    phase.turns.store(true, Relaxed);
    for k in 0..a.frames {
        let now = t0 + u64::from(k);
        phase.frame.store(now, Relaxed);
        if k == 0
            && let Some(code) = a.force_exit
        {
            let (r0, sp) = lock(&st)
                .entry
                .ok_or("0206DC20 entry was not seen; no forced exit")?;
            let code = (code as u32) & 0xFFFF;
            ram.write(r0 + RESULT_CODE, &(code as u16).to_le_bytes())
                .map_err(e)?;
            set_reg(5, r0)?;
            set_reg(13, sp - 0x20)?; // prologue: stmdb 5 regs (20) + sub 12
            set_reg(15, 0x0206ECA0)?;
            forced = Some(
                json!({"code": a.force_exit, "struct": hx(r0), "entry_sp": hx(sp),
                                 "resume": "0206ECA0", "frame": now}),
            );
        }
        if let Some(&mask) = turns.get(&k) {
            emu.keypad_update(mask).map_err(e)?;
        }
        let g = u(G_DUNGEON)?;
        if k % 30 == 0 && g != 0 {
            let b = |o: u32| ram.u8(g + o).map_err(e);
            stairs_trace.push(json!({"frame": now, "dun+1": b(1)?, "dun+2": b(2)?,
                "dun+0x648": b(0x648)?, "dun+0x11": b(0x11)?, "dun+0x63D": b(0x63D)?}));
        }
        if a.stairs_each_floor && k % 10 == 0 && g != 0 {
            let fl = ram.u8(g + 0x63D).map_err(e)?;
            if Some(fl) != seen_floor.0 {
                seen_floor = (Some(fl), Some(k + 60));
            }
            if seen_floor.1 == Some(k) {
                ram.write_u8(g + 1, 1).map_err(e)?;
                each_floor.push(json!({"frame": now, "floor": fl, "dun+1_after_write": ram.u8(g + 1).map_err(e)?}));
            }
        }
        if a.force_stairs && k == a.force_frame {
            ram.write_u8(g + 1, 1).map_err(e)?;
            forced = Some(json!({"stairs_flag_forced": true, "frame": now,
                                 "dun+1_after_write": ram.u8(g + 1).map_err(e)?}));
        }
        if a.force_kind != 0 && k == a.force_frame {
            ram.write_u8(g + 0x11, a.force_kind).map_err(e)?;
            let mut f = json!({"kind": a.force_kind, "frame": now, "gDungeon": hx(g),
                               "byte_0x11_after_write": ram.u8(g + 0x11).map_err(e)?});
            if a.force_668 {
                ram.write_u8(g + 0x668, 1).map_err(e)?;
                f["byte_0x668_after_write"] = ram.u8(g + 0x668).map_err(e)?.into();
            }
            if a.force_plus6 >= 0 {
                ram.write_u8(g + 6, a.force_plus6 as u8).map_err(e)?;
                f["plus6_after_write"] = ram.u8(g + 6).map_err(e)?.into();
            }
            forced = Some(f);
        }
        if a.force_recruit_gate && k == a.force_frame {
            ram.write_u8(g + 0x649, 1).map_err(e)?;
            let mut f = json!({"recruit_gate": true, "frame": now,
                               "byte_0x649_after_write": ram.u8(g + 0x649).map_err(e)?,
                               "enabled_returns": lock(&st).gate_forced.clone()});
            if a.force_owned >= 0 {
                let o = u(OWNED_PTR)? + a.force_owned as u32;
                ram.write_u8(o, 1).map_err(e)?;
                f["owned_forced"] =
                    json!({"area": a.force_owned, "after_write": ram.u8(o).map_err(e)?});
            }
            forced = Some(f);
        }
        if a.force_leader_hp != 0 && k == a.force_frame {
            let info = u(u(g + TEAM)? + 0x70)?;
            ram.write(info + 0xE, &a.force_leader_hp.to_le_bytes())
                .map_err(e)?;
            forced = Some(json!({"leader_hp": a.force_leader_hp, "frame": now,
                                 "hp_after_write": ram.s16(info + 0xE).map_err(e)?}));
        }
        emu.cycle().map_err(e)?;
    }
    emu.keypad_update(0).map_err(e)?;
    let s = lock(&st);
    if a.force_668_at_end {
        let f = forced.get_or_insert_with(|| json!({}));
        f["mission_kind_at_end"] = s.mk_done.clone().unwrap_or(Value::Null);
    }
    if let Some(f) = forced.as_mut() {
        f["floor_end"] = s.forced_end.clone().unwrap_or(Value::Null);
        f["post_loop_868"] = s.over_done.clone().unwrap_or(Value::Null);
    }

    let count = |v: &[Value]| {
        let mut c = BTreeMap::<String, u32>::new();
        for x in v {
            *c.entry(x["hook"].as_str().unwrap_or("").to_owned())
                .or_default() += 1;
        }
        c
    };
    let (hooks_c, writes_c) = (count(&s.events), count(&s.writes));
    let mut not_reached: Vec<String> = SETTERS
        .iter()
        .chain(&EXIT)
        .chain(&[GATE])
        .chain(&GATE_RET)
        .map(|x| format!("{x:08X}"))
        .filter(|n| !hooks_c.contains_key(n))
        .collect();
    not_reached.extend(
        WRITE_WATCHES
            .iter()
            .map(|(_, l)| format!("write:{l}"))
            .filter(|n| !writes_c.contains_key(n)),
    );
    let summary = json!({"hooks": hooks_c, "write_hooks": writes_c,
        "owned_write_events": s.writes.len(), "not_reached": not_reached, "forced": forced});
    let res = json!({"snapshot": snapshot, "summary": summary, "events": s.events,
        "owned_writes": s.writes, "forced": forced, "stairs_trace": stairs_trace,
        "stairs_each_floor": each_floor});
    std::fs::write(
        &a.out,
        serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("{}: {e}", a.out.display()))?;
    let keys = [
        "owned_ptr",
        "area0",
        "owned_areas",
        "literal_flag",
        "literal_area",
        "species_base",
        "flag_base_in_main_ram",
        "flag_base_in_vram",
        "flag_base_mapped",
        "area_base",
        "area_base_mapped",
        "friend_flag_nonzero_count",
        "friend_flag_nonzero",
    ];
    let short: serde_json::Map<String, Value> = keys
        .iter()
        .map(|k| ((*k).to_owned(), snapshot[*k].clone()))
        .collect();
    let print = json!({"snapshot": short, "friend_flag_value_counts": snapshot["friend_flag_values"],
                       "area_table": snapshot["area_table"], "summary": summary});
    println!(
        "{}",
        serde_json::to_string_pretty(&print).map_err(|e| e.to_string())?
    );
    Ok(())
}
