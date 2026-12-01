//! #362 P3 probe: the opcodes of GroundScript interpreter FUN_ov_0000__021421CC. Port of
//! `verification/v7-trace/op_probe.py` on dust (#663): `interp_probe` plus, per opcode, its
//! dispatch count and the first frame it ran on (`ops`).
//!
//! Hooks: loop top 0x02142304 (r6 = ctx+0x24), dispatch 0x02142344 (r2 = opcode),
//! FUN_02020F74 entry (r0 = var base, r1 = var id) while inside the interpreter.
//! Checks: PC advance 0x18, r2 == byte at fetched record, opcode <= 0xF6,
//! local-var base == ctx+0x74, frame waits (ctx+0x4E) count down once per frame.
//!
//! Usage: op_probe ROM OUT FRAMES INPUTS [--firmware FW]
//!
//! INPUTS is in dust frames: the `dustBootInputs` of a `capture --make-state` sidecar
//! (docs/golden-traces.md); `boot_to_dungeon.txt` itself is timed for DeSmuME.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, parse_inputs, poke::take_firmware};
use serde_json::json;

const TOP: u32 = 0x0214_2304;
const DISP: u32 = 0x0214_2344;
const GETVAR: u32 = 0x0202_0F74;
const ENTRY: u32 = 0x0214_21CC;

#[derive(Default)]
struct St {
    f: u32,
    first: BTreeMap<u32, u32>,
    ctx: Option<u32>,
    pc: Option<u32>,
    inside: bool,
    c: BTreeMap<&'static str, u64>,
    ops: BTreeMap<u32, u64>,
}

impl St {
    fn count(&mut self, key: &'static str) {
        *self.c.entry(key).or_default() += 1;
    }
}

fn lock(st: &Mutex<St>) -> std::sync::MutexGuard<'_, St> {
    st.lock().unwrap_or_else(PoisonError::into_inner)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let [_, rom, outp, frames, inp, ..] = args.as_slice() else {
        return Err("usage: op_probe ROM OUT FRAMES INPUTS [--firmware FW]".into());
    };
    let frames: u32 = frames.parse()?;
    let emu = Emu::launch(rom, &opts)?;
    let boot = parse_inputs(inp)?;
    let st = Arc::new(Mutex::new(St::default()));

    let s = Arc::clone(&st);
    emu.register_exec(ENTRY, move |_, hit| {
        let mut st = lock(&s);
        st.count("entries");
        st.ctx = Some(hit.regs.gprs[0]);
        st.inside = true;
        st.pc = None;
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(TOP, move |ram, hit| {
        let mut st = lock(&s);
        let ctx = hit.regs.gprs[6].wrapping_sub(0x24);
        let ok = Some(ctx) == st.ctx;
        st.count(if ok { "ctx_ok" } else { "ctx_bad" });
        let pc = ram.u32(ctx + 0x28)?;
        if let Some(prev) = st.pc {
            st.count(if pc == prev.wrapping_add(0x18) {
                "pc_step_0x18"
            } else {
                "pc_jump"
            });
        }
        st.pc = Some(pc);
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(DISP, move |ram, hit| {
        let mut st = lock(&s);
        let ctx = st.ctx.unwrap_or(0);
        let op = hit.regs.gprs[2];
        let rec = ram.u32(ctx + 0x40)?;
        st.count(if op <= 0xF6 { "op_le_f6" } else { "op_gt_f6" });
        let matches = op == ram.u32(rec)? & 0xFF && op == ram.u32(ctx + 0x44)? & 0xFF;
        st.count(if matches {
            "op_matches_rec"
        } else {
            "op_mismatch"
        });
        let at_pc = rec == ram.u32(ctx + 0x28)?.wrapping_sub(0x18);
        st.count(if at_pc {
            "rec_is_pc_minus_0x18"
        } else {
            "rec_other"
        });
        *st.ops.entry(op).or_default() += 1;
        let f = st.f;
        st.first.entry(op).or_insert(f);
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(GETVAR, move |_, hit| {
        let mut st = lock(&s);
        let Some(ctx) = st.ctx.filter(|_| st.inside) else {
            return Ok(());
        };
        let r = &hit.regs.gprs;
        if !(0x0214_21CC..0x0214_61D0).contains(&r[14]) {
            return Ok(());
        }
        let (base, vid) = (r[0], r[1]);
        if base == 0 {
            st.count(if vid < 0x400 {
                "getvar_base0_id_lt_0x400"
            } else {
                "getvar_base0_local"
            });
        } else {
            st.count(if base == ctx + 0x74 {
                "getvar_base_ctx74"
            } else {
                "getvar_base_other"
            });
        }
        if base != 0 && vid >= 0x400 {
            st.count("getvar_local_id_ge_0x400");
        }
        Ok(())
    })?;

    let ram = emu.ram();
    let mut wait: HashMap<u32, (u16, u16, u32)> = HashMap::new();
    for f in 0..frames {
        {
            let mut st = lock(&st);
            st.f = f;
            st.inside = false;
        }
        if let Some(&mask) = boot.get(&f) {
            emu.keypad_update(mask)?;
        }
        emu.cycle()?;
        let mut st = lock(&st);
        if let Some(ctx) = st.ctx.filter(|&c| c != 0) {
            let (run, n, op) = (
                ram.u16(ctx + 0x26)?,
                ram.u16(ctx + 0x4E)?,
                ram.u32(ctx + 0x44)? & 0xFF,
            );
            if let Some(&(prun, pn, pop)) = wait.get(&ctx)
                && run == 2
                && prun == 2
                && pop == op
                && pn < 0x8000
                && n < 0x8000
                && pn > 0
            {
                st.count(if n == pn - 1 {
                    "wait_dec_by_1"
                } else {
                    "wait_dec_other"
                });
            }
            wait.insert(ctx, (run, n, op));
        }
    }
    let st = lock(&st);
    let out = json!({
        "checks": st.c,
        "opcodes_seen": st.ops.len(),
        "max_op": st.ops.keys().next_back().map(|k| format!("{k:#x}")),
        "dispatches": st.ops.values().sum::<u64>(),
        "ops": st.ops.iter()
            .map(|(k, v)| (format!("{k:#x}"), json!([v, st.first[k]])))
            .collect::<BTreeMap<_, _>>(),
    });
    std::fs::write(outp, format!("{out}\n"))?;
    Ok(())
}
