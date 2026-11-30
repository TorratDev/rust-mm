//! Bag, drop, pickup and use probe on the supported Blue dump (#465 P1), ported from
//! `verification/v7-trace/items_bag_probe.py` to dust (#665).
//!
//! Boots to the first dungeon floor (the LCG-synced boot of `rescue-trace-harness capture`, or
//! a dust state with --state), runs 60 frames, pokes one bag item into slot 0, sets the bag gate
//! gDungeon+0x64C to 1, then drives the menu: Items -> item -> Place (drop), step off and on to
//! pick it up, then (--steps use) Items -> Gummi -> eat. After the drop, the pickup and the use
//! it logs the bag (60 bytes), numItems (s16 gDungeon+0x3424) and floor slot bytes. Exec hooks
//! log entry to: 02173CCC drop, 021440B0 SpawnItem, 021441D8 pickup, 02143F98 RemoveItemAt,
//! 0217371C use. State is read at hook time, before the function runs.
//!
//! Menu keys: W A W A W X DOWN A A [DOWN A], W = 200 idle frames, keys held 4 frames, 20 frame
//! gap. `frame` counts the probe's frames after the boot, as in the Python.
//!
//! Unlike the Python, --state is a boot-end state (`capture --make-state`, or --save-state
//! here, which saves at the boot end), and the 60 settle frames run after it either way.
//!
//! Usage: items_bag_probe ROM OUT.jsonl --firmware FW [--item ID] [--qty N] [--steps drop|use]
//!                        [--state FILE] [--save-state FILE]
//! Keep OUT, states and the firmware outside the repository.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{
    Emu, G_DUNGEON, LaunchOptions, Ram, Result as EmuResult, SessionOptions, key_by_name, keymask,
};
use rescue_trace_harness::capture::synced_boot;
use serde_json::{Value, json};

const INV_PTR: u32 = 0x020DECF8;
const NUM_ITEMS: u32 = 0x3424;
const FLOOR_ITEMS: u32 = 0x3364;
const ITEM_ENTS: u32 = 0x113B4;
const BAG_GATE: u32 = 0x64C;
const HOOKS: [(u32, &str); 5] = [
    (0x02173CCC, "drop"),
    (0x021440B0, "spawn_item"),
    (0x021441D8, "pickup"),
    (0x02143F98, "remove_item_at"),
    (0x0217371C, "use"),
];
const W: &str = "W";
const OPEN_ITEM: [&str; 5] = [W, "X", "DOWN", "A", "A"];

fn hexs(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn dump(ram: &Ram, frame: u64, name: &str) -> EmuResult<Value> {
    let dg = ram.u32(G_DUNGEON)?;
    let inv = ram.u32(INV_PTR)?;
    let n = if dg != 0 {
        Some(ram.s16(dg + NUM_ITEMS)?)
    } else {
        None
    };
    let mut rec = json!({"frame": frame, "ev": name, "numItems": n});
    if inv != 0 {
        rec["bag"] = hexs(&ram.bytes(inv, 60)?).into();
    }
    if dg != 0 {
        let top = (i32::from(n.unwrap_or(0)).clamp(0, 64) + 1).min(64) as u32; // one past numItems
        rec["floor"] = hexs(&ram.bytes(dg + FLOOR_ITEMS, 3 * top)?).into();
        let mut ents = Vec::new();
        for i in 0..top {
            let p = ram.u32(dg + ITEM_ENTS + 4 * i)?;
            ents.push(if p != 0 { ram.u32(p)? } else { 0 });
        }
        rec["ents"] = ents.into();
    }
    Ok(rec)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("items_bag_probe: {e}");
            ExitCode::from(2)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<(), String> {
    let usage = "usage: items_bag_probe ROM OUT.jsonl --firmware FW [--item ID] [--qty N] [--steps drop|use] [--state FILE] [--save-state FILE]";
    let (mut pos, mut firmware, mut state, mut save_state) = (Vec::new(), None, None, None);
    let (mut item, mut qty, mut steps) = (0x20u32, 1u32, "drop".to_owned());
    let int0 = |s: &str| match s.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--firmware" => firmware = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--state" => state = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--save-state" => save_state = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--item" => item = it.next().and_then(|v| int0(&v)).ok_or(usage)?,
            "--qty" => qty = it.next().and_then(|v| v.parse().ok()).ok_or(usage)?,
            "--steps" => {
                steps = it
                    .next()
                    .filter(|s| s == "drop" || s == "use")
                    .ok_or(usage)?
            }
            _ if arg.starts_with("--") => return Err(usage.into()),
            _ => pos.push(PathBuf::from(arg)),
        }
    }
    let [rom, out] = <[PathBuf; 2]>::try_from(pos).map_err(|_| usage)?;
    let digest = sha1_of(&rom)?;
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
    let frame = Arc::new(AtomicU64::new(0));
    let events: Arc<Mutex<Vec<Value>>> = Arc::default();
    let cycle = |n: u32| -> Result<(), String> {
        for _ in 0..n {
            frame.fetch_add(1, Relaxed);
            emu.cycle().map_err(e)?;
        }
        Ok(())
    };
    let press = |name: &str| -> Result<(), String> {
        emu.keypad_update(keymask(key_by_name(name).ok_or("bad key")?))
            .map_err(e)?;
        cycle(4)?;
        emu.keypad_update(0).map_err(e)?;
        cycle(20)
    };
    let send = |keys: &[&str]| -> Result<(), String> {
        for k in keys {
            if *k == W { cycle(200)? } else { press(k)? }
        }
        Ok(())
    };

    match &state {
        Some(s) => emu.load_state(s).map_err(e)?,
        None => {
            synced_boot(&emu, Default::default())?;
            if let Some(s) = &save_state {
                emu.save_state(std::path::absolute(s).map_err(|e| e.to_string())?)
                    .map_err(e)?;
            }
        }
    }
    emu.keypad_update(0).map_err(e)?;
    cycle(60)?;

    let dg = ram.u32(G_DUNGEON).map_err(e)?;
    let inv = ram.u32(INV_PTR).map_err(e)?;
    ram.write(inv, &[1, qty as u8, item as u8]).map_err(e)?;
    ram.write_u8(dg + BAG_GATE, 1).map_err(e)?;
    let push = |name: &str| -> Result<(), String> {
        let rec = dump(&ram, frame.load(Relaxed), name).map_err(e)?;
        events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(rec);
        Ok(())
    };
    push("start")?;

    let hooks = emu.hooks();
    for (addr, name) in HOOKS {
        let (events, frame) = (Arc::clone(&events), Arc::clone(&frame));
        hooks
            .exec(addr, move |ctx, _| {
                let rec = dump(&ctx.ram, frame.load(Relaxed), &format!("hook_{name}"))?;
                events
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(rec);
                Ok(())
            })
            .map_err(e)?;
    }

    send(&[W, "A", W, "A"])?; // dismiss the tutorial boxes
    if steps == "drop" {
        send(&[OPEN_ITEM.as_slice(), &["DOWN", "A"]].concat())?;
        cycle(120)?;
        push("after_drop")?;
        send(&["LEFT", "RIGHT"])?;
        cycle(120)?;
        push("after_pickup")?;
    } else {
        send(&[OPEN_ITEM.as_slice(), &["A"]].concat())?;
        cycle(120)?;
        push("after_use")?;
    }

    let mut events = events.lock().unwrap_or_else(PoisonError::into_inner);
    events.push(json!({"ev": "end", "sha1": digest, "item": item, "qty": qty}));
    let mut o = std::fs::File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    for ev in events.iter() {
        writeln!(o, "{ev}").map_err(|e| e.to_string())?;
        println!("{ev}");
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
