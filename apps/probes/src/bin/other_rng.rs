//! OtherRandom16 probe (#169 P1), the port of `verification/v7-trace/other_rng.py` to dust
//! (#662).
//!
//! Boots with the harness boot inputs (boot_to_dungeon.txt) and hooks OtherRandom16
//! (02023B9C): at entry it logs the state (u16 at 020E03F4) and the caller (lr); at 02023BB8
//! (after the final ldrh) the state and r0, the return value. JSON Lines, sorted keys.
//!
//! With --inject F, a forced call replaces the wait for a natural caller: at the first hit of
//! the frame routine (0201F268) at or after frame F the registers are saved, then
//! OtherRandom16 is called CALLS times with LR = the hook address, first from the live state,
//! then with the state forced to 0xFFFF; the registers and the state word are restored. This is
//! a forced call, not a natural caller.
//!
//! Usage: other_rng ROM OUT [--frames N] [--inject F] [--firmware FW] [--inputs DIR]

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rescue_emu_probe::rng::{set_reg, write_u16};
use rescue_emu_probe::{Emu, LaunchOptions, Ram, SessionOptions, parse_inputs};
use serde_json::{Value, json};

const ENTRY: u32 = 0x0202_3B9C; // OtherRandom16
const EXIT: u32 = 0x0202_3BB8; // after `ldrh` at 02023BB4: r0 is the return value
const STATE: u32 = 0x020E_03F4; // gOtherRngState (u16)
const FRAME: u32 = 0x0201_F268; // MainLoops_RunFrameActions, hit once per frame
const SEEDS: [Option<u16>; 2] = [None, Some(0xFFFF)]; // None = the live state
const CALLS: u32 = 4;

type Res<T> = Result<T, String>;

#[derive(Default)]
struct Inject {
    done: bool,
    queue: VecDeque<Option<u16>>,
    saved: Option<(Vec<u32>, u32)>, // r0-r14, cpsr
    left: u32,
    live: u16,
}

#[derive(Default)]
struct Shared {
    frame: u32,
    lines: Vec<Value>,
    inj: Inject,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("other_rng: {e}");
        std::process::exit(1);
    }
}

fn run() -> Res<()> {
    let mut pos = Vec::new();
    let (mut frames, mut inject, mut firmware) = (2700u32, -1i64, None);
    let mut inputs = PathBuf::from("verification/v7-trace");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut val = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--frames" => frames = val()?.parse().map_err(|e| format!("--frames: {e}"))?,
            "--inject" => inject = val()?.parse().map_err(|e| format!("--inject: {e}"))?,
            "--firmware" => firmware = Some(PathBuf::from(val()?)),
            "--inputs" => inputs = val()?.into(),
            _ => pos.push(arg),
        }
    }
    let [rom, out] = <[String; 2]>::try_from(pos).map_err(|_| {
        "usage: other_rng ROM OUT [--frames N] [--inject F] [--firmware FW] [--inputs DIR]"
            .to_owned()
    })?;
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(|e| e.to_string())?;
    let e = |e: rescue_emu_probe::Error| e.to_string();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let state = |ram: &Ram| ram.u16(STATE);

    let s = Arc::clone(&shared);
    emu.register_exec(ENTRY, move |ram, hit| {
        let st = state(ram)?;
        let mut s = s.lock().unwrap();
        let f = s.frame;
        s.lines
            .push(json!({"ev": "in", "f": f, "lr": format!("{:#x}", hit.regs.gprs[14]), "s": st}));
        Ok(())
    })
    .map_err(e)?;
    let s = Arc::clone(&shared);
    emu.register_exec(EXIT, move |ram, hit| {
        let st = state(ram)?;
        let mut s = s.lock().unwrap();
        let f = s.frame;
        s.lines
            .push(json!({"ev": "out", "f": f, "r0": hit.regs.gprs[0], "s": st}));
        Ok(())
    })
    .map_err(e)?;
    let s = Arc::clone(&shared);
    emu.register_exec(FRAME, move |ram, hit| {
        let mut guard = s.lock().unwrap();
        let Shared { frame, lines, inj } = &mut *guard;
        if inject < 0 || inj.done || i64::from(*frame) < inject {
            return Ok(());
        }
        let r = &hit.regs.gprs;
        if inj.saved.is_none() {
            inj.saved = Some((r[..15].to_vec(), hit.regs.cpsr));
            inj.live = state(ram)?;
            inj.queue = SEEDS.into();
            lines.push(json!({"ev": "inject", "f": *frame, "cpsr": hit.regs.cpsr, "pc": r[15]}));
        } else if inj.left != 0 {
            lines.push(json!({"ev": "ret", "r0": r[0], "s": state(ram)?, "pc": r[15]}));
        }
        if inj.left == 0 {
            let Some(seed) = inj.queue.pop_front() else {
                let (regs, cpsr) = inj.saved.clone().unwrap();
                for (n, v) in (0u32..).zip(regs) {
                    set_reg(ram, n, v)?;
                }
                set_reg(ram, 16, cpsr)?;
                set_reg(ram, 15, FRAME)?; // resume at the hooked instruction
                write_u16(ram, STATE, inj.live)?;
                inj.done = true;
                lines.push(json!({"ev": "restored", "s": state(ram)?}));
                return Ok(());
            };
            write_u16(ram, STATE, seed.unwrap_or(inj.live))?;
            inj.left = CALLS;
            lines.push(json!({"ev": "seed", "s": state(ram)?}));
        }
        inj.left -= 1;
        set_reg(ram, 14, FRAME)?;
        set_reg(ram, 15, ENTRY)?;
        Ok(())
    })
    .map_err(e)?;

    let boot = parse_inputs(inputs.join("boot_to_dungeon.txt")).map_err(|e| e.to_string())?;
    for f in 0..frames {
        shared.lock().unwrap().frame = f;
        if let Some(&m) = boot.get(&f) {
            emu.keypad_update(m).map_err(e)?;
        }
        emu.cycle().map_err(e)?;
    }
    let mut out = std::io::BufWriter::new(std::fs::File::create(&out).map_err(|e| e.to_string())?);
    for line in &shared.lock().unwrap().lines {
        writeln!(out, "{line}").map_err(|e| e.to_string())?;
    }
    writeln!(out, "{}", json!({"ev": "end", "frames": frames})).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}
