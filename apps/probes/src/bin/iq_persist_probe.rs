//! IQ persistence at dungeon exit (#589): party+0x06 -> roster+0x0A, party+0x42..0x44 ->
//! roster+0x18..0x1A. Ported from `verification/v7-trace/iq_persist_probe.py` to dust (#665).
//!
//! Boots to the first floor (the LCG-synced boot of `rescue-trace-harness capture`, or a dust
//! boot-end state with --state), runs 60 frames, writes distinct sentinels into the leader's
//! party record (u16 +0x06, bytes +0x42..0x44), then watches the exit chain 02178068 ->
//! 02001E24 -> 02001D24. At 02001E24 entry r0 = party idx, r1 = party record; at 02001D24 entry
//! r0 = roster record, r1 = party record. The roster record is read after 02001D24 returns.
//! Party base: *0x020DDF84 + 0x6740 (stride 0x54); roster base: *0x020DDF84.
//!
//! --force-call writes r0 = 0 and jumps to 02178068 at the first turn-loop trigger, because a
//! natural floor exit is not driven. The chain below 02178068 then runs for real.
//!
//! Usage: iq_persist_probe ROM OUT.json --firmware FW [--state STATE] [--force-call] [--frames N]
//! Output: pass/fail and the compared values on stdout; full detail in OUT.json. Exit 1 on fail.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, LaunchOptions, SessionOptions, TRIGGER, key_by_name, keymask};
use rescue_trace_harness::capture::synced_boot;
use serde_json::{Value, json};

const PARTY_OFF: u32 = 0x6740;
const ROSTER_CELL: u32 = 0x020DDF84;
const ENTRY: u32 = 0x02178068;
const E24: u32 = 0x02001E24;
const COPY: u32 = 0x02001D24;
const IQ: u16 = 0x1234 & 0x3FF;
const SK: [u8; 3] = [0x11, 0x22, 0x33];

#[derive(Default)]
struct St {
    e24_hits: Vec<Value>,
    hits: Vec<Value>,
    last_e24: Option<(u32, u32)>,
    dst: u32,
    entry_hit: bool,
    trigger_fired: u32,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("iq_persist_probe: {e}");
            ExitCode::from(2)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<bool, String> {
    let usage = "usage: iq_persist_probe ROM OUT.json --firmware FW [--state STATE] [--force-call] [--frames N]";
    let (mut pos, mut firmware, mut state, mut force_call, mut frames) =
        (Vec::new(), None, None, false, 6000u32);
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--firmware" => firmware = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--state" => state = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--force-call" => force_call = true,
            "--frames" => frames = it.next().and_then(|v| v.parse().ok()).ok_or(usage)?,
            _ if arg.starts_with("--") => return Err(usage.into()),
            _ => pos.push(PathBuf::from(arg)),
        }
    }
    let [rom, out] = <[PathBuf; 2]>::try_from(pos).map_err(|_| usage)?;
    let e = |err: rescue_emu_probe::Error| err.to_string();
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(e)?;
    let ram = emu.ram();
    match &state {
        Some(s) => emu.load_state(s).map_err(e)?,
        None => drop(synced_boot(&emu, Default::default())?),
    }
    emu.keypad_update(0).map_err(e)?;
    for _ in 0..60 {
        emu.cycle().map_err(e)?;
    }
    let party = ram.u32(ROSTER_CELL).map_err(e)? + PARTY_OFF;
    ram.write(party + 6, &IQ.to_le_bytes()).map_err(e)?;
    ram.write(party + 0x42, &SK).map_err(e)?;
    let head = json!({"party": format!("{party:#x}"), "party_bit0": ram.u8(party).map_err(e)? & 1,
        "roster_idx": ram.s16(party + 8).map_err(e)?, "sentinel_iq": IQ, "sentinel_sk": SK});
    let st: Arc<Mutex<St>> = Arc::default();
    let hooks = emu.hooks();

    let s = Arc::clone(&st);
    hooks
        .exec(ENTRY, move |_, _| {
            lock(&s).entry_hit = true;
            Ok(())
        })
        .map_err(e)?;
    let s = Arc::clone(&st);
    hooks
        .exec(E24, move |_, hit| {
            let r = &hit.regs.gprs;
            let mut s = lock(&s);
            s.last_e24 = Some((r[0], r[1]));
            s.e24_hits.push(json!({"r0_idx": r[0], "r1_party": format!("{:#x}", r[1]), "r1_is_leader": r[1] == party}));
            Ok(())
        })
        .map_err(e)?;
    let s = Arc::clone(&st);
    hooks
        .exec(COPY, move |ctx, hit| {
            let r = &hit.regs.gprs;
            let (dst, src) = (r[0], r[1]);
            let mut st = lock(&s);
            // the 02001D24 hit counts only when preceded by 02001E24 on the same party record
            let via_e24 = st.last_e24.is_some_and(|(_, p)| p == src);
            st.last_e24 = None;
            st.dst = dst;
            st.hits.push(
                json!({"dst": format!("{dst:#x}"), "src": format!("{src:#x}"),
                "src_is_leader": src == party, "via_e24": via_e24, "src_iq": ctx.ram.s16(src + 6)?,
                "src_sk": ctx.ram.bytes(src + 0x42, 3)?}),
            );
            let s2 = Arc::clone(&s);
            ctx.hook(r[14] & !1, move |ctx, _| {
                let mut st = lock(&s2);
                let d = st.dst;
                let (iq, sk) = (ctx.ram.s16(d + 0x0A)?, ctx.ram.bytes(d + 0x18, 3)?);
                if let Some(h) = st.hits.last_mut() {
                    h["dst_iq"] = iq.into();
                    h["dst_sk"] = sk.into();
                }
                Ok(())
            })
            .map(drop)
        })
        .map_err(e)?;
    if force_call {
        let s = Arc::clone(&st);
        hooks
            .exec(TRIGGER, move |ctx, _| {
                let mut s = lock(&s);
                s.trigger_fired += 1;
                if s.trigger_fired == 1 {
                    ctx.set_reg(0, 0)?;
                    ctx.set_reg(15, ENTRY)?; // shortcut: leaves the turn loop unreturned, probe only
                }
                Ok(())
            })
            .map_err(e)?;
    }

    let cycle = |n: u32| -> Result<(), String> {
        for _ in 0..n {
            emu.cycle().map_err(e)?;
        }
        Ok(())
    };
    for k in ["A", "A", "A", "LEFT", "RIGHT", "LEFT", "RIGHT"] {
        // dismiss tutorial boxes, then take turns
        cycle(200)?;
        emu.keypad_update(keymask(key_by_name(k).ok_or("bad key")?))
            .map_err(e)?;
        cycle(4)?;
        emu.keypad_update(0).map_err(e)?;
        cycle(20)?;
    }
    cycle(frames)?;

    let st = lock(&st);
    let ok = st.hits.iter().any(|h| {
        h["via_e24"] == true
            && h["src_is_leader"] == true
            && h["dst_iq"] == json!(IQ)
            && h["dst_sk"] == json!(SK)
    });
    let mut res = head;
    res["entry_hit"] = st.entry_hit.into();
    res["e24_hits"] = st.e24_hits.clone().into();
    res["hits"] = st.hits.clone().into();
    if force_call {
        res["trigger_fired"] = st.trigger_fired.into();
    }
    res["confirmed"] = ok.into();
    std::fs::write(
        &out,
        serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("{}: {e}", out.display()))?;
    let keys = ["via_e24", "src_iq", "dst_iq", "src_sk", "dst_sk"];
    let compared: Vec<Value> = st
        .hits
        .iter()
        .map(|h| {
            keys.iter()
                .map(|k| ((*k).to_owned(), h[*k].clone()))
                .collect::<serde_json::Map<_, _>>()
                .into()
        })
        .collect();
    println!(
        "{}",
        json!({"pass": ok, "forced_call": force_call, "e24_hits": st.e24_hits.len(),
                          "entry_hit": st.entry_hit, "compared": compared})
    );
    Ok(ok)
}
