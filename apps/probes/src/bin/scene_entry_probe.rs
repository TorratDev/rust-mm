//! #267 P1 probe: ground entry-script selection hooks. Port of
//! `verification/v7-trace/scene_entry_probe.py` on dust (#663).
//!
//! Hooks: scene runner 0x0206F7EC (r0 = scene id), FUN_0214D498 (r0 = index, r1),
//! FUN_0214D420 (bank, group, sector, flag), FUN_02147C48 (r0 = reference pointer; logs the
//! first 4 words of the reference struct: kind etc.). Output is JSON Lines.
//!
//! Usage: scene_entry_probe ROM OUT FRAMES INPUTS [--runner-sid ID] [--firmware FW]
//! INPUTS is in dust frames (`dustBootInputs` of a `capture --make-state` sidecar).
//! --runner-sid ID overwrites r0 (the scene id argument) at the FIRST scene-runner entry. This
//! is a forced input, not a natural transition; the event "forced_runner_sid" marks it.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{
    Emu, parse_inputs,
    poke::{Poke, take_firmware},
};
use serde_json::{Value, json};

const RUNNER: u32 = 0x0206_F7EC;
const IDX: u32 = 0x0214_D498;
const BANK: u32 = 0x0214_D420;
const INST: u32 = 0x0214_7C48;
const TABLE: u32 = 0x020D_A5D4;

#[derive(Default)]
struct St {
    f: u32,
    done: bool,
    out: Vec<Value>,
}

impl St {
    fn ev(&mut self, mut e: Value) {
        e["f"] = json!(self.f);
        self.out.push(e);
    }
}

fn lock(st: &Mutex<St>) -> std::sync::MutexGuard<'_, St> {
    st.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hex(v: u32) -> String {
    format!("{v:#x}")
}

/// `int(s, 0)`: decimal, or hex with 0x.
fn parse_int(s: &str) -> Result<u32, std::num::ParseIntError> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => s.parse(),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let [_, rom, out_path, frames, inp, rest @ ..] = args.as_slice() else {
        return Err(
            "usage: scene_entry_probe ROM OUT FRAMES INPUTS [--runner-sid ID] [--firmware FW]"
                .into(),
        );
    };
    let force = match rest {
        [flag, id, ..] if flag == "--runner-sid" => Some(parse_int(id)?),
        _ => None,
    };
    let frames: u32 = frames.parse()?;
    let emu = Emu::launch(rom, &opts)?;
    let boot = parse_inputs(inp)?;
    let st = Arc::new(Mutex::new(St::default()));

    let s = Arc::clone(&st);
    emu.register_exec(RUNNER, move |ram, hit| {
        let mut st = lock(&s);
        let mut r0 = hit.regs.gprs[0];
        if let Some(force) = force.filter(|_| !st.done) {
            st.ev(json!({"ev": "forced_runner_sid", "was": r0, "now": force}));
            ram.set_reg(0, force)?;
            r0 = force;
            st.done = true;
        }
        st.ev(json!({"ev": "runner", "sid": r0, "lr": hex(hit.regs.gprs[14])}));
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(IDX, move |ram, hit| {
        let i = hit.regs.gprs[0] as i32;
        let mut e =
            json!({"ev": "idx", "index": i, "r1": hit.regs.gprs[1], "lr": hex(hit.regs.gprs[14])});
        if (0..0x200).contains(&i) {
            let a = TABLE + 12 * i as u32;
            e["entry_ptr"] = json!(hex(ram.u32(a)?));
            e["entry_w1"] = json!(hex(ram.u32(a + 4)?));
            e["entry_w2"] = json!(hex(ram.u32(a + 8)?));
        }
        lock(&s).ev(e);
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(BANK, move |_, hit| {
        let r = &hit.regs.gprs;
        lock(&s).ev(
            json!({"ev": "bank", "bank": r[0], "group": r[1], "sector": r[2],
            "flag": r[3], "lr": hex(r[14])}),
        );
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(INST, move |ram, hit| {
        let r = &hit.regs.gprs;
        let p = r[0];
        let words = if (0x0200_0000..0x0240_0000).contains(&p) {
            json!(
                (0..4)
                    .map(|k| ram.u32(p + 4 * k).map(hex))
                    .collect::<Result<Vec<_>, _>>()?
            )
        } else {
            Value::Null
        };
        lock(&s).ev(
            json!({"ev": "install", "r0": hex(p), "r1": hex(r[1]), "lr": hex(r[14]),
            "cur_script": hex(ram.u32(0x0215_D1A8)?), "words": words}),
        );
        Ok(())
    })?;

    for f in 0..frames {
        lock(&st).f = f;
        if let Some(&mask) = boot.get(&f) {
            emu.keypad_update(mask)?;
        }
        emu.cycle()?;
    }
    let mut out = BufWriter::new(File::create(out_path)?);
    for ev in &lock(&st).out {
        writeln!(out, "{ev}")?;
    }
    out.flush()?;
    Ok(())
}
