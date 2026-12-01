//! #362 P4 probe: actors, camera and dialogue in the GroundScript engine (ov0). Port of
//! `verification/v7-trace/actor_probe.py` to dust (#664).
//!
//! Usage: `actor_probe ROM OUT FRAMES INPUTS [--firmware FW]`
//!
//! Prints counts and booleans only (no pointers, no table values).

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use rescue_emu_probe::{Emu, LaunchOptions, Ram, Result, SessionOptions, parse_inputs};
use serde_json::json;

const DISP: u32 = 0x0214_2344;
const STEP: u32 = 0x0214_61D0;
const LERP: u32 = 0x0202_1660;
const CAM_POOLS: [u32; 12] = [
    0x0214_0234,
    0x0214_0254,
    0x0214_0274,
    0x0214_02A0,
    0x0214_02C0,
    0x0214_02EC,
    0x0214_030C,
    0x0214_0338,
    0x0214_0354,
    0x0214_037C,
    0x0214_03B0,
    0x0214_0420,
];
const NAMED: [(u32, &str); 13] = [
    (0x0215_5314, "lives_select"),
    (0x0215_4220, "lives_add"),
    (0x0215_6980, "object_select"),
    (0x0215_79AC, "effect_select"),
    (0x0215_8118, "event_select"),
    (0x0213_C560, "msg_talk"),
    (0x0213_D754, "msg_render"),
    (0x0202_DF1C, "dollar_expander"),
    (0x0214_0218, "cam_get"),
    (0x0214_033C, "cam_attach"),
    (0x0214_0358, "cam_fix"),
    (0x0214_0380, "cam_0x97"),
    (0x0215_7CC8, "mark_lookup"),
];

#[derive(Default)]
struct St {
    c: BTreeMap<String, u64>,
    ctx: Option<u32>,
    cam: Option<u32>,
    last: Option<(u32, u32)>,
}

impl St {
    fn inc(&mut self, k: impl Into<String>, n: u64) {
        *self.c.entry(k.into()).or_default() += n;
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("actor_probe: {e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut pos = Vec::new();
    let mut firmware = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--firmware" {
            firmware = Some(args.next().ok_or("--firmware needs a value")?.into());
        } else {
            pos.push(a);
        }
    }
    let [rom, outp, frames, inp] = pos.as_slice() else {
        return Err("usage: actor_probe ROM OUT FRAMES INPUTS [--firmware FW]".into());
    };
    let frames: u32 = frames.parse()?;
    let opts = LaunchOptions {
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
        ..Default::default()
    };
    let emu = Emu::launch(rom, &opts)?;
    let boot = parse_inputs(inp)?;
    let st = Arc::new(Mutex::new(St::default()));

    let s = Arc::clone(&st);
    emu.register_exec(DISP, move |ram, hit| {
        let op = hit.regs.gprs[2];
        let mut st = lock(&s);
        let ctx = st.ctx.unwrap_or(0);
        if (0x32..=0x38).contains(&op) && ctx != 0 {
            let rec = ram.u32(ctx + 0x40)?;
            let p = ram.u32(rec + 0xC)?;
            let b = ram.bytes(p, 64)?;
            let s = b.split(|&x| x == 0).next().unwrap_or(&[]);
            let ok = !s.is_empty()
                && s.iter()
                    .all(|&x| (32..127).contains(&x) || x == 10 || x == 13 || x >= 0x80);
            st.inc(
                format!("msg_op_{op:#x}_text_{}", if ok { "ok" } else { "bad" }),
                1,
            );
            // the ov0 helper 021421A0 adds a per-language u16 offset from rec+0x10
            st.inc(
                "msg_rec_ptr_in_ov_or_ram",
                u64::from((0x0200_0000..0x0240_0000).contains(&p)),
            );
        }
        if (0x71..=0x88).contains(&op) {
            st.inc("move_family_dispatch", 1);
        }
        if op == 0x54 {
            st.inc("anim_set_dispatch", 1);
        }
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(STEP, move |_, hit| {
        lock(&s).ctx = Some(hit.regs.gprs[0]);
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(LERP, move |ram, hit| {
        let mut st = lock(&s);
        let lr = hit.regs.gprs[14];
        if let Some(ctx) = st.ctx.filter(|&c| c != 0)
            && (0x0214_61D0..0x0214_7990).contains(&lr)
        {
            let op = ram.u32(ctx + 0x44)? & 0xFF;
            let k = if (0x71..=0x88).contains(&op) {
                "lerp_in_step_op_in_71_88".to_owned()
            } else {
                format!("lerp_in_step_other_{op:#x}")
            };
            st.inc(k, 1);
        }
        Ok(())
    })?;
    for (a, name) in NAMED {
        let s = Arc::clone(&st);
        emu.register_exec(a, move |ram: &Ram, hit| -> Result<()> {
            let mut st = lock(&s);
            st.inc(name, 1);
            if name == "cam_attach" && st.cam.is_none() {
                let mut pools = Vec::new();
                for a in CAM_POOLS {
                    pools.push(ram.u32(a)?);
                }
                pools.sort_unstable();
                pools.dedup();
                st.inc(
                    if pools.len() == 1 {
                        "cam_pools_one_struct"
                    } else {
                        "cam_pools_differ"
                    },
                    1,
                );
                st.cam = Some(ram.u32(0x0214_0354)?);
            }
            if name == "msg_talk" {
                let r0 = hit.regs.gprs[0];
                let kind = if r0 < 4 {
                    r0.to_string()
                } else {
                    "var".to_owned()
                };
                st.inc(format!("msg_talk_kind_{kind}"), 1);
            }
            Ok(())
        })?;
    }

    let ram = emu.ram();
    let mut modes: BTreeMap<u32, u64> = BTreeMap::new();
    for f in 0..frames {
        if let Some(&m) = boot.get(&f) {
            emu.keypad_update(m)?;
        }
        emu.cycle()?;
        let mut st = lock(&st);
        if let Some(cam) = st.cam {
            let m = ram.u32(cam + 8)?;
            let pos = (ram.u32(cam + 0x3C)?, ram.u32(cam + 0x40)?);
            *modes.entry(m).or_default() += 1;
            if st.last.is_some_and(|l| l != pos) {
                st.inc("cam_pos_changed_frames", 1);
            }
            st.last = Some(pos);
        }
    }
    let st = lock(&st);
    // Python's Counter keeps a key once touched, even when the increment was 0 (False).
    let modes: BTreeMap<String, u64> = modes.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let line = json!({"counts": st.c, "cam_mode_frames": modes});
    std::fs::write(outp, format!("{line}\n"))?;
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
