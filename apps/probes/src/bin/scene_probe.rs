//! #362 P5/P6 probe: scene variables and the scene runner FUN_0206F7EC. Port of
//! `verification/v7-trace/scene_probe.py` on dust (#663).
//!
//! Usage: scene_probe ROM OUT FRAMES INPUTS [--firmware FW]
//! INPUTS is in dust frames (`dustBootInputs` of a `capture --make-state` sidecar).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, Ram, Result, parse_inputs, poke::take_firmware};
use serde_json::{Value, json};

const IDS: [u32; 12] = [
    0xE, 0xF, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x17, 0x19, 0x26, 0x33,
];
const RUNNER: u32 = 0x0206_F7EC;
const ENTER: u32 = 0x0214_D498;
const SET: u32 = 0x0202_0B48;
const GET: u32 = 0x0202_0F74;

#[derive(Default)]
struct St {
    f: u32,
    ev: Vec<Value>,
    getters: BTreeMap<String, u64>,
}

fn lock(st: &Mutex<St>) -> std::sync::MutexGuard<'_, St> {
    st.lock().unwrap_or_else(PoisonError::into_inner)
}

fn s32(ram: &Ram, a: u32) -> Result<i32> {
    ram.u32(a).map(|v| v as i32)
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let [_, rom, outp, frames, inp, ..] = args.as_slice() else {
        return Err("usage: scene_probe ROM OUT FRAMES INPUTS [--firmware FW]".into());
    };
    let frames: u32 = frames.parse()?;
    let emu = Emu::launch(rom, &opts)?;
    let boot = parse_inputs(inp)?;
    let st = Arc::new(Mutex::new(St::default()));

    let s = Arc::clone(&st);
    emu.register_exec(RUNNER, move |_, hit| {
        let mut st = lock(&s);
        let f = st.f;
        st.ev
            .push(json!({"f": f, "ev": "runner", "r0": hit.regs.gprs[0]}));
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(ENTER, move |ram, hit| {
        let mut st = lock(&s);
        let r0 = hit.regs.gprs[0];
        let f = st.f;
        st.ev.push(json!({"f": f, "ev": "enter_0214D498",
            "r0": if r0 < 0x8000_0000 { i64::from(r0) } else { -1 },
            "state": s32(ram, ram.u32(0x0207_035C)?)?, "scene": s32(ram, ram.u32(0x0207_0334)?)?,
            "w358": s32(ram, ram.u32(0x0207_0358)?)?}));
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(SET, move |_, hit| {
        let r = &hit.regs.gprs;
        if r[0] == 0 && IDS.contains(&r[1]) {
            let mut st = lock(&s);
            let f = st.f;
            st.ev
                .push(json!({"f": f, "ev": "set", "id": format!("{:#x}", r[1]),
                "v": r[2] as i32, "lr": format!("{:#x}", r[14])}));
        }
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(GET, move |_, hit| {
        let r = &hit.regs.gprs;
        if r[0] == 0 && IDS.contains(&r[1]) {
            *lock(&s)
                .getters
                .entry(format!("{:#x}@{:#x}", r[1], r[14]))
                .or_default() += 1;
        }
        Ok(())
    })?;

    let ram = emu.ram();
    let mut desc: Option<BTreeMap<String, Value>> = None;
    for f in 0..frames {
        lock(&st).f = f;
        if let Some(&mask) = boot.get(&f) {
            emu.keypad_update(mask)?;
        }
        emu.cycle()?;
        if desc.is_none() && f > 60 {
            let mut d = BTreeMap::new();
            for i in IDS {
                let t = ram.bytes(0x0209_8060 + i * 0x10, 16)?;
                let le16 = |o: usize| u16::from_le_bytes([t[o], t[o + 1]]);
                let np = u32::from_le_bytes([t[12], t[13], t[14], t[15]]);
                let name = if (0x0200_0000..0x0240_0000).contains(&np) {
                    let raw = ram.bytes(np, 32)?;
                    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                    String::from_utf8_lossy(&raw[..end]).into_owned()
                } else {
                    "?".to_owned()
                };
                d.insert(
                    format!("{i:#x}"),
                    json!({"type": le16(0), "off": le16(4),
                    "count": le16(8), "name": name}),
                );
            }
            desc = Some(d);
        }
    }
    let st = lock(&st);
    let mut out = BufWriter::new(File::create(outp)?);
    writeln!(out, "{}", json!({"desc": desc, "getters": st.getters}))?;
    for e in &st.ev {
        writeln!(out, "{e}")?;
    }
    out.flush()?;
    Ok(())
}
