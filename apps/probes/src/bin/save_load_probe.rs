//! Save-load probe on the supported Blue dump (#197 P1), ported from
//! `verification/v7-trace/save_load_probe.py` to dust (#665).
//!
//! Boots the retail ROM with a chosen backup image, plays the boot inputs from
//! `boot_to_dungeon.txt` and logs save-load events from exec hooks:
//!   - ReadSaveFromPak return (GameLoop_Async call and the FUN_0202AA14 call)
//!   - ReadSaveSector return for copy A and copy B (0x02029E2C)
//!   - FUN_0202AA14 entry: state object state and mode
//!   - the message box (FUN_0202F280) and FUN_0201EB88 entries
//!   - ReadFlashData entry and return (0x02018F0C)
//!
//! Fault injection (not a real card): --force-read N overwrites the return code of copy A and
//! copy B reads (r0) with N; --zero-reads replaces the bytes of a 0x57D8 save read with zeros.
//!
//! Modes: --card none (default: a blank 256 KiB card, all 0xFF, as DeSmuME's card without a
//! `.dsv`) or zero (an all-zero 256 KiB card, imported before frame 0). The card file is
//! written next to OUT.
//!
//! The boot inputs are pressed by DeSmuME's LCG index (the synced boot of `rescue-trace-harness
//! capture`, docs/golden-traces.md), and the run stops at the LCG index DeSmuME had at frame
//! --frames. `frame` is dust's frame; the end record's `frame` is --frames, as in the Python.
//!
//! Usage: save_load_probe ROM OUT.jsonl --firmware FW [--card none|zero] [--frames N]
//!                        [--force-read N] [--zero-reads]
//! ROM is your own dump (supported SHA-1 only). Keep OUT, the card and the firmware outside
//! the repository.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, LaunchOptions, SessionOptions};
use rescue_trace_harness::boot_sync::Watch;
use rescue_trace_harness::capture::synced_boot;
use serde_json::{Value, json};

const OBJ_PTR: u32 = 0x020E0494; // state object pointer (FUN_0202AB6C / FUN_0202AA14)
const HOOKS: [(u32, &str); 10] = [
    (0x0201F3AC, "gameloop_readsave_ret"),
    (0x0202AA6C, "aa14_readsave_ret"),
    (0x0202A1E0, "readsave_copyA_ret"),
    (0x0202A1F8, "readsave_copyB_ret"),
    (0x0202AA14, "aa14_entry"),
    (0x0202F280, "msgbox_F280_entry"),
    (0x0201EB88, "eb88_entry"),
    (0x02018F0C, "rfd_entry"),
    (0x02029E64, "rfd_from_readsave_ret"),
    (0x0201F380, "rfd_from_gameloop_ret"),
];
const SAVE_LEN: usize = 0x40000;

#[derive(Default)]
struct St {
    events: Vec<Value>,
    /// Frames of the FUN_0202AA14 calls.
    aa14: Vec<u64>,
    last_state: Option<(Option<u32>, Option<u32>)>,
    rfd: Option<(u32, u32)>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("save_load_probe: {e}");
            ExitCode::from(2)
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hex(v: u32) -> String {
    format!("{v:#x}")
}

fn ev(st: &mut St, frame: u64, name: &str, extra: Value) {
    let mut rec = json!({"frame": frame, "ev": name});
    if let (Some(r), Value::Object(x)) = (rec.as_object_mut(), extra) {
        r.extend(x);
    }
    st.events.push(rec);
}

fn run() -> Result<(), String> {
    let usage = "usage: save_load_probe ROM OUT.jsonl --firmware FW [--card none|zero] [--frames N] [--force-read N] [--zero-reads]";
    let (mut pos, mut firmware, mut card, mut frames) =
        (Vec::new(), None, "none".to_owned(), 3000u32);
    let (mut force_read, mut zero_reads) = (None::<i64>, false);
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--firmware" => firmware = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--card" => {
                card = it
                    .next()
                    .filter(|c| c == "none" || c == "zero")
                    .ok_or(usage)?
            }
            "--frames" => frames = it.next().and_then(|v| v.parse().ok()).ok_or(usage)?,
            "--force-read" => {
                force_read = Some(it.next().and_then(|v| v.parse().ok()).ok_or(usage)?)
            }
            "--zero-reads" => zero_reads = true,
            _ if arg.starts_with("--") => return Err(usage.into()),
            _ => pos.push(PathBuf::from(arg)),
        }
    }
    let [rom, out] = <[PathBuf; 2]>::try_from(pos).map_err(|_| usage)?;
    let digest = sha1_of(&rom)?;

    let dir = std::path::absolute(&out).map_err(|e| e.to_string())?;
    let (name, byte) = if card == "zero" {
        ("zero_256k.sav", 0)
    } else {
        ("blank_256k.sav", 0xFF)
    };
    let card_path = dir.with_file_name(name);
    std::fs::write(&card_path, vec![byte; SAVE_LEN])
        .map_err(|e| format!("{}: {e}", card_path.display()))?;
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            save: (card == "none").then(|| card_path.clone()),
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(|e| e.to_string())?;
    if card == "zero" {
        emu.import_save(&card_path).map_err(|e| e.to_string())?;
        println!("import zero card before frame 0: {}", card_path.display());
    }
    let ram = emu.ram();
    let hooks = emu.hooks();
    let st: Arc<Mutex<St>> = Arc::default();
    for (addr, name) in HOOKS {
        let st = Arc::clone(&st);
        hooks
            .exec(addr, move |ctx, hit| {
                let r = &hit.regs.gprs;
                let mut s = lock(&st);
                let s = &mut *s;
                let f = hit.frame;
                let mut r0 = r[0];
                if name.starts_with("readsave_copy")
                    && let Some(n) = force_read
                {
                    // Fault injection: overwrite ReadSaveSector's return code (r0).
                    ev(s, f, &format!("{name}_orig"), json!({"r0": r0}));
                    r0 = n as u32;
                    ctx.set_reg(0, r0)?;
                }
                if name.ends_with("_ret") && !name.starts_with("rfd_from_") {
                    ev(s, f, name, json!({"r0": r0}));
                } else if name == "aa14_entry" {
                    let obj = ctx.ram.u32(OBJ_PTR)?;
                    let (state, mode) = if obj != 0 {
                        (Some(ctx.ram.u32(obj)?), Some(ctx.ram.u32(obj + 4)?))
                    } else {
                        (None, None)
                    };
                    s.aa14.push(f);
                    if s.last_state != Some((state, mode)) {
                        s.last_state = Some((state, mode));
                        ev(
                            s,
                            f,
                            name,
                            json!({"obj": hex(obj), "state": state, "mode": mode}),
                        );
                    }
                } else if name == "rfd_entry" {
                    s.rfd = Some((r[1], r[2]));
                    ev(
                        s,
                        f,
                        name,
                        json!({"sector": r[0], "dest": hex(r[1]), "size": hex(r[2])}),
                    );
                } else if name.starts_with("rfd_from_") {
                    let head = match s.rfd {
                        Some((dest, _)) if dest != 0 => Some(
                            ctx.ram
                                .bytes(dest, 8)?
                                .iter()
                                .map(|b| format!("{b:02x}"))
                                .collect::<String>(),
                        ),
                        _ => None,
                    };
                    ev(s, f, name, json!({"r0": r0, "head8": head}));
                    if let Some((dest, size)) = s.rfd
                        && zero_reads
                        && name == "rfd_from_readsave_ret"
                        && size == 0x57D8
                    {
                        // Fault injection: the card returns zeros for a save copy.
                        ctx.ram.write(dest, &vec![0; size as usize])?;
                        ev(
                            s,
                            f,
                            "zeroed_copy",
                            json!({"dest": hex(dest), "len": hex(size)}),
                        );
                    }
                } else if name == "msgbox_F280_entry" {
                    ev(s, f, name, json!({"r0": hex(r[0]), "r3": hex(r[3])}));
                } else {
                    ev(s, f, name, json!({"r0": hex(r[0])}));
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
    }

    // A rewind of the synced boot replays frames: drop what they logged.
    let mut on_rewind = |f: u32| {
        let mut s = lock(&st);
        s.events.retain(|e| e["frame"].as_u64() < Some(f.into()));
        s.aa14.retain(|&g| g < f.into());
        s.last_state = s
            .events
            .iter()
            .rev()
            .find(|e| e["ev"] == "aa14_entry")
            .map(|e| {
                let u = |k: &str| e[k].as_u64().map(|v| v as u32);
                (u("state"), u("mode"))
            });
    };
    let watch = Watch {
        stop_frame: Some(frames),
        on_rewind: Some(&mut on_rewind),
    };
    let booted = synced_boot(&emu, watch)?;
    eprintln!(
        "stopped at dust frame {} (DeSmuME frame {frames} by LCG index)",
        booted.frame
    );

    let u = |a: u32| ram.u32(a).map_err(|e| e.to_string());
    let obj = u(OBJ_PTR)?;
    let mut s = lock(&st);
    let end = json!({"frame": frames, "ev": "end", "sha1": digest, "aa14_calls": s.aa14.len(),
        "final_state": if obj != 0 { Some(u(obj)?) } else { None },
        "final_mode": if obj != 0 { Some(u(obj + 4)?) } else { None },
        "g_size_20F38B4": hex(u(0x020F38B4)?), "g_unit_20F38B8": hex(u(0x020F38B8)?),
        "g_structptr_20E0490": hex(u(0x020E0490)?), "g_unk41C_20E048C": hex(u(0x020E048C)?),
        "g_altdev_20F38A0": hex(u(0x020F38A0)?), "g_altflag_20DF8C0": hex(u(0x020DF8C0)?),
        "g_unk418_02132D98": hex(u(0x02132D98)?)});
    s.events.push(end);
    let mut o = std::fs::File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    for e in &s.events {
        writeln!(o, "{e}").map_err(|e| e.to_string())?;
    }
    println!("events: {}", s.events.len());
    for e in s.events.iter().take(60) {
        println!("{e}");
    }
    Ok(())
}

/// The dump's SHA-1; only the supported dump is accepted (docs/supported-dumps.md).
fn sha1_of(rom: &Path) -> Result<String, String> {
    let data = std::fs::read(rom).map_err(|e| format!("{}: {e}", rom.display()))?;
    let id = rescue_nds::rom::identify_bytes(&data)
        .map_err(|e| format!("unsupported dump ({e}); see docs/supported-dumps.md"))?;
    Ok(id.dump().sha1.to_string())
}
