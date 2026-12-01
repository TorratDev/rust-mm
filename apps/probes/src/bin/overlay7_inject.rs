//! Overlay-7 probe on the supported Blue dump (#161 P3). FAULT INJECTION, not a game path.
//! Port of `verification/v7-trace/overlay7_inject.py` on dust (#663).
//!
//! Boots the ROM with the harness boot inputs. With --force-at N, the title-menu result is
//! forced to 5 (choice 5) on the first title return at or after frame N, by writing r0 and r8
//! at 0x0201F6A0 (the instruction after the call to FUN_020628BC in GameLoop_Async). That
//! sends GameLoop_Async to RunOverlay7Mode, which enters overlay 7 at ov_0007::02139F80. The
//! entry is counted, and an optional key is pressed --press KEY:DELAY frames after the entry
//! (B returns to the title menu). Screenshots (PNG, both screens) are written to OUTDIR.
//!
//! Usage: overlay7_inject ROM OUTDIR [--frames N] [--force-at N] [--inputs FILE]
//!                        [--press KEY:DELAY] [--shots LIST] [--firmware FW]
//!
//! ROM is your own dump (supported SHA-1 only). OUTDIR gets the log and screenshots: keep it
//! outside the repository. `--inputs` defaults to `boot_to_dungeon.txt`, timed for DeSmuME;
//! on dust pass the `dustBootInputs` of a `capture --make-state` sidecar.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use rescue_emu_probe::{
    Emu,
    dust_client::ImageFormat,
    parse_inputs,
    poke::{Poke, take_firmware},
};
use sha1::{Digest, Sha1};

const SUPPORTED_SHA1: &str = "6f01887356268de39085df01490347bbcc3aa330";
/// mov r8, r0 after BL FUN_020628BC (GameLoop_Async).
const REG_RET: u32 = 0x0201_F6A0;
/// ov_0007::02139F80, called by RunOverlay7Mode.
const OV7_ENTRY: u32 = 0x0213_9F80;

#[derive(Default)]
struct St {
    frame: u32,
    forced: u32,
    hits: u32,
    ov7_hits: u32,
    ov7_first: Option<u32>,
    log: Vec<String>,
}

impl St {
    fn line(&mut self, s: String) {
        println!("{s}");
        self.log.push(s);
    }
}

fn lock(st: &Mutex<St>) -> std::sync::MutexGuard<'_, St> {
    st.lock().unwrap_or_else(PoisonError::into_inner)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let usage = "usage: overlay7_inject ROM OUTDIR [--frames N] [--force-at N] [--inputs FILE] \
                 [--press KEY:DELAY] [--shots LIST] [--firmware FW]";
    let (mut frames, mut force_at, mut press, mut shots) = (
        1500u32,
        -1i64,
        String::new(),
        "300,900,1200,1400,1500".to_owned(),
    );
    let mut inputs = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../verification/v7-trace/boot_to_dungeon.txt"
    )
    .to_owned();
    let mut pos = Vec::new();
    let mut it = args.into_iter().skip(1);
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or(usage);
        match a.as_str() {
            "--frames" => frames = val()?.parse()?,
            "--force-at" => force_at = val()?.parse()?,
            "--inputs" => inputs = val()?,
            "--press" => press = val()?,
            "--shots" => shots = val()?,
            _ => pos.push(a),
        }
    }
    let [rom, outdir] = pos.as_slice() else {
        return Err(usage.into());
    };
    let digest: String = Sha1::digest(std::fs::read(rom)?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != SUPPORTED_SHA1 {
        return Err(
            format!("unsupported dump (SHA-1 {digest}); see docs/supported-dumps.md").into(),
        );
    }
    let outdir = PathBuf::from(outdir);
    std::fs::create_dir_all(&outdir)?;
    let shots: BTreeSet<u32> = shots
        .split(',')
        .filter(|x| !x.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    let (press_key, press_delay) = match press.split_once(':') {
        Some((k, d)) => {
            let mask = match k {
                "A" => 0x0001,
                "B" => 0x0002,
                _ => return Err("--press KEY is A or B".into()),
            };
            (Some((k.to_owned(), mask)), d.parse::<u32>()?)
        }
        None => (None, 0),
    };

    let st = Arc::new(Mutex::new(St::default()));
    lock(&st).line(format!("sha1 {digest}"));
    let emu = Emu::launch(rom, &opts)?;

    let s = Arc::clone(&st);
    emu.register_exec(REG_RET, move |ram, _| {
        let mut st = lock(&s);
        st.hits += 1;
        if st.hits == 1 {
            let f = st.frame;
            st.line(format!("TITLE first return frame={f}"));
        }
        if force_at >= 0 && i64::from(st.frame) >= force_at && st.forced == 0 {
            ram.set_reg(0, 5)?;
            ram.set_reg(8, 5)?;
            st.forced = st.frame;
            let f = st.frame;
            st.line(format!(
                "INJECT frame={f} title result forced to 5 (r0, r8) at {REG_RET:#x}"
            ));
        }
        Ok(())
    })?;
    let s = Arc::clone(&st);
    emu.register_exec(OV7_ENTRY, move |_, _| {
        let mut st = lock(&s);
        st.ov7_hits += 1;
        if st.ov7_first.is_none() {
            st.ov7_first = Some(st.frame);
            let f = st.frame;
            st.line(format!("OV7 entry reached frame={f}"));
        }
        Ok(())
    })?;

    let t = Instant::now();
    let boot = parse_inputs(&inputs)?;
    for f in 0..frames {
        let first = {
            let mut st = lock(&st);
            st.frame = f + 1;
            st.ov7_first
        };
        if let Some(&mask) = boot.get(&f) {
            emu.keypad_update(mask)?;
        }
        if let (Some((name, key)), Some(first)) = (&press_key, first) {
            if f == first + press_delay {
                emu.keypad_update(*key)?;
                lock(&st).line(format!("PRESS {name} at frame {f}"));
            }
            if f == first + press_delay + 5 {
                emu.keypad_update(0)?;
                lock(&st).line(format!("RELEASE at frame {f}"));
            }
        }
        emu.cycle()?;
        if shots.contains(&(f + 1)) {
            let img = emu.block_on(emu.session().screenshot(ImageFormat::Png))?;
            std::fs::write(outdir.join(format!("frame{:05}.png", f + 1)), img.data)?;
            let mut st = lock(&st);
            let (h, o) = (st.hits, st.ov7_hits);
            st.line(format!("shot frame={} title_hits={h} ov7_hits={o}", f + 1));
        }
    }
    let mut st = lock(&st);
    let first = st.ov7_first.map_or("None".to_owned(), |v| v.to_string());
    let line = format!(
        "done frames={frames} forced={} ov7_first={first} ov7_hits={} title_hits={}",
        st.forced, st.ov7_hits, st.hits
    );
    st.line(line);
    // Wall-clock time goes to stdout only, so log.txt is identical between runs.
    println!("secs={:.1}", t.elapsed().as_secs_f64());
    let mut log = File::create(outdir.join("log.txt"))?;
    for l in &st.log {
        writeln!(log, "{l}")?;
    }
    Ok(())
}
