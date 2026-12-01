//! Overlay 0 residency at the scene runner on the supported Blue dump (#160 P2). Port of
//! `verification/v7-trace/overlay0_residency.py` on dust (#663).
//!
//! At every scene-runner entry (0x0206F7EC, ARM9) it reads the 16 bytes at 0x0214FCA4.
//! Overlay 0 has 10402de9 44109fe5 there (GroundStation_UnloadBank); overlay 1 or 7 occupy
//! the same address and differ, so intact bytes mean overlay 0 is resident. It also logs
//! the overlay-0 load and unload entries, the bank loads (SetBank) and the dungeon entry,
//! each with its frame number. Output is JSON Lines, one object per event.
//!
//! Usage: overlay0_residency ROM OUT FRAMES [--inputs FILE] [--firmware FW]
//!
//! ROM is your own dump (supported SHA-1 only, see docs/supported-dumps.md). Keep OUT out of
//! the repository. `--inputs` defaults to `boot_to_dungeon.txt`, which is timed for DeSmuME;
//! on dust pass the `dustBootInputs` of a `capture --make-state` sidecar.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, Ram, Result, parse_inputs, poke::take_firmware};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

const SUPPORTED_SHA1: &str = "6f01887356268de39085df01490347bbcc3aa330";
/// Scene runner (ARM9).
const RUNNER: u32 = 0x0206_F7EC;
/// NDS_LoadOverlay_GroundMain / NDS_UnloadOverlay_GroundMain.
const LOAD_G: u32 = 0x0201_DCEC;
const UNLOAD_G: u32 = 0x0201_DCB4;
/// LoadAndRunDungeon_Async / RunDungeon_Async.
const DUNGEON_ENTRY: u32 = 0x0201_DB70;
const RUN_DUNGEON: u32 = 0x0206_DC20;
/// GroundStation_UnloadBank bytes (overlay 0).
const PROBE_ADDR: u32 = 0x0214_FCA4;
const PROBE_LEN: u32 = 16;
/// GroundStation_SetBank; overlay 0 address, valid only before the dungeon.
const SETBANK: u32 = 0x0214_FC50;
/// Literal: address of the current-bank short.
const CUR_BANK_PTR_LIT: u32 = 0x0214_FCF4;

#[derive(Default)]
struct St {
    f: u32,
    out: Vec<Value>,
}

fn lock(st: &Mutex<St>) -> std::sync::MutexGuard<'_, St> {
    st.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ov0_bytes(ram: &Ram) -> Result<String> {
    Ok(ram
        .bytes(PROBE_ADDR, PROBE_LEN)?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let inputs = match args.iter().position(|a| a == "--inputs") {
        Some(i) if i + 1 < args.len() => args.drain(i..=i + 1).nth(1).unwrap_or_default(),
        _ => concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../verification/v7-trace/boot_to_dungeon.txt"
        )
        .to_owned(),
    };
    let [_, rom, out_path, frames] = args.as_slice() else {
        return Err(
            "usage: overlay0_residency ROM OUT FRAMES [--inputs FILE] [--firmware FW]".into(),
        );
    };
    let frames: u32 = frames.parse()?;
    let digest: String = Sha1::digest(std::fs::read(rom)?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != SUPPORTED_SHA1 {
        return Err("not a supported dump (see docs/supported-dumps.md)".into());
    }

    let emu = Emu::launch(rom, &opts)?;
    let boot = parse_inputs(inputs)?;
    let st = Arc::new(Mutex::new(St::default()));
    let ev = |st: &Mutex<St>, name: &str, mut e: Value| {
        let mut st = lock(st);
        e["ev"] = json!(name);
        e["f"] = json!(st.f);
        st.out.push(e);
    };

    let s = Arc::clone(&st);
    emu.register_exec(RUNNER, move |ram, hit| {
        ev(
            &s,
            "runner",
            json!({"sid": hit.regs.gprs[0], "ov0_bytes": ov0_bytes(ram)?}),
        );
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(LOAD_G, move |_, _| {
        ev(&s, "load_ov0", json!({}));
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(UNLOAD_G, move |_, _| {
        ev(&s, "unload_ov0", json!({}));
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(DUNGEON_ENTRY, move |_, _| {
        ev(&s, "dungeon_entry", json!({}));
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(RUN_DUNGEON, move |ram, _| {
        ev(&s, "run_dungeon", json!({"ov0_bytes": ov0_bytes(ram)?}));
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(SETBANK, move |ram, hit| {
        let p = ram.u32(CUR_BANK_PTR_LIT)?;
        let cur = ram.s16(p)?;
        ev(
            &s,
            "setbank",
            json!({"bank": hit.regs.gprs[0], "ov0_bytes": ov0_bytes(ram)?,
            "cur_var_addr": format!("{p:#x}"), "cur_bank": cur}),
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
    for e in &lock(&st).out {
        writeln!(out, "{e}")?;
    }
    out.flush()?;
    eprintln!("done {frames} frames");
    Ok(())
}
