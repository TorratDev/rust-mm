//! The status-probe harness of #359, port of `verification/v7-trace/status_probe.py` to dust
//! (#664), run here with the jobs of `status_durations.py` (its main user) by default.
//!
//! Loads a savestate on the first dungeon floor (120 frames after the first dungeon frame) and
//! calls a game function from the turn gate with set registers and stack arguments. Probe-only
//! patches (message printers return at once) are written to emulator RAM, never to files. The
//! ROM and the savestate stay outside the repo; the probe prints values read from RAM only.
//!
//! Usage: `status_probe ROM OUT_DIR [--firmware FW] [--base STATE] [--samples N]
//! [--job NAME ADDR ARGS WATCH]... [NAME...]`
//!
//! The state is `$RESCUE_STATE` (a dust state) if it exists, else `OUT_DIR/dungeon1.state`,
//! made once: from `--base` (a dust state at the first dungeon frame, from
//! `rescue-trace-harness capture --make-state`) plus 120 frames, or without it by booting
//! `boot_to_dungeon.txt` by frame number as the Python probe does (that boot drifts on dust).
//!
//! Each job calls `ADDR(ARGS)` (comma-separated; `L` and `P` are the leader and partner
//! entities) `--samples` times (default 24), each from a fresh load with the dungeon RNG
//! reseeded, and prints one line, as `status_durations.py` does: the leader info bytes at the
//! WATCH offsets read back, the `CalculateStatusTurns` (pair, flag) seen, and the number of
//! `DungeonRandInt` draws. Without `--job`, the jobs are `status_durations.py`'s, filtered by
//! the NAMEs given.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{Emu, G_DUNGEON, HookId, LaunchOptions, Ram, SessionOptions, parse_inputs};
use serde_json::json;

const HERE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../verification/v7-trace");
/// gDungeon offsets: 4 team slots.
const TEAM: u32 = 0x11314;
/// gDungeonRngState.
const RNG: u32 = 0x021B_3F58;
/// Natural turn-gate call site, used to host the calls.
const GATE: u32 = 0x0214_2AE4;
/// Return sentinel for a called function.
const SENT: u32 = 0x0218_F168;
const MSG_PRINTERS: [u32; 2] = [0x0215_4B8C, 0x0215_4BF0];
const BX_LR: u32 = 0xE12F_FF1E;
const DUNGEON_RAND_INT: u32 = 0x0219_D058;
const CALCULATE_STATUS_TURNS: u32 = 0x0219_CF28;

/// `status_durations.py`'s jobs: name, function, args, watched leader info offsets.
const JOBS: &[(&str, u32, &str, &[u32])] = &[
    ("nightmare_0215E03C", 0x0215_E03C, "P,L", &[0x99, 0x9A]),
    ("hypnosis_0215E07C", 0x0215_E07C, "P,L", &[0x99, 0x9A]),
    (
        "paralysis_021885A0_flag1",
        0x0218_85A0,
        "P,L,1",
        &[0x9B, 0x9C],
    ),
    ("burn_0218A710", 0x0218_A710, "P,L,0,0", &[0x9B, 0x9C, 0x9D]),
    ("cringe_021887E0", 0x0218_87E0, "P,L,0", &[0xAC, 0xAD]),
    ("smokescreen_0215D5BC", 0x0215_D5BC, "P,L", &[0xC4, 0xC5]),
    ("focus_0218D5F0", 0x0218_D5F0, "P,L", &[0xC4, 0xC5]),
    (
        "rage_0215DCC8",
        0x0215_DCC8,
        "P,L,0x02100000",
        &[0xAE, 0xAF],
    ),
    ("leech_02163204", 0x0216_3204, "P,L", &[0xB8, 0xC1]),
    (
        "speeddown_021882D0",
        0x0218_82D0,
        "P,L,1,0",
        &[0xE9, 0xEA, 0xE0],
    ),
];

type Res<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct St {
    rolls: Vec<u32>,
    cs_calls: Vec<((i16, i16), u32)>,
    done: bool,
    active: bool,
    pending: Option<(u32, Vec<u32>)>,
}

struct Probe {
    emu: Emu,
    ram: Ram,
    state_path: PathBuf,
    team: [u32; 2],
    st: Arc<Mutex<St>>,
    hooks: Vec<HookId>,
}

fn lock(s: &Mutex<St>) -> std::sync::MutexGuard<'_, St> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Probe {
    fn new(rom: &str, out_dir: &Path, firmware: Option<PathBuf>, base: Option<&str>) -> Res<Self> {
        std::fs::create_dir_all(out_dir)?;
        let opts = LaunchOptions {
            session: SessionOptions {
                firmware,
                ..Default::default()
            },
            ..Default::default()
        };
        let emu = Emu::launch(rom, &opts)?;
        let ram = emu.ram();
        // The shared library state when it exists; else build one in out_dir.
        let state_path = std::env::var_os("RESCUE_STATE")
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .unwrap_or_else(|| out_dir.join("dungeon1.state"));
        if !state_path.exists() {
            make_state(&emu, &ram, &state_path, base)?;
        }
        emu.load_state(&state_path)?;
        let gd = ram.u32(G_DUNGEON)?;
        let team = [ram.u32(gd + TEAM)?, ram.u32(gd + TEAM + 4)?];
        let mut probe = Probe {
            emu,
            ram,
            state_path,
            team,
            st: Arc::default(),
            hooks: Vec::new(),
        };
        probe.hook()?;
        Ok(probe)
    }

    /// (Re)registers the hooks. dust drops exec hooks on overlay code across a state load
    /// (#661), and these are all in overlays, so `fresh` calls this after each load.
    fn hook(&mut self) -> Res<()> {
        for id in self.hooks.drain(..) {
            self.emu.block_on(self.emu.session().remove_hook(id))?;
        }
        let s = Arc::clone(&self.st);
        self.hooks
            .push(self.emu.register_exec(DUNGEON_RAND_INT, move |_, hit| {
                lock(&s).rolls.push(hit.regs.gprs[0]);
                Ok(())
            })?);
        let s = Arc::clone(&self.st);
        self.hooks.push(
            self.emu
                .register_exec(CALCULATE_STATUS_TURNS, move |ram, hit| {
                    let p = hit.regs.gprs[1];
                    let pair = (ram.s16(p)?, ram.s16(p + 2)?);
                    lock(&s).cs_calls.push((pair, hit.regs.gprs[2] & 0xFF));
                    Ok(())
                })?,
        );
        let s = Arc::clone(&self.st);
        self.hooks
            .push(self.emu.register_exec(GATE, move |ram, hit| {
                let mut st = lock(&s);
                if st.active {
                    return Ok(());
                }
                let Some((addr, args)) = st.pending.take() else {
                    return Ok(());
                };
                st.active = true;
                st.rolls.clear();
                st.cs_calls.clear();
                for (i, &a) in args.iter().take(4).enumerate() {
                    ram.set_reg(i as u32, a)?;
                }
                if args.len() > 4 {
                    // stack arguments, as the ARM ABI passes them.
                    let sp = hit.regs.gprs[13].wrapping_sub(32) & !7;
                    for (j, &a) in args[4..].iter().enumerate() {
                        ram.write_u32(sp + 4 * j as u32, a)?;
                    }
                    ram.set_reg(13, sp)?;
                }
                ram.set_reg(14, SENT)?;
                ram.set_reg(15, addr)
            })?);
        let s = Arc::clone(&self.st);
        self.hooks.push(self.emu.register_exec(SENT, move |ram, _| {
            let mut st = lock(&s);
            if st.active {
                st.active = false;
                st.done = true;
                ram.set_reg(15, GATE)?; // park until the next reload
            }
            Ok(())
        })?);
        Ok(())
    }

    fn info(&self, ent: u32) -> Res<u32> {
        Ok(self.ram.u32(ent + 0x70)?)
    }

    /// Reloads the floor, silences the message printers, reseeds the dungeon RNG from k.
    fn fresh(&mut self, k: u32) -> Res<()> {
        self.emu.load_state(&self.state_path)?;
        self.hook()?;
        for a in MSG_PRINTERS {
            self.ram.write_u32(a, BX_LR)?;
        }
        self.ram
            .write_u32(RNG, 0x9E37_79B1u32.wrapping_mul(k + 1).wrapping_add(12345))?;
        let mut st = lock(&self.st);
        (st.active, st.done, st.pending) = (false, false, None);
        Ok(())
    }

    /// Runs addr(args) once, from the turn gate. Returns (finished, frames used).
    fn call(&self, addr: u32, args: Vec<u32>, max_frames: u32) -> Res<(bool, u32)> {
        {
            let mut st = lock(&self.st);
            st.done = false;
            st.pending = Some((addr, args));
        }
        let mut n = 0;
        while !lock(&self.st).done && n < max_frames {
            self.emu.cycle()?;
            n += 1;
        }
        Ok((lock(&self.st).done, n))
    }
}

fn make_state(emu: &Emu, ram: &Ram, path: &Path, base: Option<&str>) -> Res<()> {
    if let Some(base) = base {
        emu.load_state(base)?;
    } else {
        let boot = parse_inputs(format!("{HERE}/boot_to_dungeon.txt"))?;
        let mut f = 0;
        loop {
            if f >= 30000 {
                return Err("never reached a dungeon".into());
            }
            if let Some(&m) = boot.get(&f) {
                emu.keypad_update(m)?;
            }
            emu.cycle()?;
            if f % 10 == 0 && ram.u32(G_DUNGEON)? != 0 {
                break;
            }
            f += 1;
        }
    }
    for _ in 0..120 {
        emu.cycle()?;
    }
    emu.save_state(path)?;
    Ok(())
}

fn parse_u32(s: &str) -> Res<u32> {
    Ok(match s.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(h, 16)?,
        None => s.parse()?,
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("status_probe: {e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Res<()> {
    let mut pos = Vec::new();
    let (mut firmware, mut base, mut samples) = (None, None, 24u32);
    let mut jobs: Vec<(String, u32, String, Vec<u32>)> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--firmware" => firmware = Some(val()?.into()),
            "--base" => base = Some(val()?),
            "--samples" => samples = val()?.parse()?,
            "--job" => {
                let (name, addr, jargs, watch) = (val()?, val()?, val()?, val()?);
                let watch = watch.split(',').map(parse_u32).collect::<Res<_>>()?;
                jobs.push((name, parse_u32(&addr)?, jargs, watch));
            }
            _ => pos.push(a),
        }
    }
    let [rom, out_dir, which @ ..] = pos.as_slice() else {
        return Err("usage: status_probe ROM OUT_DIR [--firmware FW] [--base STATE] [--samples N] [--job NAME ADDR ARGS WATCH]... [NAME...]".into());
    };
    if jobs.is_empty() {
        jobs = JOBS
            .iter()
            .map(|&(n, a, j, w)| (n.to_owned(), a, j.to_owned(), w.to_vec()))
            .collect();
    }
    let mut pr = Probe::new(rom, Path::new(out_dir), firmware, base.as_deref())?;
    let [l, p] = pr.team;
    let li = pr.info(l)?;
    for (name, addr, jargs, watch) in &jobs {
        if !which.is_empty() && !which.contains(name) {
            continue;
        }
        let call_args = jargs
            .split(',')
            .map(|a| match a {
                "L" => Ok(l),
                "P" => Ok(p),
                _ => parse_u32(a),
            })
            .collect::<Res<Vec<u32>>>()?;
        let mut res: BTreeMap<Vec<u8>, u32> = BTreeMap::new();
        let mut draws: BTreeMap<String, u32> = BTreeMap::new();
        let (mut cst, mut fails) = (None, 0);
        for k in 0..samples {
            pr.fresh(k)?;
            let (ok, _) = pr.call(*addr, call_args.clone(), 900)?;
            if !ok {
                fails += 1;
                continue;
            }
            let mut got = Vec::new();
            for &o in watch {
                got.push(pr.ram.u8(li + o)?);
            }
            *res.entry(got).or_default() += 1;
            let st = lock(&pr.st);
            *draws.entry(st.rolls.len().to_string()).or_default() += 1;
            cst = Some(
                st.cs_calls
                    .iter()
                    .map(|&((a, b), f)| json!([[a, b], f]))
                    .collect::<Vec<_>>(),
            );
        }
        let watch: Vec<String> = watch.iter().map(|w| format!("{w:#x}")).collect();
        let results: Vec<_> = res.iter().map(|(k, v)| json!([k, v])).collect();
        println!(
            "{name} {}",
            json!({"watch": watch, "results": results, "draws": draws, "calc_status_turns": cst, "fails": fails})
        );
    }
    Ok(())
}
