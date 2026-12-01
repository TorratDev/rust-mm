//! #362 P1 probe: recompute each installed script pointer from the bank and loader tables.
//! Port of `verification/v7-trace/script_lookup_probe.py` on dust (#663).
//!
//! At FUN_02147C48 entry (installs a reference on a context): if lr is in FUN_0214D420, walk
//! bank table (literal 0x0214FC48 -> root[bank*8]) -> group[g] {count, sectors} -> sector[s]
//! (0x28 B; +0x20 count, +0x24 list) -> *list -> +8 and compare with reference word 0.
//! If lr is in FUN_0214D498, read the loader table (literal 0x02147ED4) entry index*12 word 0.
//!
//! Usage: script_lookup_probe ROM OUT FRAMES INPUTS [--firmware FW]
//! INPUTS is in dust frames (`dustBootInputs` of a `capture --make-state` sidecar).

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, parse_inputs, poke::take_firmware};
use serde_json::{Value, json};

const INST: u32 = 0x0214_7C48;
const BANKLOAD: u32 = 0x0214_D420;
const IDXLOAD: u32 = 0x0214_D498;

#[derive(Default)]
struct St {
    f: u32,
    args: Option<[u32; 4]>,
    idx: Option<u32>,
    out: Vec<Value>,
}

fn lock(st: &Mutex<St>) -> std::sync::MutexGuard<'_, St> {
    st.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hex(v: u32) -> String {
    format!("{v:#x}")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let [_, rom, out_path, frames, inp, ..] = args.as_slice() else {
        return Err("usage: script_lookup_probe ROM OUT FRAMES INPUTS [--firmware FW]".into());
    };
    let frames: u32 = frames.parse()?;
    let emu = Emu::launch(rom, &opts)?;
    let boot = parse_inputs(inp)?;
    let st = Arc::new(Mutex::new(St::default()));

    let s = Arc::clone(&st);
    emu.register_exec(INST, move |ram, hit| {
        let mut st = lock(&s);
        let (lr, rf) = (hit.regs.gprs[14], hit.regs.gprs[2]);
        let w32 = |a: u32| ram.u32(a);
        let (got, kind, grp, sec) = (w32(rf)?, ram.u16(rf + 4)?, ram.u16(rf + 6)?, w32(rf + 8)? & 0xFF);
        let op0 = w32(got)? & 0xFF;
        let f = st.f;
        let mut ev = if let (true, Some([b, g, s, fl])) = ((BANKLOAD..IDXLOAD).contains(&lr), st.args) {
            let (ovl_tab, root_tab) = (w32(0x0214_FD90)?, w32(0x0214_FC48)?);
            let root = w32(root_tab + 8 * b)?;
            let grp_e = w32(root + 4)? + 8 * g;
            let sec_e = w32(grp_e + 4)? + 0x28 * s;
            let lst = w32(sec_e + 0x24)?;
            let want = w32(w32(lst)? + 8)?;
            json!({"ev": "bank_install", "bank": b, "group": g, "sector": s, "flag": fl,
                "overlay": w32(ovl_tab + 8 * b)?, "ovl_tab": hex(ovl_tab), "root_tab": hex(root_tab),
                "groups": w32(root)?, "sectors": w32(grp_e)?, "list_count": w32(sec_e + 0x20)?,
                "got": hex(got), "want": hex(want), "match": got == want, "kind": kind,
                "ref_group": grp, "ref_sector": sec, "first_op": hex(op0),
                "in_bank_area": got >= 0x0215_D720})
        } else if let (true, Some(i)) = ((IDXLOAD..IDXLOAD + 0x60).contains(&lr), st.idx) {
            let tab = w32(0x0214_7ED4)?;
            let want = w32(tab.wrapping_add(i.wrapping_mul(12)))?;
            json!({"ev": "loader_install", "index": i, "tab": hex(tab), "got": hex(got),
                "want": hex(want), "match": got == want, "kind": kind, "first_op": hex(op0),
                "in_arm9": got < 0x0213_8860})
        } else {
            return Ok(());
        };
        ev["f"] = json!(f);
        st.out.push(ev);
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(BANKLOAD, move |_, hit| {
        let r = &hit.regs.gprs;
        lock(&s).args = Some([r[0], r[1], r[2], r[3]]);
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(IDXLOAD, move |_, hit| {
        lock(&s).idx = Some(hit.regs.gprs[0]);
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
