//! #270 P1 probe: does the message display 02154BF0 advance the global LCG (sPRNGState
//! 020DF704)? The port of `verification/v7-trace/msg_lcg_probe.py` to dust (#662).
//!
//! Starts from `--state`, a dust state at the first floor (the Python probe boots there with
//! boot_to_dungeon.txt; DeSmuME states do not load in dust), then plays combat_inputs.txt from
//! the dungeon frame. NFRAMES counts from power-on, as in the Python probe: the dungeon part is
//! NFRAMES - DFR - 1 frames, DFR being `--dungeon-frame` (default: dust's frame in the state;
//! pass DeSmuME's, 24960, to play as many frames as the Python probe), and events are numbered
//! DFR + t.
//!
//! FORCED, not natural: from the NTH-th RunMonsterAI entry on, pokes info+0xd9=1 and
//! info+0x40=POKE40 so that step 4 calls 02154BF0 at 021880d4; info+0x40 is cleared on return.
//! Logs entry/return LCG and LCG writes.
//!
//! Usage: msg_lcg_probe ROM OUT.json NFRAMES NTH POKE40 --state STATE [--dungeon-frame DFR]
//!        [--firmware FW] [--inputs DIR]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rescue_emu_probe::rng::{register_exec_in_hook, register_write, remove_hook, write_u8};
use rescue_emu_probe::{Emu, HookId, LaunchOptions, Ram, S_PRNG, SessionOptions, parse_inputs};
use serde_json::{Value, json};

type Res<T> = Result<T, String>;

#[derive(Default)]
struct St {
    fr: u64,
    ev: Vec<Value>,
    ai: u64,
    depth: u32,
    watch: bool,
    info: Option<u32>,
    n910: u64,
    n910_at: u64,
    bf0_lcg: u32,
    ret_hooks: BTreeSet<u32>,
    hooks: Vec<HookId>,
    errors: Vec<String>,
}

impl St {
    fn log(&mut self, items: Vec<Value>) {
        let mut row = vec![json!(self.fr)];
        row.extend(items);
        self.ev.push(Value::Array(row));
    }
}

fn hex(v: u32) -> Value {
    json!(format!("{v:#x}"))
}

fn on_ret(st: &Mutex<St>, ram: &Ram) -> rescue_emu_probe::Result<()> {
    let mut s = st.lock().unwrap();
    if s.depth == 0 {
        return Ok(());
    }
    s.depth = 0;
    let info = s
        .info
        .ok_or_else(|| std::io::Error::other("bf0 returned before the first poke"))?;
    write_u8(ram, info + 0x40, 0)?;
    let lcg = ram.u32(S_PRNG)?;
    let (inside, before) = (s.n910 - s.n910_at, s.bf0_lcg);
    s.log(vec![
        json!("bf0_return"),
        json!("n910_inside"),
        json!(inside),
        json!("lcg_before"),
        hex(before),
        json!("lcg_after"),
        hex(lcg),
        json!("changed"),
        json!(before != lcg),
    ]);
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("msg_lcg_probe: {e}");
        std::process::exit(1);
    }
}

fn run() -> Res<()> {
    let mut pos = Vec::new();
    let (mut state, mut dfr, mut firmware) = (None, None, None);
    let mut inputs = PathBuf::from("verification/v7-trace");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut val = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--state" => state = Some(PathBuf::from(val()?)),
            "--dungeon-frame" => dfr = Some(val()?.parse::<u64>().map_err(|e| e.to_string())?),
            "--firmware" => firmware = Some(PathBuf::from(val()?)),
            "--inputs" => inputs = val()?.into(),
            _ => pos.push(arg),
        }
    }
    let usage = "usage: msg_lcg_probe ROM OUT.json NFRAMES NTH POKE40 --state STATE [--dungeon-frame DFR] [--firmware FW] [--inputs DIR]";
    let [rom, out, nframes, nth, poke40] =
        <[String; 5]>::try_from(pos).map_err(|_| usage.to_owned())?;
    let state = state.ok_or(usage)?;
    let nframes: u64 = nframes.parse().map_err(|_| usage.to_owned())?;
    let nth: u64 = nth.parse().map_err(|_| usage.to_owned())?;
    let poke40 = match poke40.strip_prefix("0x") {
        Some(h) => u8::from_str_radix(h, 16),
        None => poke40.parse(),
    }
    .map_err(|_| usage.to_owned())?;
    let opts = LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    };
    let emu = Emu::launch(&rom, &opts).map_err(|e| e.to_string())?;
    let e = |e: rescue_emu_probe::Error| e.to_string();
    emu.load_state(&state).map_err(e)?;
    let dfr = match dfr {
        Some(d) => d,
        None => emu.block_on(emu.session().status()).map_err(e)?.frame,
    };
    let turns = parse_inputs(inputs.join("combat_inputs.txt")).map_err(|e| e.to_string())?;
    let st = Arc::new(Mutex::new(St::default()));

    let s = Arc::clone(&st);
    emu.register_exec(0x0218_8030, move |ram, hit| {
        let mut g = s.lock().unwrap();
        g.ai += 1;
        if g.ai >= nth {
            let ent = hit.regs.gprs[0];
            let info = ram.u32(ent + 0x70)?;
            let items = vec![
                json!("FORCE_poke"),
                hex(ent),
                hex(info),
                json!("info98"),
                json!(ram.u8(info + 0x98)?),
                json!("info6"),
                json!(ram.u8(info + 6)?),
                json!("d9_was"),
                json!(ram.u8(info + 0xd9)?),
                json!("40_was"),
                json!(ram.u8(info + 0x40)?),
            ];
            g.log(items);
            write_u8(ram, info + 0xd9, 1)?;
            if poke40 != 0 {
                write_u8(ram, info + 0x40, poke40)?;
            }
            g.info = Some(info);
            g.watch = true;
        }
        Ok(())
    })
    .map_err(e)?;
    let s = Arc::clone(&st);
    emu.register_exec(0x0215_4BF0, move |ram, hit| {
        let r = &hit.regs.gprs;
        let (lr, lcg) = (r[14], ram.u32(S_PRNG)?);
        let mut g = s.lock().unwrap();
        g.log(vec![
            json!("bf0_entry"),
            hex(lr),
            json!("r0"),
            hex(r[0]),
            json!("r1"),
            hex(r[1]),
            json!("lcg"),
            hex(lcg),
        ]);
        g.n910_at = g.n910;
        g.bf0_lcg = lcg;
        g.depth = 1;
        if g.ret_hooks.insert(lr) {
            let s2 = Arc::clone(&s);
            let id = register_exec_in_hook(ram, lr, move |ram, _| {
                if let Err(err) = on_ret(&s2, ram) {
                    s2.lock().unwrap().errors.push(err.to_string());
                }
            })?;
            g.hooks.push(id);
        }
        Ok(())
    })
    .map_err(e)?;
    let s = Arc::clone(&st);
    emu.register_exec(0x0215_4910, move |ram, hit| {
        let mut g = s.lock().unwrap();
        g.n910 += 1;
        if g.watch {
            let lcg = ram.u32(S_PRNG)?;
            g.log(vec![
                json!("910_entry"),
                hex(hit.regs.gprs[14]),
                json!("lcg"),
                hex(lcg),
            ]);
        }
        Ok(())
    })
    .map_err(e)?;
    for (addr, name) in [(0x0213_AFA8, "AFA8_entry"), (0x0213_AD54, "AD54_entry")] {
        let s = Arc::clone(&st);
        emu.register_exec(addr, move |_, _| {
            let mut g = s.lock().unwrap();
            if g.watch {
                g.log(vec![json!(name)]);
            }
            Ok(())
        })
        .map_err(e)?;
    }
    let s = Arc::clone(&st);
    register_write(&emu, S_PRNG, 4, move |ram, hit| {
        let mut g = s.lock().unwrap();
        if g.watch {
            let (depth, val) = (g.depth, ram.u32(S_PRNG)?);
            g.log(vec![
                json!("lcg_write"),
                hex(hit.regs.gprs[15]),
                json!("depth"),
                json!(depth),
                json!("val"),
                hex(val),
            ]);
        }
        Ok(())
    })
    .map_err(e)?;

    // The Python probe's first dungeon frame is t = 1 (it finds the dungeon after frame DFR's cycle).
    let mut f = dfr + 1;
    while f < nframes {
        st.lock().unwrap().fr = f;
        if let Some(&m) = u32::try_from(f - dfr).ok().and_then(|t| turns.get(&t)) {
            emu.keypad_update(m).map_err(e)?;
        }
        emu.cycle().map_err(e)?;
        f += 1;
    }
    let mut g = st.lock().unwrap();
    for id in std::mem::take(&mut g.hooks) {
        remove_hook(&emu, id).map_err(e)?;
    }
    if let Some(err) = g.errors.first() {
        return Err(err.clone());
    }
    let n = g.ev.len();
    let doc = json!({"dungeon_frame": dfr, "events": g.ev, "n": n});
    std::fs::write(
        &out,
        serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    println!("{n}");
    Ok(())
}
