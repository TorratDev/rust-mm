//! Natural level-up in a dungeon on retail Blue (#570): stat gains, move learning, removal,
//! forget menu. Ported from `verification/v7-trace/levelup_probe.py` to dust (#665).
//!
//! Boots to the first floor (the LCG-synced boot of `rescue-trace-harness capture`, or a dust
//! boot-end state with --state), runs 60 frames, then plays the turn inputs (combat_inputs.txt by
//! default) so the team earns EXP from normal defeats. Exec hooks:
//!   0x021833BC per-level loop    r1 = entity. Entry and return snapshots of info (= entity+0x70).
//!   0x02182E5C move learning    r1 = entity, r2 = announce, r3 = interactive.
//!   0x02182A94 random removal   non-team path; the DungeonRandInt(cap) draw inside it is recorded.
//!   0x0216D77C forget menu      r0 = entity, r1 = 8-slot list; the return value is recorded.
//!   0x0219D058 DungeonRandInt   r0 = cap; recorded only inside a removal call (or a learn).
//!   0x02183BB4 EXP pass         counted only.
//!   0x0215439C prompt           counted inside a learn; the probe then presses A until the menu opens.
//!
//! The forced gates (--force-moves, --force-exp, --force-nonteam, --force-four-moves,
//! --force-pending-exp) are as in the Python and marked in the output. Gains are checked
//! against the record dump LEVELS (verification/v7-trace/levels_dump). The turn inputs are
//! timed in frames from the floor, as in the Python; dust has no lag frames, so they land on
//! other turns than in DeSmuME (see the PR of #665).
//!
//! Usage: levelup_probe ROM LEVELS OUT.json --firmware FW [--state STATE] [--inputs FILE]
//!                      [--frames N] [--menu-key a|b|new] [--menu-hold N] [--force-nonteam]
//!                      [--force-pending-exp N] [--force-four-moves] [--force-moves] [--force-exp]
//! Keep ROM, LEVELS, OUT and states outside the repository.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::progression::Ctx;
use rescue_emu_probe::{
    Emu, G_DUNGEON, LaunchOptions, Ram, Result as EmuResult, SessionOptions, key_by_name, keymask,
    parse_inputs,
};
use rescue_trace_harness::capture::synced_boot;
use serde_json::{Value, json};

const LOOP: u32 = 0x021833BC;
const EXP_PASS: u32 = 0x02183BB4;
const LEARN: u32 = 0x02182E5C;
const REMOVE: u32 = 0x02182A94;
const FORGET: u32 = 0x0216D77C;
const RAND: u32 = 0x0219D058;
const PROMPT: u32 = 0x0215439C;
const MSG: u32 = 0x0213F50C;
const STAT_CAP: i64 = 255;
const HP_CAP: i64 = 999;

type Rec = [i64; 6];

#[derive(Default, Clone)]
struct Args {
    rom: PathBuf,
    levels: PathBuf,
    out: PathBuf,
    firmware: Option<PathBuf>,
    state: Option<PathBuf>,
    inputs: PathBuf,
    frames: u32,
    menu_key: String,
    menu_hold: u32,
    force_nonteam: bool,
    force_pending_exp: Option<i64>,
    force_four_moves: bool,
    force_moves: bool,
    force_exp: bool,
}

/// Where an open call is recorded.
#[derive(Clone, Copy)]
enum Win {
    Learn(usize),
    Remove(usize),
}

#[derive(Default)]
struct St {
    loop_calls: Vec<Value>,
    learn_calls: Vec<Value>,
    remove_calls: Vec<Value>,
    forget_calls: Vec<Value>,
    exp_pass: u64,
    entry_hits: BTreeMap<String, u64>,
    forced_moves_calls: u64,
    forced_exp_calls: Option<u64>,
    loop_open: Option<(usize, u32, Option<u8>)>,
    remove_open: Option<(usize, u32)>,
    forget_open: Option<(usize, u32)>,
    learn_win: Option<usize>,
    remove_window: bool,
    menu_open: bool,
    menu_frames: u64,
    prompt_open: bool,
    prompt_frames: u64,
    entity: Option<u32>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn moves(ram: &Ram, base: u32, n: u32) -> EmuResult<Vec<Vec<u8>>> {
    (0..n).map(|i| ram.bytes(base + 6 * i, 6)).collect()
}

fn valid(m: &[Vec<u8>]) -> Vec<Vec<u8>> {
    m.iter().filter(|m| m[0] & 1 != 0).cloned().collect()
}

fn snap(ram: &Ram, info: u32) -> EmuResult<Value> {
    Ok(
        json!({"species": ram.s16(info + 2)?, "level": ram.u8(info + 9)?,
        "exp": ram.u32(info + 0x18)? as i32, "pending_exp": ram.u32(info + 0x1C8)? as i32,
        "maxhp": ram.s16(info + 0x10)?, "hp": ram.s16(info + 0xE)?,
        "stats": ram.bytes(info + 0x14, 4)?, "team": ram.u8(info + 6)?,
        "moves": moves(ram, info + 0xF4, 4)?}),
    )
}

type Levels = BTreeMap<i64, Vec<Rec>>;

fn load_levels(path: &PathBuf) -> Result<(Levels, Option<Value>), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (mut table, mut learnset) = (BTreeMap::new(), None);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let d: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if let Some(l) = d.get("learnset") {
            learnset = Some(l.clone());
        } else {
            let recs: Vec<Rec> =
                serde_json::from_value(d["records"].clone()).map_err(|e| e.to_string())?;
            table.insert(d["species"].as_i64().unwrap_or(-1), recs);
        }
    }
    Ok((table, learnset))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("levelup_probe: {e}");
            ExitCode::from(2)
        }
    }
}

fn parse() -> Result<Args, String> {
    let usage = "usage: levelup_probe ROM LEVELS OUT.json --firmware FW [--state STATE] [--inputs FILE] [--frames N] [--menu-key a|b|new] [--menu-hold N] [--force-nonteam] [--force-pending-exp N] [--force-four-moves] [--force-moves] [--force-exp]";
    let mut a = Args {
        inputs: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../verification/v7-trace/combat_inputs.txt"),
        frames: 12000,
        menu_key: "a".into(),
        menu_hold: 4,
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
            "--inputs" => a.inputs = val()?.into(),
            "--frames" => a.frames = num(val()?)? as u32,
            "--menu-key" => {
                a.menu_key = Some(val()?)
                    .filter(|k| ["a", "b", "new"].contains(&k.as_str()))
                    .ok_or(usage)?
            }
            "--menu-hold" => a.menu_hold = num(val()?)? as u32,
            "--force-nonteam" => a.force_nonteam = true,
            "--force-pending-exp" => a.force_pending_exp = Some(num(val()?)?),
            "--force-four-moves" => a.force_four_moves = true,
            "--force-moves" => a.force_moves = true,
            "--force-exp" => a.force_exp = true,
            _ if arg.starts_with("--") => return Err(usage.into()),
            _ => pos.push(PathBuf::from(arg)),
        }
    }
    [a.rom, a.levels, a.out] = <[PathBuf; 3]>::try_from(pos).map_err(|_| usage)?;
    Ok(a)
}

/// Input word, mask and state bytes of the forget menu (0216DCA0, 0216DC9C, 0216F54C).
fn menu_sample(ram: &Ram, st: &St) -> EmuResult<Value> {
    let (ip, sp) = (ram.u32(0x0216DCA0)?, ram.u32(0x0216DC9C)?);
    let ent = st.entity.unwrap_or(0);
    let info = if ent != 0 { ram.u32(ent + 0x70)? } else { 0 };
    let opt8 = |c: bool, a: u32| -> EmuResult<Value> {
        Ok(if c { ram.u8(a)?.into() } else { Value::Null })
    };
    let opt16 = |c: bool, a: u32| -> EmuResult<Value> {
        Ok(if c { ram.u16(a)?.into() } else { Value::Null })
    };
    Ok(json!({"frame": st.menu_frames,
        "entity_info": if info != 0 { Value::from(format!("{info:#x}")) } else { Value::Null },
        "state_c9": opt8(info != 0, info + 0xC9)?, "entity_c9": opt8(ent != 0, ent + 0xC9)?,
        "held_5a": opt8(info != 0, info + 0x5A)?, "held_5c": opt8(info != 0, info + 0x5C)?,
        "input_ptr": format!("{ip:#x}"), "pressed": opt16(ip != 0, ip + 2)?, "held": opt16(ip != 0, ip + 4)?,
        "mask": format!("{:#x}", ram.u32(0x0216F54C)?), "state_ptr": format!("{sp:#x}"),
        "s27": opt8(sp != 0, sp + 0x27)?, "s28": opt8(sp != 0, sp + 0x28)?}))
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<(), String> {
    let a = parse()?;
    let (levels, learnset) = load_levels(&a.levels)?;
    let levels = Arc::new(levels);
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
    match &a.state {
        Some(s) => emu.load_state(s).map_err(e)?,
        None => drop(synced_boot(&emu, Default::default())?),
    }
    emu.keypad_update(0).map_err(e)?;
    for _ in 0..60 {
        emu.cycle().map_err(e)?;
    }

    let st: Arc<Mutex<St>> = Arc::default();
    let hooks = emu.hooks();

    let (s, lv, aa) = (Arc::clone(&st), Arc::clone(&levels), a.clone());
    hooks
        .exec(LOOP, move |ctx, hit| {
            let ram = &ctx.ram;
            let entity = hit.regs.gprs[1];
            let info = ram.u32(entity + 0x70)?;
            if info == 0 {
                return Ok(());
            }
            let mut st = lock(&s);
            let species = ram.s16(info + 2)?;
            let empty: Vec<u32> = (0..4)
                .map(|i| info + 0xF4 + 6 * i)
                .filter(|&p| ram.u8(p).is_ok_and(|b| b & 1 == 0))
                .collect();
            if aa.force_moves && species == 4 && !empty.is_empty() {
                // forced gate: fill the empty move slots with copies of slot 0
                let src = ram.bytes(info + 0xF4, 6)?;
                for p in &empty {
                    ram.write(*p, &src)?;
                }
                st.forced_moves_calls += 1;
            }
            if aa.force_exp
                && species == 4
                && ram.u8(info + 9)? < 7
                && st.forced_exp_calls.is_none()
            {
                // forced gate: EXP to the level-7 threshold, so one pass gains levels 6 and 7
                let thr = lv.get(&4).and_then(|r| r.get(6)).map_or(0, |r| r[0]);
                ram.write(info + 0x18, &(thr as u32).to_le_bytes())?;
                st.forced_exp_calls = Some(1);
            }
            let mut call = json!({"entity": format!("{entity:#x}"), "pre": snap(ram, info)?});
            let mut from = None;
            if aa.force_nonteam {
                let w8 = ram.u8(info + 6)?;
                ram.write_u8(info + 6, 1)?;
                call["forced_team_flag_from"] = w8.into();
                from = Some(w8);
            }
            st.loop_calls.push(call);
            st.loop_open = Some((st.loop_calls.len() - 1, info, from));
            let s2 = Arc::clone(&s);
            ctx.hook(hit.regs.gprs[14] & !1, move |ctx, hit| {
                let mut st = lock(&s2);
                let Some((i, info, from)) = st.loop_open.take() else {
                    return Ok(());
                };
                if let Some(w8) = from {
                    ctx.ram.write_u8(info + 6, w8)?;
                    if let Some(c) = st.loop_calls[i].as_object_mut() {
                        c.remove("forced_team_flag_from");
                    }
                }
                st.loop_calls[i]["post"] = snap(&ctx.ram, info)?;
                st.loop_calls[i]["returned"] = hit.regs.gprs[0].into();
                Ok(())
            })
            .map(drop)
        })
        .map_err(e)?;

    let s = Arc::clone(&st);
    hooks
        .exec(LEARN, move |ctx, hit| {
            let r = &hit.regs.gprs;
            let info = ctx.ram.u32(r[1] + 0x70)?;
            let pre_valid = if info != 0 {
                valid(&moves(&ctx.ram, info + 0xF4, 4)?).len() as i64
            } else {
                -1
            };
            let mut st = lock(&s);
            st.learn_calls
                .push(json!({"entity": format!("{:#x}", r[1]), "announce": r[2],
                "interactive": r[3], "pre_valid": pre_valid, "draws": [], "prompt": 0, "msg": 0}));
            st.learn_win = Some(st.learn_calls.len() - 1);
            let s2 = Arc::clone(&s);
            ctx.hook(r[14] & !1, move |_, _| {
                lock(&s2).learn_win = None;
                Ok(())
            })
            .map(drop)
        })
        .map_err(e)?;

    let s = Arc::clone(&st);
    hooks
        .exec(PROMPT, move |_, _| {
            let mut st = lock(&s);
            if let Some(i) = st.learn_win {
                let n = st.learn_calls[i]["prompt"].as_u64().unwrap_or(0);
                st.learn_calls[i]["prompt"] = (n + 1).into();
                st.prompt_open = true; // it waits for input: press A until the menu opens
                st.prompt_frames = 0;
            }
            Ok(())
        })
        .map_err(e)?;
    let s = Arc::clone(&st);
    hooks
        .exec(MSG, move |_, _| {
            let mut st = lock(&s);
            if let Some(i) = st.learn_win {
                let n = st.learn_calls[i]["msg"].as_u64().unwrap_or(0);
                st.learn_calls[i]["msg"] = (n + 1).into();
            }
            Ok(())
        })
        .map_err(e)?;

    let s = Arc::clone(&st);
    hooks
        .exec(REMOVE, move |ctx, hit| {
            let r = &hit.regs.gprs;
            let lst = r[1];
            let pre = moves(&ctx.ram, lst, 8)?;
            let mut st = lock(&s);
            st.remove_calls.push(
                json!({"entity": format!("{:#x}", r[0]), "list": format!("{lst:#x}"),
                "pre": pre, "draws": [], "pre_valid": valid(&pre).len()}),
            );
            st.remove_open = Some((st.remove_calls.len() - 1, lst));
            st.remove_window = true;
            let s2 = Arc::clone(&s);
            ctx.hook(r[14] & !1, move |ctx, hit| {
                let mut st = lock(&s2);
                st.remove_window = false;
                let Some((i, lst)) = st.remove_open.take() else {
                    return Ok(());
                };
                let post = moves(&ctx.ram, lst, 8)?;
                let c = &mut st.remove_calls[i];
                c["returned"] = hit.regs.gprs[0].into();
                let pre: Vec<Vec<u8>> =
                    serde_json::from_value(c["pre"].clone()).unwrap_or_default();
                let (pre_v, post_v) = (valid(&pre), valid(&post));
                c["post"] = json!(post);
                // the list is compacted after the removal: map the drawn index to the valid entries
                if let Some(drawn) = c["draws"][0]["drawn"].as_u64().map(|d| d as usize)
                    && drawn < pre_v.len()
                {
                    let mut rest = pre_v.clone();
                    rest.remove(drawn);
                    c["removed_index"] = drawn.into();
                    c["removed_entry"] = json!(pre_v[drawn]);
                    c["removed_matches"] = (rest == post_v).into();
                    c["removed_new"] = (pre_v[drawn][1] & 4 != 0).into();
                }
                Ok(())
            })
            .map(drop)
        })
        .map_err(e)?;

    let s = Arc::clone(&st);
    hooks
        .exec(RAND, move |ctx, hit| {
            let mut st = lock(&s);
            let win = match (st.remove_window, st.remove_open, st.learn_win) {
                (true, Some((i, _)), _) => Win::Remove(i),
                (_, _, Some(i)) => Win::Learn(i),
                _ => return Ok(()),
            };
            fn draws(st: &mut St, win: Win) -> Option<&mut Vec<Value>> {
                match win {
                    Win::Remove(i) => st.remove_calls[i]["draws"].as_array_mut(),
                    Win::Learn(i) => st.learn_calls[i]["draws"].as_array_mut(),
                }
            }
            let Some(d) = draws(&mut st, win) else {
                return Ok(());
            };
            d.push(json!({"cap": hit.regs.gprs[0]}));
            let at = d.len() - 1;
            let s2 = Arc::clone(&s);
            ctx.hook(hit.regs.gprs[14] & !1, move |_, hit| {
                let mut st = lock(&s2);
                if let Some(d) = draws(&mut st, win).and_then(|d| d.get_mut(at))
                    && d.get("drawn").is_none()
                {
                    d["drawn"] = hit.regs.gprs[0].into();
                }
                Ok(())
            })
            .map(drop)
        })
        .map_err(e)?;

    let s = Arc::clone(&st);
    hooks
        .exec(FORGET, move |ctx, hit| {
            let r = &hit.regs.gprs;
            let (entity, lst) = (r[0], r[1]);
            let pre = moves(&ctx.ram, lst, 8)?;
            let mut st = lock(&s);
            st.forget_calls.push(
                json!({"entity": format!("{entity:#x}"), "r2": r[2], "r3": r[3], "pre": pre}),
            );
            st.forget_open = Some((st.forget_calls.len() - 1, lst));
            st.menu_open = true;
            st.menu_frames = 0;
            st.entity = Some(entity);
            st.prompt_open = false;
            let s2 = Arc::clone(&s);
            ctx.hook(r[14] & !1, move |ctx: &Ctx, hit| {
                let mut st = lock(&s2);
                st.menu_open = false;
                if let Some((i, lst)) = st.forget_open.take() {
                    st.forget_calls[i]["returned"] = hit.regs.gprs[0].into();
                    st.forget_calls[i]["post"] = json!(moves(&ctx.ram, lst, 8)?);
                }
                Ok(())
            })
            .map(drop)
        })
        .map_err(e)?;

    let s = Arc::clone(&st);
    hooks
        .exec(EXP_PASS, move |_, _| {
            lock(&s).exp_pass += 1;
            Ok(())
        })
        .map_err(e)?;
    // call-site counters (ghidra-cli): 021830D0 bl prompt, 021830E8 bl 0216D77C, 021830F8 bl 02182A94
    for ad in [0x021830D0u32, 0x021830E8, 0x021830F8] {
        let s = Arc::clone(&st);
        hooks
            .exec(ad, move |_, _| {
                *lock(&s).entry_hits.entry(format!("{ad:#x}")).or_default() += 1;
                Ok(())
            })
            .map_err(e)?;
    }

    let mut menu_trace_held: Vec<Value> = Vec::new();
    let mut held_seen = false;
    let mut press = |keys: &[&str], held: &mut Vec<Value>| -> Result<(), String> {
        for k in keys {
            emu.keypad_update(keymask(key_by_name(k).ok_or("bad key")?))
                .map_err(e)?;
            for _ in 0..a.menu_hold {
                emu.cycle().map_err(e)?;
                held_seen = true;
                if held.len() < 400 {
                    let mut m = menu_sample(&ram, &lock(&st)).map_err(e)?;
                    if let (Some(m), Value::Object(x)) = (m.as_object_mut(), json!({"key": k})) {
                        m.extend(x);
                    }
                    held.push(m);
                }
            }
            emu.keypad_update(0).map_err(e)?;
            for _ in 0..a.menu_hold * 5 {
                emu.cycle().map_err(e)?;
            }
        }
        Ok(())
    };

    let mut forced_moves: Vec<Value> = Vec::new();
    if a.force_four_moves || a.force_pending_exp.is_some() {
        let d = ram.u32(G_DUNGEON).map_err(e)?;
        let four: [[u8; 6]; 4] = [
            [5, 0, 224, 0, 27, 0],
            [5, 0, 4, 1, 22, 0],
            [5, 0, 99, 0, 188, 2],
            [5, 0, 1, 0, 5, 0],
        ];
        for i in 0..20 {
            let ent = ram.u32(d + 0x11364 + 4 * i).map_err(e)?;
            let inf = if ent != 0 {
                ram.u32(ent + 0x70).map_err(e)?
            } else {
                0
            };
            if inf == 0 {
                continue;
            }
            let species = ram.s16(inf + 2).map_err(e)?;
            if let Some(v) = a.force_pending_exp.filter(|_| species == 158) {
                ram.write(inf + 0x1C8, &(v as u32).to_le_bytes())
                    .map_err(e)?;
                forced_moves.push(json!({"info": format!("{inf:#x}"), "forced_pending_exp": v}));
            }
            if a.force_four_moves && (species == 158 || species == 4) {
                for k in 0..8u32 {
                    let rec = four.get(k as usize).copied().unwrap_or([0; 6]); // four valid, four empty
                    ram.write(inf + 0xF4 + 6 * k, &rec).map_err(e)?;
                }
                forced_moves.push(json!({"info": format!("{inf:#x}"), "species": species,
                    "moves": moves(&ram, inf + 0xF4, 8).map_err(e)?}));
            }
        }
    }

    // One step per 120-frame tick: A on a move, A on Forget, then UP+A (Yes).
    let confirm: Vec<Vec<&str>> = vec![vec!["A"], vec!["A"], vec!["UP", "A"]];
    let menu_seq: Vec<Vec<&str>> = match a.menu_key.as_str() {
        "b" => [vec![vec!["B"]], confirm].concat(),
        "new" => [vec![vec!["DOWN"; 4]], confirm].concat(),
        _ => confirm,
    };
    let turns = parse_inputs(&a.inputs).map_err(|e| e.to_string())?;
    let mut menu_trace: Vec<Value> = Vec::new();
    for f in 0..a.frames {
        let (prompt, menu) = {
            let s = lock(&st);
            (s.prompt_open, s.menu_open)
        };
        if prompt && !menu {
            let pf = {
                let mut s = lock(&st);
                s.prompt_frames += 1;
                s.prompt_frames
            };
            if pf % 60 == 1 {
                press(&["A"], &mut menu_trace_held)?;
            }
            if pf > 1800 {
                lock(&st).prompt_open = false; // the prompt never closed: stop pressing
            }
            emu.cycle().map_err(e)?;
            continue;
        }
        if menu {
            let mf = {
                let mut s = lock(&st);
                s.menu_frames += 1;
                s.menu_frames
            };
            if mf % 10 == 0 && menu_trace.len() < 400 {
                menu_trace.push(menu_sample(&ram, &lock(&st)).map_err(e)?);
            }
            if mf % 120 == 1 {
                let step = menu_seq[(mf / 120) as usize % menu_seq.len()].clone();
                press(&step, &mut menu_trace_held)?;
            }
            if mf > 3000 {
                lock(&st).menu_open = false; // menu never returned: stop driving it
            }
            emu.cycle().map_err(e)?;
            continue;
        }
        if let Some(&mask) = turns.get(&f) {
            emu.keypad_update(mask).map_err(e)?;
        }
        emu.cycle().map_err(e)?;
    }

    let st = lock(&st);
    let learnset_levels: BTreeSet<i64> = learnset
        .as_ref()
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(|x| x[1].as_i64()).collect())
        .unwrap_or_default();
    let species_seen: BTreeSet<i64> = st
        .loop_calls
        .iter()
        .filter_map(|c| c["pre"]["species"].as_i64())
        .collect();
    let mut loop_calls = st.loop_calls.clone();
    let mut checks = Vec::new();
    for c in &mut loop_calls {
        let (pre, post) = (c["pre"].clone(), c["post"].clone());
        let n = |v: &Value, k: &str| v[k].as_i64().unwrap_or(0);
        if post.is_null() || n(&post, "level") <= n(&pre, "level") {
            continue;
        }
        let gained: Vec<i64> = (n(&pre, "level") + 1..=n(&post, "level")).collect();
        let recs = levels.get(&n(&pre, "species"));
        let Some(recs) = recs.filter(|r| n(&post, "level") <= r.len() as i64) else {
            c["check"] = json!({"gained": gained, "error": "no record", "match": false});
            checks.push(false);
            continue;
        };
        let rows: Vec<Value> = gained
            .iter()
            .map(|&l| json!({"level": l, "record_index": l - 1, "exp_threshold": recs[(l - 1) as usize][0]}))
            .collect();
        let sums: Vec<i64> = (0..6)
            .map(|k| gained.iter().map(|&l| recs[(l - 1) as usize][k]).sum())
            .collect();
        let (hp_gain, gains) = (sums[1], &sums[2..6]);
        let d_max = n(&post, "maxhp") - n(&pre, "maxhp");
        let exp_max = (n(&pre, "maxhp") + hp_gain).min(HP_CAP) - n(&pre, "maxhp");
        let d_hp = n(&post, "hp") - n(&pre, "hp");
        let exp_hp = (n(&pre, "hp") + hp_gain).min(n(&post, "maxhp")) - n(&pre, "hp");
        let stat = |v: &Value, i: usize| v["stats"][i].as_i64().unwrap_or(0);
        let stat_exp: Vec<i64> = (0..4)
            .map(|i| (stat(&pre, i) + gains[i]).min(STAT_CAP) - stat(&pre, i))
            .collect();
        let stat_got: Vec<i64> = (0..4).map(|i| stat(&post, i) - stat(&pre, i)).collect();
        let want_level = (1..=recs.len().min(100) as i64)
            .filter(|&l| recs[(l - 1) as usize][0] <= n(&pre, "exp"))
            .chain([n(&pre, "level")])
            .max()
            .unwrap_or(0);
        let ok = d_max == exp_max
            && d_hp == exp_hp
            && stat_got == stat_exp
            && want_level == n(&post, "level");
        c["check"] = json!({"gained": gained, "records": rows, "level_expected": want_level,
            "level_got": n(&post, "level"), "maxhp_delta": [d_max, exp_max], "hp_delta": [d_hp, exp_hp],
            "stat_delta": [stat_got, stat_exp], "match": ok});
        checks.push(ok);
    }
    let summary = json!({"loop_calls": loop_calls.len(), "level_gaining_calls": checks.len(),
        "all_match": !checks.is_empty() && checks.iter().all(|&c| c),
        "learn_calls": st.learn_calls.len(), "remove_calls": st.remove_calls.len(),
        "remove_draws": st.remove_calls.iter().map(|c| c["draws"].clone()).collect::<Vec<_>>(),
        "forget_calls": st.forget_calls.len(),
        "forget_returns": st.forget_calls.iter().map(|c| c["returned"].clone()).collect::<Vec<_>>(),
        "exp_pass": st.exp_pass, "species_seen": species_seen});
    let mut res = json!({"forced_nonteam": a.force_nonteam, "menu_key": a.menu_key,
        "loop_calls": loop_calls, "learn_calls": st.learn_calls, "remove_calls": st.remove_calls,
        "forget_calls": st.forget_calls, "exp_pass": st.exp_pass, "turns_frames": a.frames,
        "entry_hits": st.entry_hits,
        "forced_four_moves": if forced_moves.is_empty() { Value::Null } else { forced_moves.into() },
        "menu_trace": menu_trace, "learnset_levels": learnset_levels, "summary": summary});
    if held_seen {
        res["menu_trace_held"] = menu_trace_held.into();
    }
    if st.forced_moves_calls > 0 {
        res["forced_moves_calls"] = st.forced_moves_calls.into();
    }
    if let Some(n) = st.forced_exp_calls {
        res["forced_exp_calls"] = n.into();
    }
    std::fs::write(
        &a.out,
        serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("{}: {e}", a.out.display()))?;
    println!("{}", res["summary"]);
    Ok(())
}
