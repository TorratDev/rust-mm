//! #351 U2: global-LCG steps per caller between two RunFractionalTurn_Async rows. The port of
//! `verification/v7-trace/rng_turn_callers.py` to dust (#662).
//!
//! Starts from `--state`, a dust state at the first floor (the Python probe boots there with
//! boot_to_dungeon.txt; DeSmuME states do not load in dust), plays turn_inputs.txt and, for
//! each pair of trigger hits (021411BC, gDungeon != 0), writes one JSON line: frame delta,
//! sPRNGState step count, steps counted from Rand32Bit hits (2 per call), frame-routine hits
//! (02018ACC), reseeds and the steps per outer caller lr. Rand32Bit lr inside RandInt/RandRange
//! is resolved to their own caller lr. The summary goes to stderr.
//!
//! Usage: rng_turn_callers ROM OUT.jsonl --state STATE [--frames N] [--firmware FW] [--inputs DIR]

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rescue_emu_probe::{
    Emu, G_DUNGEON, G_DUNGEON_RNG, LaunchOptions, LcgClock, S_PRNG, SessionOptions, TRIGGER,
    parse_inputs,
};
use serde_json::{Value, json};

const RAND32: u32 = 0x0201_198C;
const RANDINT: u32 = 0x0201_1968;
const RANDRANGE: u32 = 0x0201_1924;
const SEED_A: u32 = 0x0201_18EC; // sPRNGState writers other than the step
const SEED_B: u32 = 0x0201_19D8;
const FRAME_FN: u32 = 0x0201_8ACC;
const RANDINT_END: u32 = 0x0201_198C;
const RANDRANGE_END: u32 = 0x0201_1968;

type Res<T> = Result<T, String>;

#[derive(Default)]
struct St {
    ri: u32,
    rr: u32,
    callers: BTreeMap<String, u64>,
    r32: u64,
    frame_fn: u64,
    seeds: u64,
    frame: u32,
    prev: Option<(u32, u32, u32)>,
    rows: Vec<Value>,
}

fn steps_to(a: u32, b: u32, limit: u64) -> Option<u64> {
    LcgClock::new(a).advance_to(b, limit)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("rng_turn_callers: {e}");
        std::process::exit(1);
    }
}

fn run() -> Res<()> {
    let mut pos = Vec::new();
    let (mut frames, mut state, mut firmware) = (3000u32, None, None);
    let mut inputs = PathBuf::from("verification/v7-trace");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut val = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--frames" => frames = val()?.parse().map_err(|e| format!("--frames: {e}"))?,
            "--state" => state = Some(PathBuf::from(val()?)),
            "--firmware" => firmware = Some(PathBuf::from(val()?)),
            "--inputs" => inputs = val()?.into(),
            _ => pos.push(arg),
        }
    }
    let usage = "usage: rng_turn_callers ROM OUT.jsonl --state STATE [--frames N] [--firmware FW] [--inputs DIR]";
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
    if emu.ram().u32(G_DUNGEON).map_err(e)? == 0 {
        return Err("no dungeon in --state".into());
    }
    let turns = parse_inputs(inputs.join("turn_inputs.txt")).map_err(|e| e.to_string())?;
    let st = Arc::new(Mutex::new(St::default()));

    let s = Arc::clone(&st);
    emu.register_exec(RANDRANGE, move |_, hit| {
        s.lock().unwrap().rr = hit.regs.gprs[14];
        Ok(())
    })
    .map_err(e)?;
    let s = Arc::clone(&st);
    emu.register_exec(RANDINT, move |_, hit| {
        let mut s = s.lock().unwrap();
        let l = hit.regs.gprs[14];
        s.ri = if (RANDRANGE..RANDRANGE_END).contains(&l) {
            s.rr
        } else {
            l
        };
        Ok(())
    })
    .map_err(e)?;
    let s = Arc::clone(&st);
    emu.register_exec(RAND32, move |ram, hit| {
        if ram.u32(G_DUNGEON)? == 0 {
            return Ok(());
        }
        let mut s = s.lock().unwrap();
        let l = hit.regs.gprs[14];
        let c = if (RANDINT..RANDINT_END).contains(&l) {
            s.ri
        } else {
            l
        };
        *s.callers.entry(format!("{c:08X}")).or_default() += 2;
        s.r32 += 1;
        Ok(())
    })
    .map_err(e)?;
    let s = Arc::clone(&st);
    emu.register_exec(FRAME_FN, move |ram, _| {
        if ram.u32(G_DUNGEON)? != 0 {
            s.lock().unwrap().frame_fn += 1;
        }
        Ok(())
    })
    .map_err(e)?;
    for addr in [SEED_A, SEED_B] {
        let s = Arc::clone(&st);
        emu.register_exec(addr, move |ram, _| {
            if ram.u32(G_DUNGEON)? != 0 {
                s.lock().unwrap().seeds += 1;
            }
            Ok(())
        })
        .map_err(e)?;
    }
    let s = Arc::clone(&st);
    emu.register_exec(TRIGGER, move |ram, _| {
        if ram.u32(G_DUNGEON)? == 0 {
            return Ok(());
        }
        let (gs, d) = (ram.u32(S_PRNG)?, ram.u32(G_DUNGEON_RNG)?);
        let mut s = s.lock().unwrap();
        let frame = s.frame;
        if let Some((pf, ps, pd)) = s.prev {
            let row = json!({"frame": frame, "dFrame": i64::from(frame) - i64::from(pf),
                "lcgSteps": steps_to(ps, gs, 100_000), "countedSteps": 2 * s.r32,
                "frameFnHits": s.frame_fn, "reseeds": s.seeds,
                "dungeonSteps": steps_to(pd, d, 100_000), "callers": s.callers});
            s.rows.push(row);
        }
        s.prev = Some((frame, gs, d));
        s.callers.clear();
        (s.r32, s.frame_fn, s.seeds) = (0, 0, 0);
        Ok(())
    })
    .map_err(e)?;

    for f in 0..frames {
        st.lock().unwrap().frame = f;
        if let Some(&m) = turns.get(&f) {
            emu.keypad_update(m).map_err(e)?;
        }
        emu.cycle().map_err(e)?;
    }
    let s = st.lock().unwrap();
    let mut o = std::io::BufWriter::new(std::fs::File::create(&out).map_err(|e| e.to_string())?);
    let mut tot: BTreeMap<String, u64> = BTreeMap::new();
    for r in &s.rows {
        writeln!(o, "{r}").map_err(|e| e.to_string())?;
        for (k, v) in r["callers"].as_object().unwrap() {
            *tot.entry(k.clone()).or_default() += v.as_u64().unwrap();
        }
    }
    o.flush().map_err(|e| e.to_string())?;
    let eq = s
        .rows
        .iter()
        .filter(|r| r["lcgSteps"] == r["countedSteps"])
        .count();
    eprintln!(
        "{}",
        json!({"pairs": s.rows.len(), "lcgEqCounted": eq, "totals": tot})
    );
    Ok(())
}
