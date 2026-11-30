//! Session-struct and save-branch probe on the supported Blue dump (#197 P7), ported from
//! `verification/v7-trace/save_session_probe.py` to dust (#665).
//!
//! Boots the ROM with the boot inputs of `boot_to_dungeon.txt`, clocked by the global LCG
//! (the synced boot of `rescue-trace-harness capture`, docs/golden-traces.md), until the dungeon
//! global (0x020E0788) is set, or until DeSmuME frame `--frames`. It logs whether the alternate
//! save branch is entered: the session struct init and teardown (FUN_020660E4, FUN_02065F88),
//! the device detect (FUN_0201D638), and the save reads and writes with their sector numbers.
//! The session struct pointer (0x020E0490) is recorded with each save call.
//!
//! The cartridge has a blank 256 KiB save (all 0xFF), as DeSmuME's card without a `.dsv`;
//! the file is written next to OUT. `frame` is dust's frame, not DeSmuME's.
//!
//! Usage: save_session_probe ROM OUT.jsonl --firmware FW [--frames N]
//! ROM is your own dump (supported SHA-1 only, see docs/supported-dumps.md). Keep OUT, the
//! save and the firmware outside the repository.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, LaunchOptions, SessionOptions};
use rescue_trace_harness::boot_sync::Watch;
use rescue_trace_harness::capture::synced_boot;
use serde_json::{Value, json};

const G_DUNGEON: u32 = 0x020E_0788;
const STRUCT_PTR: u32 = 0x020E_0490;
const HOOKS: [(u32, &str); 9] = [
    (0x020660E4, "init_session_struct"),
    (0x02065F88, "teardown_session_struct"),
    (0x0201D638, "alt_device_detect"),
    (0x02029E2C, "ReadSaveSector"),
    (0x02029ECC, "WriteSaveSector"),
    (0x0202A53C, "WriteSavetoPak"),
    (0x0202A1AC, "ReadSaveFromPak"),
    (0x02018DC4, "WriteFlashData"),
    (0x02018F0C, "ReadFlashData"),
];
const MAX_FRAMES: u32 = 26000;
/// DeSmuME's blank card for this game: 256 KiB of flash, all 0xFF (autodetected, no `.dsv`).
const SAVE_LEN: usize = 0x40000;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("save_session_probe: {e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let usage = "usage: save_session_probe ROM OUT.jsonl --firmware FW [--frames N]";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut pos, mut frames, mut firmware) = (Vec::new(), MAX_FRAMES, None);
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--frames" => frames = it.next().and_then(|v| v.parse().ok()).ok_or(usage)?,
            "--firmware" => firmware = Some(PathBuf::from(it.next().ok_or(usage)?)),
            _ if arg.starts_with("--") => return Err(usage.into()),
            _ => pos.push(PathBuf::from(arg)),
        }
    }
    let [rom, out] = <[PathBuf; 2]>::try_from(pos).map_err(|_| usage)?;
    let digest = sha1_of(&rom)?;

    let save = out.with_file_name("blank_256k.sav");
    std::fs::write(&save, vec![0xFF; SAVE_LEN]).map_err(|e| format!("{}: {e}", save.display()))?;
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            save: Some(save),
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(|e| e.to_string())?;
    let ram = emu.ram();
    let hooks = emu.hooks();
    let events: Arc<Mutex<Vec<Value>>> = Arc::default();
    for (addr, name) in HOOKS {
        let events = Arc::clone(&events);
        hooks
            .exec(addr, move |ctx, hit| {
                let r = &hit.regs.gprs;
                let mut rec = json!({"frame": hit.frame, "ev": name, "r0": hex(r[0]),
                                     "r1": hex(r[1]), "r2": hex(r[2])});
                let mut events = lock(&events);
                if matches!(name, "ReadSaveSector" | "WriteSaveSector") {
                    // The sector is *r0, on the stack in DTCM, which dust's memory reads do not
                    // see (they read the main-RAM mirror). The function passes it on as r0 of
                    // ReadFlashData/WriteFlashData, where it is filled in (runtime #665: equal
                    // to *r0 on every call in DeSmuME).
                    rec["sector"] = Value::Null;
                }
                if matches!(name, "ReadFlashData" | "WriteFlashData")
                    && let Some(open) = events
                        .iter_mut()
                        .rev()
                        .find(|e| e["sector"].is_null() && e.get("sector").is_some())
                {
                    open["sector"] = r[0].into();
                }
                if matches!(name, "WriteSavetoPak" | "ReadSaveFromPak") {
                    rec["structptr"] = hex(ctx.ram.u32(STRUCT_PTR)?).into();
                }
                events.push(rec);
                Ok(())
            })
            .map_err(|e| e.to_string())?;
    }

    // A rewind of the synced boot replays frames: drop what they logged.
    let mut on_rewind = |f: u32| lock(&events).retain(|e| e["frame"].as_u64() < Some(f.into()));
    let watch = Watch {
        stop_frame: Some(frames),
        on_rewind: Some(&mut on_rewind),
    };
    let booted = synced_boot(&emu, watch)?;
    let dungeon = ram.u32(G_DUNGEON).map_err(|e| e.to_string())? != 0;
    let dungeon_frame = dungeon.then_some(booted.frame);

    let events = lock(&events);
    let mut counts = serde_json::Map::new();
    for e in events.iter() {
        let n = counts
            .entry(e["ev"].as_str().unwrap_or("").to_owned())
            .or_insert(json!(0));
        *n = json!(n.as_u64().unwrap_or(0) + 1);
    }
    let summary = json!({"ev": "summary", "sha1": digest, "dungeon_frame": dungeon_frame,
                         "structptr_at_end": hex(ram.u32(STRUCT_PTR).map_err(|e| e.to_string())?),
                         "hook_counts": counts});
    let mut o = std::fs::File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    for e in events.iter().take(400).chain([&summary]) {
        writeln!(o, "{e}").map_err(|e| e.to_string())?;
    }
    println!("{summary}");
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hex(v: u32) -> String {
    format!("{v:#x}")
}

/// The dump's SHA-1; only the supported dump is accepted (docs/supported-dumps.md).
fn sha1_of(rom: &Path) -> Result<String, String> {
    let data = std::fs::read(rom).map_err(|e| format!("{}: {e}", rom.display()))?;
    let id = rescue_nds::rom::identify_bytes(&data)
        .map_err(|e| format!("unsupported dump ({e}); see docs/supported-dumps.md"))?;
    Ok(id.dump().sha1.to_string())
}
