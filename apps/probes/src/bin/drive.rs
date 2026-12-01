//! Play an input file and print a sha256 of a RAM range at the given frames. Port of
//! `verification/v7-trace/drive.py` on dust (#663).
//!
//! Hashes only the frames asked for. Each HASH line is also written to OUTDIR/hashes.txt.
//!
//! Usage: drive ROM OUTDIR --frames N [--inputs FILE] [--hash-at F]... [--hash-addr HEX]
//!              [--hash-len HEX] [--firmware FW]

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::time::Instant;

use rescue_emu_probe::{Emu, parse_inputs, poke::take_firmware};
use sha2::{Digest, Sha256};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    let opts = take_firmware(&mut args);
    let usage = "usage: drive ROM OUTDIR --frames N [--inputs FILE] [--hash-at F]... \
                 [--hash-addr HEX] [--hash-len HEX] [--firmware FW]";
    let (mut frames, mut inputs, mut hash_at) = (None, None, BTreeSet::new());
    let (mut addr, mut len) = (0x0200_0000u32, 0x40_0000u32);
    let mut pos = Vec::new();
    let mut it = args.into_iter().skip(1);
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or(usage);
        let hex = |s: String| u32::from_str_radix(s.trim_start_matches("0x"), 16);
        match a.as_str() {
            "--frames" => frames = Some(val()?.parse::<u32>()?),
            "--inputs" => inputs = Some(val()?),
            "--hash-at" => {
                hash_at.insert(val()?.parse::<u32>()?);
            }
            "--hash-addr" => addr = hex(val()?)?,
            "--hash-len" => len = hex(val()?)?,
            _ => pos.push(a),
        }
    }
    let ([rom, outdir], Some(frames)) = (pos.as_slice(), frames) else {
        return Err(usage.into());
    };
    std::fs::create_dir_all(outdir)?;
    let emu = Emu::launch(rom, &opts)?;
    let inputs = match inputs {
        Some(path) => parse_inputs(path)?,
        None => Default::default(),
    };
    let ram = emu.ram();
    let t = Instant::now();
    let mut out = File::create(std::path::Path::new(outdir).join("hashes.txt"))?;
    for f in 0..frames {
        if let Some(&mask) = inputs.get(&f) {
            emu.keypad_update(mask)?;
        }
        emu.cycle()?;
        if hash_at.contains(&f) {
            let digest: String = Sha256::digest(ram.bytes(addr, len)?)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let line = format!("HASH frame {f} {digest}");
            println!("{line}");
            writeln!(out, "{line}")?;
        }
    }
    println!("{frames} frames in {:.1}s", t.elapsed().as_secs_f64());
    Ok(())
}
