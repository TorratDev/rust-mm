//! Per-frame global RNG probe (#159 P1), the port of `verification/v7-trace/rng_per_frame.py`
//! to dust (#662).
//!
//! Logs, for every emulated frame, the global LCG state (sPRNGState, 020DF704), the number of
//! hits on the frame routine (MainLoops_RunFrameActions, 0201F268), the callers of Rand32Bit
//! (0201198C) and the conditional flag word read at 02018B24. JSON Lines, one object per frame,
//! sorted keys, as the Python probe writes them.
//!
//! Modes as in the Python probe: `windows` (default; from `--state`, a dust state at the
//! dungeon, or a boot), `plain` and `boot-hold`. dust steps the LCG on another frame schedule
//! than DeSmuME, so compare the step sequence (steps per frame, callers), not the frames.
//!
//! Usage: rng_per_frame ROM OUT [--mode windows|plain|boot-hold] [--frames N] [--state FILE]
//!        [--hold none|A|SELECT] [--firmware FW] [--inputs DIR]

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rescue_emu_probe::{
    Emu, G_DUNGEON, LaunchOptions, LcgClock, Ram, S_PRNG, SessionOptions, keymask, keys,
    parse_inputs,
};
use serde_json::{Value, json};

const FRAME_ROUTINE: u32 = 0x0201_F268; // MainLoops_RunFrameActions
const RAND32: u32 = 0x0201_198C; // Rand32Bit
const FLAG_PTR: u32 = 0x0201_8B24; // literal: pointer to the flag word tested with 0xC2
// Frames after the dungeon starts: (frame, key). Idle, A held, idle, Select held, idle.
const WINDOWS: [(u32, u32); 5] = [
    (0, 0),
    (300, keys::A),
    (600, 0),
    (900, keys::SELECT),
    (1200, 0),
];
const WINDOW_LENGTH: u32 = 1500;
// Boot frames where the frame routine runs in DeSmuME (#159 P4): [start, end).
const BOOT_HOLD: (u32, u32) = (2418, 2562);

#[derive(Default)]
struct Counts {
    hits: u64,
    callers: BTreeMap<String, u64>,
}

type Res<T> = Result<T, String>;

fn main() {
    if let Err(e) = run() {
        eprintln!("rng_per_frame: {e}");
        std::process::exit(1);
    }
}

fn run() -> Res<()> {
    let mut pos = Vec::new();
    let (mut mode, mut frames, mut state, mut hold, mut firmware) =
        ("windows".to_owned(), None, None, "none".to_owned(), None);
    let mut inputs = PathBuf::from("verification/v7-trace");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut val = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--mode" => mode = val()?,
            "--frames" => frames = Some(val()?.parse::<u32>().map_err(|e| e.to_string())?),
            "--state" => state = Some(PathBuf::from(val()?)),
            "--hold" => hold = val()?,
            "--firmware" => firmware = Some(PathBuf::from(val()?)),
            "--inputs" => inputs = val()?.into(),
            _ => pos.push(arg),
        }
    }
    let [rom, out] = <[String; 2]>::try_from(pos).map_err(|_| {
        "usage: rng_per_frame ROM OUT [--mode windows|plain|boot-hold] [--frames N] [--state FILE] [--hold none|A|SELECT] [--firmware FW] [--inputs DIR]".to_owned()
    })?;
    if !["windows", "plain", "boot-hold"].contains(&mode.as_str()) {
        return Err(format!("bad --mode {mode}"));
    }
    let frames = frames.unwrap_or(if mode == "boot-hold" { 2600 } else { 27000 });
    if state.is_some() && mode != "windows" {
        return Err("--state is only for windows mode".into());
    }
    if hold != "none" && mode != "boot-hold" {
        return Err("--hold is only for boot-hold mode".into());
    }
    let held = match hold.as_str() {
        "none" => 0,
        "A" => keymask(keys::A),
        "SELECT" => keymask(keys::SELECT),
        _ => return Err(format!("bad --hold {hold}")),
    };

    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(|e| e.to_string())?;
    let e = |e: rescue_emu_probe::Error| e.to_string();
    let mut out_file =
        std::io::BufWriter::new(std::fs::File::create(&out).map_err(|e| e.to_string())?);
    let mut write =
        |obj: Value| -> Res<()> { writeln!(out_file, "{obj}").map_err(|e| e.to_string()) };
    let ram = emu.ram();
    let boot_inputs =
        || parse_inputs(inputs.join("boot_to_dungeon.txt")).map_err(|e| e.to_string());

    // dust: exec hooks registered before a state load may not fire, so load first.
    if let Some(state) = &state {
        emu.load_state(state).map_err(e)?;
    }
    let counts = Arc::new(Mutex::new(Counts::default()));
    let c = Arc::clone(&counts);
    emu.register_exec(FRAME_ROUTINE, move |_, _| {
        c.lock().unwrap().hits += 1;
        Ok(())
    })
    .map_err(e)?;
    let c = Arc::clone(&counts);
    emu.register_exec(RAND32, move |_, hit| {
        let key = format!("{:#x}", hit.regs.gprs[14]);
        *c.lock().unwrap().callers.entry(key).or_default() += 1;
        Ok(())
    })
    .map_err(e)?;

    let log = |ram: &Ram, frame: u32, phase: &str| -> Res<Value> {
        let flag_at = ram.u32(FLAG_PTR).map_err(e)?;
        let flag = if flag_at != 0 {
            let b = ram.bytes(flag_at, 2).map_err(e)?;
            json!(format!("{:02x}{:02x}", b[0], b[1]))
        } else {
            Value::Null
        };
        let mut c = counts.lock().unwrap();
        let row = json!({"f": frame, "ph": phase, "s": ram.u32(S_PRNG).map_err(e)?,
                         "hits": c.hits, "r32": c.callers, "flag": flag});
        *c = Counts::default();
        Ok(row)
    };

    match mode.as_str() {
        "plain" => {
            let boot = boot_inputs()?;
            for f in 0..frames {
                if let Some(&m) = boot.get(&f) {
                    emu.keypad_update(m).map_err(e)?;
                }
                emu.cycle().map_err(e)?;
                write(log(&ram, f, "boot")?)?;
            }
            write(json!({"ev": "end", "frames": frames}))?;
        }
        "boot-hold" => {
            let boot = boot_inputs()?;
            let (lo, hi) = BOOT_HOLD;
            let mut hist: BTreeMap<&str, BTreeMap<String, u64>> = ["before", "hold", "after"]
                .map(|w| (w, BTreeMap::new()))
                .into();
            let (mut cur, mut prev) = (0, None);
            for f in 0..frames {
                if let Some(&m) = boot.get(&f) {
                    cur = m;
                }
                if boot.contains_key(&f) || f == lo || f == hi {
                    // Keys change only at scripted frames and at the hold edges.
                    let keypad = cur | if (lo..hi).contains(&f) { held } else { 0 };
                    emu.keypad_update(keypad).map_err(e)?;
                }
                emu.cycle().map_err(e)?;
                let state = ram.u32(S_PRNG).map_err(e)?;
                if let Some(prev) = prev {
                    let k = LcgClock::new(prev).advance_to(state, 50);
                    let window = if f < lo {
                        "before"
                    } else if f < hi {
                        "hold"
                    } else {
                        "after"
                    };
                    let key = k.map_or("none".to_owned(), |k| k.to_string());
                    *hist.get_mut(window).unwrap().entry(key).or_default() += 1;
                }
                prev = Some(state);
                write(log(&ram, f, "boot")?)?;
            }
            write(json!({"ev": "steps", "hold": hold, "window": [lo, hi], "hist": hist}))?;
            write(json!({"ev": "end", "frames": frames}))?;
        }
        _ => {
            let dungeon_at = match &state {
                Some(state) => {
                    let name = state.file_name().map(|n| n.to_string_lossy().into_owned());
                    write(json!({"ev": "state", "file": name}))?;
                    0
                }
                None => {
                    let boot = boot_inputs()?;
                    let mut f = 0;
                    loop {
                        if let Some(&m) = boot.get(&f) {
                            emu.keypad_update(m).map_err(e)?;
                        }
                        emu.cycle().map_err(e)?;
                        if f % 10 == 0 && ram.u32(G_DUNGEON).map_err(e)? != 0 {
                            break f;
                        }
                        write(log(&ram, f, "boot")?)?;
                        f += 1;
                        if f >= frames {
                            return Err("no dungeon reached within --frames".into());
                        }
                    }
                }
            };
            write(json!({"ev": "dungeon", "f": dungeon_at}))?;
            let windows: BTreeMap<u32, u32> = WINDOWS
                .iter()
                .map(|&(f, k)| (f, if k == 0 { 0 } else { keymask(k) }))
                .collect();
            for rel in 0..WINDOW_LENGTH {
                if let Some(&m) = windows.get(&rel) {
                    emu.keypad_update(m).map_err(e)?;
                }
                emu.cycle().map_err(e)?;
                write(log(&ram, rel, "dungeon")?)?;
            }
            write(json!({"ev": "end", "frames": WINDOW_LENGTH}))?;
        }
    }
    out_file.flush().map_err(|e| e.to_string())?;
    Ok(())
}
