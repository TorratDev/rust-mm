//! D-pad repeat timing probe on the supported Blue dump (#175 P5), port of
//! `verification/v7-trace/dpad_repeat.py` to dust (#664).
//!
//! Boots with no input, then holds one D-pad direction (default Down) from frame `--press` for
//! `--hold` frames, and logs once per frame the current key struct at 020F2790 (held +0,
//! pressed +2, repeat +4, flags +6, D-pad group +8, counter +0xC), written by UpdateKeyState
//! (FUN_02017B20). The last line lists the frames, counted from the press, where pressed and
//! where repeat are nonzero. Output is JSON Lines, sorted keys, so two runs give the same bytes.
//!
//! Usage: `dpad_repeat ROM OUT [--dir Down|Up|Left|Right] [--press N] [--hold N] [--firmware FW]`
//!
//! ROM is your own dump (supported SHA-1 only, see docs/supported-dumps.md). Keep OUT outside
//! the repository. The sha256 of OUT is printed.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::ExitCode;

use rescue_emu_probe::{Emu, LaunchOptions, SessionOptions, keymask, keys};
use serde_json::json;
use sha1::{Digest, Sha1};
use sha2::Sha256;

const SUPPORTED_SHA1: &str = "6f01887356268de39085df01490347bbcc3aa330";
/// Current key state: u16 held, pressed, repeat, flags, group; int at +0xC.
const KEY_STRUCT: u32 = 0x020F_2790;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dpad_repeat: {e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut pos = Vec::new();
    let (mut dir, mut press, mut hold, mut firmware) = ("Down".to_owned(), 800u32, 200u32, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--dir" => dir = val()?,
            "--press" => press = val()?.parse()?,
            "--hold" => hold = val()?.parse()?,
            "--firmware" => firmware = Some(val()?.into()),
            _ => pos.push(a),
        }
    }
    let [rom, out_path] = pos.as_slice() else {
        return Err("usage: dpad_repeat ROM OUT [--dir Down|Up|Left|Right] [--press N] [--hold N] [--firmware FW]".into());
    };
    let key = match dir.as_str() {
        "Down" => keys::DOWN,
        "Up" => keys::UP,
        "Left" => keys::LEFT,
        "Right" => keys::RIGHT,
        _ => return Err(format!("bad --dir {dir}").into()),
    };
    let sha1 = Sha1::digest(std::fs::read(rom)?);
    if hex(&sha1) != SUPPORTED_SHA1 {
        return Err("not a supported dump (see docs/supported-dumps.md)".into());
    }

    let opts = LaunchOptions {
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
        ..Default::default()
    };
    let emu = Emu::launch(rom, &opts)?;
    let ram = emu.ram();
    let key = keymask(key);
    let mut out = BufWriter::new(File::create(out_path)?);
    let mut digest = Sha256::new();
    let (mut pressed, mut repeat) = (Vec::new(), Vec::new());
    let mut write = |obj: serde_json::Value| -> std::io::Result<()> {
        let line = format!("{obj}\n"); // serde_json sorts keys and writes "," and ":" as Python's separators
        digest.update(line.as_bytes());
        out.write_all(line.as_bytes())
    };

    for f in 0..press + hold + 20 {
        if f == press {
            emu.keypad_update(key)?;
        }
        if f == press + hold {
            emu.keypad_update(0)?;
        }
        emu.cycle()?;
        if f >= press {
            let b = ram.bytes(KEY_STRUCT, 0x10)?;
            let h = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
            let (held, prs, rep, flags, grp) = (h(0), h(2), h(4), h(6), h(8));
            let cnt = i32::from_le_bytes([b[12], b[13], b[14], b[15]]);
            let rel = f - press;
            write(
                json!({"rel": rel, "held": held, "pressed": prs, "repeat": rep, "flags": flags,
                         "group": grp, "counter": cnt}),
            )?;
            if prs & 0xF0 != 0 {
                pressed.push(rel);
            }
            if rep & 0xF0 != 0 {
                repeat.push(rel);
            }
        }
    }
    write(json!({"ev": "summary", "dir": dir, "pressed_at": pressed, "repeat_at": repeat}))?;
    out.flush()?;
    eprintln!("pressed at {pressed:?}\nrepeat at {repeat:?}");
    eprintln!("sha256 {}", hex(&digest.finalize()));
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
