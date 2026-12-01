//! #278 runtime probe (P1-P5), port of `verification/v7-trace/ai_runtime_probe.py` to dust
//! (#664).
//!
//! Usage: `ai_runtime_probe ROM OUT.json [--turn-frames N] [--max-boot N] [--firmware FW]
//! [--state STATE]`
//!
//! ROM is a scratch-named copy of pmdb.nds outside the repo; OUT.json is outside the repo too.
//! Hooks (ARM9 exec): 0x02076B28 (subs pc,lr,#4 ctx restore, target=r14-4), 0x0207D518 (blx r1
//! list walker), 0x02076328/0x02076340 (blx r2 in 02076280), 0x02185548 (str into candidate
//! array), plus write watches on 0x02135394 (hook cell) and words 0x021B485C..+0x50,
//! 0x021B3F44. P5: info+6 of team/wild at each turn trigger.
//!
//! Without `--state` it boots with `boot_to_dungeon.txt` by frame number, as the Python probe
//! does; on dust that boot drifts (docs/golden-traces.md, "On dust"). `--state` loads a dust
//! state made at the first dungeon frame (`rescue-trace-harness capture --make-state`) instead;
//! frames then count from the state, which is dungeon frame 0.

use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use rescue_emu_probe::{
    Emu, G_DUNGEON, LaunchOptions, Ram, Result, SessionOptions, TEAM, TRIGGER, WILD, parse_inputs,
};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

const HERE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../verification/v7-trace");

type Counts = BTreeMap<String, u64>;

#[derive(Default)]
struct St {
    frame: u32,
    in_dungeon: bool,
    ctx_targets: Counts,
    walker: Counts,
    hook_blx: Counts,
    cand_store: Counts,
    writes: Counts,
    p5: Counts,
    first: BTreeMap<String, (u32, bool)>,
    pend: BTreeSet<u32>,
}

fn inc(d: &mut Counts, k: String) {
    *d.entry(k).or_default() += 1;
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ai_runtime_probe: {e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut pos = Vec::new();
    let (mut turn_frames, mut max_boot, mut firmware, mut state) = (3000u32, 30000u32, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--turn-frames" => turn_frames = val()?.parse()?,
            "--max-boot" => max_boot = val()?.parse()?,
            "--firmware" => firmware = Some(val()?.into()),
            "--state" => state = Some(val()?),
            _ => pos.push(a),
        }
    }
    let [rom, out_path] = pos.as_slice() else {
        return Err("usage: ai_runtime_probe ROM OUT.json [--turn-frames N] [--max-boot N] [--firmware FW] [--state STATE]".into());
    };
    let opts = LaunchOptions {
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
        ..Default::default()
    };
    let emu = Emu::launch(rom, &opts)?;
    let ram = emu.ram();
    let mut dungeon_frame = None;
    if let Some(state) = &state {
        emu.load_state(state)?; // before the hooks: dust drops overlay hooks across a load
        dungeon_frame = Some(0);
    }
    let st = Arc::new(Mutex::new(St {
        in_dungeon: dungeon_frame.is_some(),
        ..St::default()
    }));

    let s = Arc::clone(&st);
    emu.register_exec(0x0207_6B28, move |_, hit| {
        let mut st = lock(&s);
        let k = format!("{:#x}", hit.regs.gprs[14].wrapping_sub(4));
        inc(&mut st.ctx_targets, k.clone());
        let v = (st.frame, st.in_dungeon);
        st.first.entry(format!("ctx{k}")).or_insert(v);
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(0x0207_D518, move |_, hit| {
        let mut st = lock(&s);
        let k = format!("{:#x}", hit.regs.gprs[1]);
        inc(&mut st.walker, k.clone());
        let v = (st.frame, st.in_dungeon);
        st.first.entry(format!("walk{k}")).or_insert(v);
        Ok(())
    })?;
    for (ad, name) in [(0x0207_6328, "hook02135394"), (0x0207_6340, "cb021353AC")] {
        let s = Arc::clone(&st);
        emu.register_exec(ad, move |_, hit| {
            inc(
                &mut lock(&s).hook_blx,
                format!("{name}:{:#x}", hit.regs.gprs[2]),
            );
            Ok(())
        })?;
    }
    let s = Arc::clone(&st);
    emu.register_exec(0x0218_5548, move |_, hit| {
        let r = &hit.regs.gprs;
        inc(
            &mut lock(&s).cand_store,
            format!("r4={} r0={:#x}", r[4], r[0]),
        );
        Ok(())
    })?;
    let watch: Vec<u32> = std::iter::once(0x0213_5394)
        .chain((0..21).map(|i| 0x021B_485C + 4 * i))
        .chain([0x021B_3F44])
        .collect();
    for &ad in &watch {
        let s = Arc::clone(&st);
        emu.register_write(ad, 4, move |_, hit| {
            let mut st = lock(&s);
            // dust's r15 at a write hit is the store + 8, DeSmuME's (the Python key) the store
            // + 4: seen on all 8 in-dungeon write sites (#664)
            let k = format!(
                "{ad:08x} pc={:08x} dungeon={}",
                hit.regs.gprs[15].wrapping_sub(4),
                if st.in_dungeon { "True" } else { "False" }
            );
            inc(&mut st.writes, k);
            st.pend.insert(ad);
            Ok(())
        })?;
    }
    let s = Arc::clone(&st);
    emu.register_exec(TRIGGER, move |ram: &Ram, _| -> Result<()> {
        let d = ram.u32(G_DUNGEON)?;
        if d == 0 {
            return Ok(());
        }
        let mut st = lock(&s);
        for (grp, base, n) in [("team", TEAM, 4), ("wild", WILD, 16)] {
            for i in 0..n {
                let e = ram.u32(d + base + 4 * i)?;
                if e != 0 && ram.u32(e)? != 0 {
                    let info = ram.u32(e + 0x70)?;
                    inc(&mut st.p5, format!("{grp} info+6={}", ram.u8(info + 6)?));
                }
            }
        }
        Ok(())
    })?;

    let boot = parse_inputs(format!("{HERE}/boot_to_dungeon.txt"))?;
    let turns = parse_inputs(format!("{HERE}/turn_inputs.txt"))?;
    let mut vals: Vec<Value> = Vec::new();
    let mut f = u32::from(state.is_some()); // with a state, frame 0 is the dungeon frame
    while f < max_boot + turn_frames {
        lock(&st).frame = f;
        match dungeon_frame {
            None => {
                if let Some(&m) = boot.get(&f) {
                    emu.keypad_update(m)?;
                }
            }
            Some(d) => {
                let t = f - d;
                if let Some(&m) = turns.get(&t) {
                    emu.keypad_update(m)?;
                }
                if t >= turn_frames {
                    break;
                }
            }
        }
        emu.cycle()?;
        let pend = std::mem::take(&mut lock(&st).pend);
        for ad in pend {
            vals.push(json!([
                f,
                format!("{ad:#x}"),
                format!("{:#x}", ram.u32(ad)?)
            ]));
        }
        if dungeon_frame.is_none() && f % 10 == 0 && ram.u32(G_DUNGEON)? != 0 {
            dungeon_frame = Some(f);
            lock(&st).in_dungeon = true;
        }
        f += 1;
    }

    let chain = |head_lit: u32| -> Result<Value> {
        let mut out = Vec::new();
        let headp = ram.u32(head_lit)?;
        let mut node = if headp != 0 { ram.u32(headp)? } else { 0 };
        while node != 0 && out.len() < 32 {
            out.push(json!([
                format!("{:#x}", ram.u32(node)?),
                format!("{:#x}", ram.u32(node + 4)?)
            ]));
            node = ram.u32(node + 8)?;
        }
        Ok(
            json!({"literal": format!("{head_lit:#x}"), "head_cell": format!("{headp:#x}"), "nodes_fn_arg": out}),
        )
    };
    let lists = json!({"pre_sleep_0207d920": chain(0x0207_D920)?, "post_sleep_0207d940": chain(0x0207_D940)?});
    let mut lits = BTreeMap::new();
    for x in [
        0x0207_D920u32,
        0x0207_D940,
        0x0201_981C,
        0x0201_9820,
        0x0201_9824,
    ] {
        lits.insert(format!("{x:#x}"), format!("{:#x}", ram.u32(x)?));
    }
    let mut fin = BTreeMap::new();
    for &ad in &watch {
        fin.insert(format!("{ad:#x}"), format!("{:#x}", ram.u32(ad)?));
    }
    let st = lock(&st);
    let first: BTreeMap<&String, Value> = st
        .first
        .iter()
        .map(|(k, &(f, d))| (k, json!([f, d])))
        .collect();
    let out = json!({"dungeon_frame": dungeon_frame, "last_frame": f, "ctx_restore_targets": st.ctx_targets,
        "walker_callbacks": st.walker, "blx_02076280": st.hook_blx, "cand_store_02185548": st.cand_store,
        "writes": st.writes, "write_values_first60": &vals[..vals.len().min(60)],
        "write_values_total": vals.len(), "final_values": fin, "first_seen": first, "sleep_lists": lists,
        "sleep_literals": lits, "p5_info6": st.p5});
    let s = serde_json::to_string_pretty(&out)?;
    std::fs::write(out_path, &s)?;
    println!(
        "{}",
        Sha1::digest(s.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
