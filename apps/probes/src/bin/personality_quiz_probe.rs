//! #575 probe: personality quiz to roster hand-off on the supported Blue dump, ported from
//! `verification/v7-trace/personality_quiz_probe.py` to dust (#665).
//!
//! Golden trace. Hooks: 0206C590 (question draw; logs the tracker counters), 0206C394 (nature
//! pick; logs on entry and, via a one-shot at the return address, the tracker after), 02003510
//! (roster writer: species, isHero; on return dumps every roster slot at the base read from
//! *(*020036E0), and also reads *020DDF84 to check that it holds the same base), 02001AF4 (move
//! filter arguments), 0201E17C (tracker to hand-off block copy), 0201E020 (hand-off reader).
//! Output is JSON Lines; the starter and partner are read from the tracker (+8, +0xA) and the
//! hand-off block 020DF920 (+4, +6) when 0201E020 is entered.
//!
//! The quiz draws from the global LCG at the moment of each press, so the boot inputs are
//! pressed by DeSmuME's LCG index, not by frame (the synced boot of `rescue-trace-harness
//! capture`, docs/golden-traces.md), and the run stops at the LCG index DeSmuME had at frame
//! FRAMES. `f` is dust's frame, not DeSmuME's.
//!
//! Usage: personality_quiz_probe ROM OUT FRAMES INPUTS --firmware FW
//! INPUTS must be verification/v7-trace/boot_to_dungeon.txt (the sync file is made from it).
//! Reaches the nature pick by about DeSmuME frame 3743 and the roster writes by about 10743
//! (run with FRAMES 10800). Keep OUT and the firmware outside the repository.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::progression::Ctx;
use rescue_emu_probe::{Emu, LaunchOptions, Ram, Result as EmuResult, SessionOptions};
use rescue_trace_harness::boot_sync::Watch;
use rescue_trace_harness::capture::synced_boot;
use serde_json::{Value, json};

const TRKP: u32 = 0x020E077C;
const HAND: u32 = 0x020DF920;
const ROSTER_PTR: u32 = 0x020036E0;
const ROSTER_COUNT: u32 = 0x020036E4;
const ROSTER_ALT: u32 = 0x020DDF84;
const DRAW: u32 = 0x0206C590;
const NATURE: u32 = 0x0206C394;
const ROSTER: u32 = 0x02003510;
const COPY: u32 = 0x0201E17C;
const READ: u32 = 0x0201E020;
const MOVES: u32 = 0x02001AF4;

type Log = Arc<Mutex<Vec<Value>>>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("personality_quiz_probe: {e}");
            ExitCode::from(2)
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ev(log: &Log, name: &str, f: u64, fields: Value) {
    let mut e = json!({"ev": name, "f": f});
    if let (Some(e), Value::Object(fields)) = (e.as_object_mut(), fields) {
        e.extend(fields);
    }
    lock(log).push(e);
}

/// The 200-byte tracker *020E077C.
fn trk(ram: &Ram) -> EmuResult<Value> {
    let t = ram.u32(TRKP)?;
    Ok(
        json!({"tracker": format!("{t:#x}"), "count": ram.u16(t + 0x40)?, "q": ram.u16(t + 0x44)?,
              "nature": ram.u16(t + 0x48)?, "starter": ram.u16(t + 8)?,
              "partner": ram.u16(t + 0xA)?, "gender": ram.u16(t + 0xB8)?}),
    )
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(a), Value::Object(b)) = (a.as_object_mut(), b) {
        a.extend(b);
    }
    a
}

/// A hook at the caller's return address that runs `f` once (py-desmume has no unregister).
fn once_at_return(
    ctx: &Ctx,
    lr: u32,
    f: impl FnOnce(&Ctx, u64) -> EmuResult<()> + Send + 'static,
) -> EmuResult<()> {
    let mut f = Some(f);
    ctx.hook(lr & !1, move |ctx, hit| match f.take() {
        Some(f) => f(ctx, hit.frame),
        None => Ok(()),
    })
    .map(drop)
}

fn run() -> Result<(), String> {
    let usage = "usage: personality_quiz_probe ROM OUT FRAMES INPUTS --firmware FW";
    let (mut pos, mut firmware) = (Vec::new(), None);
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--firmware" => firmware = Some(PathBuf::from(it.next().ok_or(usage)?)),
            _ => pos.push(arg),
        }
    }
    let [rom, out, frames, inputs] = <[String; 4]>::try_from(pos).map_err(|_| usage)?;
    let frames: u32 = frames.parse().map_err(|_| usage)?;
    let committed = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../verification/v7-trace/boot_to_dungeon.txt"),
    )
    .map_err(|e| e.to_string())?;
    if std::fs::read_to_string(&inputs).map_err(|e| format!("{inputs}: {e}"))? != committed {
        return Err("INPUTS must be verification/v7-trace/boot_to_dungeon.txt: the LCG sync is made from it".into());
    }

    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(|e| e.to_string())?;
    let hooks = emu.hooks();
    let log: Log = Arc::default();
    let e = |err: rescue_emu_probe::Error| err.to_string();

    let l = Arc::clone(&log);
    hooks
        .exec(DRAW, move |ctx, hit| {
            let lr = format!("{:#x}", hit.regs.gprs[14]);
            ev(
                &l,
                "draw",
                hit.frame,
                merge(json!({"lr": lr}), trk(&ctx.ram)?),
            );
            Ok(())
        })
        .map_err(e)?;
    let l = Arc::clone(&log);
    hooks
        .exec(NATURE, move |ctx, hit| {
            let t = ctx.ram.u32(TRKP)?;
            let totals = (0..13)
                .map(|i| ctx.ram.u32(t + 0x4C + 4 * i))
                .collect::<EmuResult<Vec<_>>>()?;
            ev(
                &l,
                "nature_in",
                hit.frame,
                merge(json!({"totals": totals}), trk(&ctx.ram)?),
            );
            let l = Arc::clone(&l);
            once_at_return(ctx, hit.regs.gprs[14], move |ctx, f| {
                ev(&l, "nature_out", f, trk(&ctx.ram)?);
                Ok(())
            })
        })
        .map_err(e)?;
    let l = Arc::clone(&log);
    hooks
        .exec(ROSTER, move |ctx, hit| {
            let r = &hit.regs.gprs;
            ev(&l, "roster", hit.frame, json!({"species": r[0], "is_hero": r[1],
                "name_ptr": format!("{:#x}", r[2]), "lr": format!("{:#x}", r[14])}));
            let l = Arc::clone(&l);
            once_at_return(ctx, r[14], move |ctx, f| {
                // 02003510 reads *(*0x020036E0) as the record base and 0x020036E4 as the slot
                // count (no cap)
                let ram = &ctx.ram;
                let base = ram.u32(ram.u32(ROSTER_PTR)?)?;
                let alt = ram.u32(ROSTER_ALT)?;
                let n = ram.u32(ROSTER_COUNT)?;
                let mut recs = Vec::new();
                let mut live = Vec::new();
                if base != 0 {
                    for i in 0..n {
                        let r = ram.bytes(base + 0x40 * i, 0x40)?;
                        if r[0] & 1 != 0 {
                            live.push(json!([i, u16::from_le_bytes([r[6], r[7]]), r[2]]));
                        }
                        recs.push(r.iter().map(|b| format!("{b:02x}")).collect::<String>());
                    }
                }
                ev(&l, "roster_out", f, json!({"base": format!("{base:#x}"),
                    "alt_020DDF84": format!("{alt:#x}"), "count": n, "live": live, "records": recs}));
                Ok(())
            })
        })
        .map_err(e)?;
    let l = Arc::clone(&log);
    hooks
        .exec(MOVES, move |_, hit| {
            let r = &hit.regs.gprs;
            ev(
                &l,
                "moves",
                hit.frame,
                json!({"species": r[1], "level": r[2], "cap": r[3]}),
            );
            Ok(())
        })
        .map_err(e)?;
    let l = Arc::clone(&log);
    hooks
        .exec(COPY, move |ctx, hit| {
            let lr = format!("{:#x}", hit.regs.gprs[14]);
            ev(
                &l,
                "copy",
                hit.frame,
                merge(json!({"lr": lr}), trk(&ctx.ram)?),
            );
            Ok(())
        })
        .map_err(e)?;
    let l = Arc::clone(&log);
    hooks
        .exec(READ, move |ctx, hit| {
            let lr = format!("{:#x}", hit.regs.gprs[14]);
            let fields = json!({"lr": lr, "hand_starter": ctx.ram.u16(HAND + 4)?,
                                "hand_partner": ctx.ram.u16(HAND + 6)?});
            ev(&l, "read", hit.frame, merge(fields, trk(&ctx.ram)?));
            Ok(())
        })
        .map_err(e)?;

    let mut on_rewind = |f: u32| lock(&log).retain(|e| e["f"].as_u64() < Some(f.into()));
    let watch = Watch {
        stop_frame: Some(frames),
        on_rewind: Some(&mut on_rewind),
    };
    let booted = synced_boot(&emu, watch)?;
    eprintln!(
        "stopped at dust frame {} (DeSmuME frame {frames} by LCG index)",
        booted.frame
    );

    let mut o = std::fs::File::create(&out).map_err(|e| format!("{out}: {e}"))?;
    for e in lock(&log).iter() {
        writeln!(o, "{e}").map_err(|e| e.to_string())?;
    }
    Ok(())
}
