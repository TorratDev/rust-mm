//! #193 P1/P3 runtime probe: per-RunMonsterAI RNG counts and weighted-pick check. The port of
//! `verification/v7-trace/ai_rng_probe.py` to dust (#662).
//!
//! Starts from `--state`, a dust state at the first floor (the Python probe boots there with
//! boot_to_dungeon.txt; DeSmuME states do not load in dust), and plays turn_inputs.txt.
//! Observe mode: hooks RunMonsterAI entry (02188030) and credits each RNG entry hit to the
//! active call; the call closes when its caller's return address is reached.
//! --force: at 02193260 (r0 = DungeonRandInt(total) result) replaces the roll with a scheduled
//! boundary value and records the index chosen (r4 at 021932D0) against both rules. Weights:
//! 5 entries of 8 bytes at sp+0x24 (byte 0 = flag, word +4 = weight).
//!
//! Usage: ai_rng_probe ROM OUT.json --state STATE [--force] [--turn-frames 4700]
//!        [--firmware FW] [--inputs DIR]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rescue_emu_probe::rng::{register_exec_in_hook, remove_hook, set_reg};
use rescue_emu_probe::{
    Emu, G_DUNGEON_RNG, HookId, LaunchOptions, LcgClock, Ram, S_PRNG, SessionOptions, parse_inputs,
};
use serde_json::{Value, json};

const RUN_MONSTER_AI: u32 = 0x0218_8030;
const RNG: [(u32, &str); 6] = [
    (0x0219_D058, "DungeonRandInt"),
    (0x0219_D07C, "DungeonRand16Bit"),
    (0x0219_D014, "DungeonRandRange"),
    (0x0219_CFCC, "DungeonRandOutcome"),
    (0x0219_CFF0, "DungeonRandOutcome_2"),
    (0x0201_198C, "Rand32Bit"),
];
const ROLL: u32 = 0x0219_3260;
const PICK: u32 = 0x0219_32D0;

type Res<T> = Result<T, String>;

struct Call {
    sp: u32,
    beh: u8,
    p6: u8,
    lcg_start: u32,
    glcg_start: u32,
    lcg_end: u32,
    glcg_end: u32,
    hits: BTreeMap<&'static str, u64>,
    caps: Vec<u32>,
}

struct Pick {
    entries: Vec<(u8, u32)>,
    total: u32,
    roll: u32,
    cum: Vec<Option<u64>>,
    got: Option<u32>,
}

#[derive(Default)]
struct St {
    active: Option<Call>,
    calls: Vec<Call>,
    closers: BTreeSet<u32>,
    closer_hooks: Vec<HookId>,
    errors: Vec<String>,
    picks: Vec<Pick>,
    fcount: usize,
    enters: u64,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("ai_rng_probe: {e}");
        std::process::exit(1);
    }
}

fn close(st: &Mutex<St>, ram: &Ram, sp: u32) -> rescue_emu_probe::Result<()> {
    let mut s = st.lock().unwrap();
    let Some(c) = &s.active else { return Ok(()) };
    if sp < c.sp {
        return Ok(());
    }
    let mut c = s.active.take().unwrap();
    c.lcg_end = ram.u32(G_DUNGEON_RNG)?;
    c.glcg_end = ram.u32(S_PRNG)?;
    s.calls.push(c);
    Ok(())
}

fn run() -> Res<()> {
    let mut pos = Vec::new();
    let (mut force, mut turn_frames, mut state, mut firmware) = (false, 4700u32, None, None);
    let mut inputs = PathBuf::from("verification/v7-trace");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut val = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--force" => force = true,
            "--turn-frames" => {
                turn_frames = val()?.parse().map_err(|e| format!("--turn-frames: {e}"))?
            }
            "--state" => state = Some(PathBuf::from(val()?)),
            "--firmware" => firmware = Some(PathBuf::from(val()?)),
            "--inputs" => inputs = val()?.into(),
            _ => pos.push(arg),
        }
    }
    let usage = "usage: ai_rng_probe ROM OUT.json --state STATE [--force] [--turn-frames N] [--firmware FW] [--inputs DIR]";
    let [rom, out] = <[String; 2]>::try_from(pos).map_err(|_| usage.to_owned())?;
    let state = state.ok_or(usage)?;
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(|e| e.to_string())?;
    let e = |e: rescue_emu_probe::Error| e.to_string();
    emu.load_state(&state).map_err(e)?;
    let dungeon_frame = emu.block_on(emu.session().status()).map_err(e)?.frame;
    let st = Arc::new(Mutex::new(St::default()));

    let s = Arc::clone(&st);
    emu.register_exec(RUN_MONSTER_AI, move |ram, hit| {
        let r = &hit.regs.gprs;
        let (ent, lr, sp) = (r[0], r[14] & !1, r[13]);
        let info = ram.u32(ent + 0x70)?;
        let call = Call {
            sp,
            beh: ram.u8(info + 0x98)?,
            p6: ram.u8(info + 6)?,
            lcg_start: ram.u32(G_DUNGEON_RNG)?,
            glcg_start: ram.u32(S_PRNG)?,
            lcg_end: 0,
            glcg_end: 0,
            hits: BTreeMap::new(),
            caps: Vec::new(),
        };
        let mut g = s.lock().unwrap();
        g.enters += 1;
        g.active = Some(call);
        if g.closers.insert(lr) {
            // As the Python probe: hook the return address the first time it is seen.
            let s2 = Arc::clone(&s);
            let id = register_exec_in_hook(ram, lr, move |ram, hit| {
                if let Err(err) = close(&s2, ram, hit.regs.gprs[13]) {
                    s2.lock().unwrap().errors.push(err.to_string());
                }
            })?;
            g.closer_hooks.push(id);
        }
        Ok(())
    })
    .map_err(e)?;
    for (addr, name) in RNG {
        let s = Arc::clone(&st);
        emu.register_exec(addr, move |_, hit| {
            let mut g = s.lock().unwrap();
            if let Some(c) = &mut g.active {
                *c.hits.entry(name).or_default() += 1;
                if name == "DungeonRandInt" {
                    c.caps.push(hit.regs.gprs[0]);
                }
            }
            Ok(())
        })
        .map_err(e)?;
    }
    if force {
        let s = Arc::clone(&st);
        emu.register_exec(ROLL, move |ram, hit| {
            let mut g = s.lock().unwrap();
            if g.active.is_none() {
                return Ok(());
            }
            let sp = hit.regs.gprs[13];
            let mut entries = Vec::new();
            for i in 0..5 {
                entries.push((ram.u8(sp + 0x24 + 8 * i)?, ram.u32(sp + 0x24 + 8 * i + 4)?));
            }
            let (mut cum, mut t) = (Vec::new(), 0u64);
            for &(fl, w) in &entries {
                let on = fl != 0 && w != 0;
                if on {
                    t += u64::from(w);
                }
                cum.push(on.then_some(t));
            }
            let tot = i64::from(hit.regs.gprs[5]); // total passed to DungeonRandInt (r5)
            let mut cands: BTreeSet<i64> = [0, tot - 1].into();
            for c in cum.iter().flatten() {
                for x in [*c as i64 - 1, *c as i64, *c as i64 + 1] {
                    cands.insert(x.max(0).min(tot - 1));
                }
            }
            let cands: Vec<i64> = cands.into_iter().collect();
            let roll = cands[g.fcount % cands.len()] as u32;
            g.fcount += 1;
            set_reg(ram, 0, roll)?;
            g.picks.push(Pick {
                entries,
                total: tot as u32,
                roll,
                cum,
                got: None,
            });
            Ok(())
        })
        .map_err(e)?;
        let s = Arc::clone(&st);
        emu.register_exec(PICK, move |_, hit| {
            if let Some(p) = s
                .lock()
                .unwrap()
                .picks
                .last_mut()
                .filter(|p| p.got.is_none())
            {
                p.got = Some(hit.regs.gprs[4]);
            }
            Ok(())
        })
        .map_err(e)?;
    }

    let turns = parse_inputs(inputs.join("turn_inputs.txt")).map_err(|e| e.to_string())?;
    // The Python probe's first turn frame is t = 1 (it finds the dungeon after frame 0's cycle).
    let mut t = 1;
    loop {
        if let Some(&m) = turns.get(&t) {
            emu.keypad_update(m).map_err(e)?;
        }
        if t >= turn_frames {
            break;
        }
        emu.cycle().map_err(e)?;
        t += 1;
    }
    let mut g = st.lock().unwrap();
    for id in std::mem::take(&mut g.closer_hooks) {
        remove_hook(&emu, id).map_err(e)?;
    }
    if let Some(err) = g.errors.first() {
        return Err(err.clone());
    }

    let mut s: BTreeMap<&str, Value> = BTreeMap::new();
    let mut beh: BTreeMap<String, u64> = BTreeMap::new();
    let mut p6: BTreeMap<String, u64> = BTreeMap::new();
    let mut draws: BTreeMap<String, u64> = BTreeMap::new();
    let mut other: BTreeMap<String, u64> = BTreeMap::new();
    let mut extra: BTreeMap<String, u64> = BTreeMap::new();
    let (mut ok, mut bad, mut glcg) = (0u64, 0u64, 0u64);
    for c in &g.calls {
        *beh.entry(c.beh.to_string()).or_default() += 1;
        *p6.entry(c.p6.to_string()).or_default() += 1;
        let n = c.hits.get("DungeonRandInt").copied().unwrap_or(0);
        *draws.entry(n.to_string()).or_default() += 1;
        let n16 = c.hits.get("DungeonRand16Bit").copied().unwrap_or(0);
        if LcgClock::new(c.lcg_start).advance_to(c.lcg_end, 100) == Some(n16) {
            ok += 1;
        } else {
            bad += 1;
        }
        if c.glcg_start != c.glcg_end {
            glcg += 1;
        }
        for (k, v) in &c.hits {
            if !["DungeonRandInt", "DungeonRand16Bit"].contains(k) {
                *other.entry((*k).to_owned()).or_default() += v;
            }
        }
        if n16 != n {
            *other.entry("16bit!=int".into()).or_default() += 1;
        }
        let key = c
            .caps
            .iter()
            .skip(1)
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        if !key.is_empty() {
            *extra.entry(key).or_default() += 1;
        }
    }
    s.insert("calls", json!(g.calls.len()));
    s.insert("beh", json!(beh));
    s.insert("p6", json!(p6));
    s.insert("draws_per_call", json!(draws));
    s.insert("lcg_steps_ok", json!(ok));
    s.insert("lcg_steps_bad", json!(bad));
    s.insert("global_lcg_changed", json!(glcg));
    s.insert("other_hits", json!(other));
    s.insert("first_cap_is_total", Value::Null);
    s.insert("extra_caps", json!(extra));
    s.insert("act_changes", json!({}));
    let mut out_v = json!({"dungeon_frame": dungeon_frame, "last_frame": dungeon_frame + u64::from(t),
        "force": force, "enters": g.enters, "summary": s});
    if force {
        let (mut ok_new, mut ok_old, mut n) = (0, 0, 0);
        let mut bad = Vec::new();
        let pick_json = |p: &Pick| {
            json!({"entries": p.entries.iter().map(|&(f, w)| json!([f, w])).collect::<Vec<_>>(),
                   "total": p.total, "roll": p.roll, "cum": p.cum, "got": p.got})
        };
        for p in &g.picks {
            let Some(got) = p.got else { continue };
            n += 1;
            let roll = u64::from(p.roll);
            let exp_new = p.cum.iter().position(|c| c.is_some_and(|c| c >= roll));
            let exp_old = p.cum.iter().position(|c| c.is_some_and(|c| roll < c));
            ok_new += u32::from(Some(got as usize) == exp_new);
            ok_old += u32::from(Some(got as usize) == exp_old);
            if Some(got as usize) != exp_new {
                bad.push(pick_json(p));
            }
        }
        let layouts: BTreeSet<Vec<(u8, u32)>> = g.picks.iter().map(|p| p.entries.clone()).collect();
        out_v["force_summary"] = json!({"picks": n, "match_ge_rule": ok_new, "match_lt_rule": ok_old,
            "layouts": layouts.len(), "mismatches_first5": bad.into_iter().take(5).collect::<Vec<_>>(),
            "layout_list": layouts.iter().map(|l| l.iter().map(|&(f, w)| json!([f, w])).collect::<Vec<_>>()).collect::<Vec<_>>()});
    }
    let text = serde_json::to_string_pretty(&out_v).map_err(|e| e.to_string())?;
    std::fs::write(&out, text).map_err(|e| e.to_string())
}
