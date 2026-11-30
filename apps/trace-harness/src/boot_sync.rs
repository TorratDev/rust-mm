//! The dust boot of `capture`, clocked by the game's global LCG instead of frame numbers (#661).
//!
//! `boot_to_dungeon.txt` is timed in DeSmuME frames. dust loads at another speed, so the same
//! frame lands on another screen, and the quiz questions, the nature and the run seed (all
//! drawn from the global LCG, docs/re/rng.md) come out different. The LCG advances 2 to 6
//! steps a frame from the VBlank handler, by a rule that depends on the held keys, and from
//! the game's own per-frame work, so its index (steps from the boot seed) follows the game
//! rather than the emulator's frame count.
//!
//! `boot_to_dungeon.sync.txt` (from `verification/v7-trace/boot_sync_ref.py`) gives the
//! DeSmuME LCG index of each input line, and the LCG state at each checkpoint: every quiz
//! question pick, the nature pick and the run-seed draw. The boot here:
//!
//! - presses each key on the first frame whose LCG index reaches the line's index;
//! - releases it after the same number of frames as in DeSmuME, so the key sum the VBlank
//!   handler tests (`0x020DF89C`) stays the same;
//! - compares the LCG state at each checkpoint with DeSmuME's. On a mismatch it rewinds to
//!   just before the last press and moves that press by up to [`MAX_SHIFT`] frames.
//!
//! It stops once the dungeon exists and the LCG index has reached the one after DeSmuME's
//! state frame, then plays on to the run-seed draw to check it, and returns to the stop.

use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{self as rt, Emu, LcgClock, StateBytes};

/// The run-seed `Rand32Bit` call in `RunDungeon_Async`; only its first hit is a checkpoint.
pub const RUN_SEED_DRAW: u32 = 0x0206_DEA8;
/// How far (frames) a press may move to make a checkpoint match.
pub const MAX_SHIFT: i32 = 8;
/// Rewind point: taken when the LCG is this many steps short of the next press.
const MARGIN: u64 = 16;
/// The LCG never jumps further than this in one frame (the largest seen is about 120).
const MAX_STEPS_PER_FRAME: u64 = 100_000;

/// A parsed `boot_to_dungeon.sync.txt`.
#[derive(Debug, PartialEq)]
pub struct Sync {
    pub seed: u32,
    pub inputs: Vec<SyncInput>,
    /// (address, LCG state when the ARM9 reaches it), in order.
    pub checks: Vec<(u32, u32)>,
    /// DeSmuME's state frame and the LCG index after it.
    pub save_frame: u32,
    pub save_index: u64,
}

#[derive(Debug, PartialEq)]
pub struct SyncInput {
    /// The `boot_to_dungeon.txt` line (`FRAME KEY ...`).
    pub line: String,
    pub frame: u32,
    pub index: u64,
    pub mask: u32,
}

pub fn parse_sync(text: &str) -> Result<Sync, String> {
    let (mut seed, mut save) = (None, None);
    let (mut inputs, mut checks) = (Vec::new(), Vec::new());
    for (n, raw) in text.lines().enumerate() {
        let bad = |what: &str| format!("sync line {}: {what}: {raw}", n + 1);
        let words: Vec<&str> = raw
            .split('#')
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect();
        let hex = |w: &str| u32::from_str_radix(w, 16).map_err(|_| bad("bad hex"));
        let num = |w: &str| w.parse::<u64>().map_err(|_| bad("bad number"));
        match words.as_slice() {
            [] => {}
            ["seed", s] => seed = Some(hex(s)?),
            ["input", frame, index, keys @ ..] => {
                let line = std::iter::once(*frame)
                    .chain(keys.iter().copied())
                    .collect::<Vec<_>>()
                    .join(" ");
                let mask = rt::parse_inputs_str(&line)
                    .map_err(|e| bad(&e.to_string()))?
                    .into_values()
                    .next()
                    .unwrap_or(0);
                inputs.push(SyncInput {
                    frame: u32::try_from(num(frame)?).map_err(|_| bad("frame"))?,
                    index: num(index)?,
                    mask,
                    line,
                });
            }
            ["check", addr, state] => checks.push((hex(addr)?, hex(state)?)),
            ["save", frame, index] => save = Some((num(frame)?, num(index)?)),
            _ => return Err(bad("unknown line")),
        }
    }
    let (save_frame, save_index) = save.ok_or("sync file has no save line")?;
    Ok(Sync {
        seed: seed.ok_or("sync file has no seed line")?,
        inputs,
        checks,
        save_frame: u32::try_from(save_frame).map_err(|_| "save frame too large")?,
        save_index,
    })
}

/// Checks that the sync file was made from `boot_lines` (its inputs are a prefix of them).
pub fn check_matches(sync: &Sync, boot_lines: &[String]) -> Result<(), String> {
    let same = sync.inputs.len() <= boot_lines.len()
        && sync
            .inputs
            .iter()
            .zip(boot_lines)
            .all(|(s, b)| &s.line == b);
    if same && !sync.inputs.is_empty() {
        Ok(())
    } else {
        Err(
            "the boot sync file was not made from these boot inputs; regenerate it with \
             verification/v7-trace/boot_sync_ref.py, or pass --boot-sync none"
                .to_owned(),
        )
    }
}

#[derive(Default)]
struct Checks {
    expected: Vec<(u32, u32)>,
    next: usize,
    run_seed_seen: bool,
    mismatch: Option<String>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a press can be retried from.
struct Mark {
    state: StateBytes,
    frame: u32,
    clock: LcgClock,
    step: usize,
    held: u32,
    checks_next: usize,
    run_seed_seen: bool,
    /// First frame whose LCG index reached the press's index.
    first_due: Option<u32>,
    attempt: usize,
}

/// Frame shifts tried in order: 0, -1, 1, -2, 2, ...
fn shift(attempt: usize) -> Option<i32> {
    let a = i32::try_from(attempt).ok()?;
    let s = if a % 2 == 1 { -(a + 1) / 2 } else { a / 2 };
    (s.abs() <= MAX_SHIFT).then_some(s)
}

/// Runs the synced boot from frame `start` (after the boot seed is set). Returns the frame the
/// emulator is left on: the dungeon exists and the LCG index is DeSmuME's at its state frame.
pub fn boot(emu: &Emu, sync: &Sync, start: u32, max_frames: u32) -> Result<u32, String> {
    let e = |err: rt::Error| err.to_string();
    let checks = Arc::new(Mutex::new(Checks {
        expected: sync.checks.clone(),
        ..Default::default()
    }));
    let mut addrs: Vec<u32> = sync.checks.iter().map(|c| c.0).collect();
    addrs.sort_unstable();
    addrs.dedup();
    for addr in addrs {
        let checks = Arc::clone(&checks);
        emu.register_exec(addr, move |ram, _| {
            let mut c = lock(&checks);
            if addr == RUN_SEED_DRAW {
                if c.run_seed_seen {
                    return Ok(());
                }
                c.run_seed_seen = true;
            }
            let Some(&(want_addr, want)) = c.expected.get(c.next) else {
                return Ok(());
            };
            let got = ram.u32(rt::S_PRNG)?;
            if c.mismatch.is_none() && (want_addr, want) != (addr, got) {
                c.mismatch = Some(format!(
                    "checkpoint {}: DeSmuME reached {want_addr:08X} with LCG {want:08X}, dust reached {addr:08X} with {got:08X}",
                    c.next
                ));
            }
            c.next += 1;
            Ok(())
        })
        .map_err(e)?;
    }

    let ram = emu.ram();
    let mut clock = LcgClock::new(sync.seed);
    let (mut frame, mut step, mut held) = (start, 0usize, 0u32);
    // Frame the previous input was applied on, for frame-relative releases.
    let mut last_applied = start;
    let mut mark: Option<Mark> = None;
    let mut stop: Option<(StateBytes, u32)> = None;
    while frame < max_frames {
        let value = ram.u32(rt::S_PRNG).map_err(e)?;
        // Before SeedRng runs the state is 0 or 1 (docs/re/rng.md).
        let seeded = clock.index > 0 || value == sync.seed || value > 1;
        if seeded {
            clock
                .advance_to(value, MAX_STEPS_PER_FRAME)
                .ok_or_else(|| {
                    format!("frame {frame}: the global LCG left the boot seed's sequence")
                })?;
        }
        if stop.is_none()
            && clock.index >= sync.save_index
            && ram.u32(rt::G_DUNGEON).map_err(e)? != 0
        {
            stop = Some((emu.save_state_bytes().map_err(e)?, frame));
        }
        if let Some((state, stop_frame)) = &stop {
            let c = lock(&checks);
            if c.next >= c.expected.len() {
                drop(c);
                emu.load_state_bytes(state).map_err(e)?;
                return Ok(*stop_frame);
            }
        }

        if let Some(input) = sync.inputs.get(step).filter(|_| seeded) {
            let by_index = step == 0 || sync.inputs[step - 1].mask == 0;
            let due = if by_index {
                if mark.as_ref().is_none_or(|m| m.step != step)
                    && clock.index + MARGIN >= input.index
                {
                    let c = lock(&checks);
                    mark = Some(Mark {
                        state: emu.save_state_bytes().map_err(e)?,
                        frame,
                        clock,
                        step,
                        held,
                        checks_next: c.next,
                        run_seed_seen: c.run_seed_seen,
                        first_due: None,
                        attempt: 0,
                    });
                }
                match mark.as_mut().filter(|m| m.step == step) {
                    Some(m) => {
                        if m.first_due.is_none() && clock.index >= input.index {
                            m.first_due = Some(frame);
                        }
                        m.first_due.is_some_and(|first| {
                            let shift = shift(m.attempt).unwrap_or(0);
                            i64::from(frame)
                                >= (i64::from(first) + i64::from(shift)).max(i64::from(m.frame))
                        })
                    }
                    None => false,
                }
            } else {
                frame >= last_applied + (input.frame - sync.inputs[step - 1].frame)
            };
            if due {
                emu.keypad_update(input.mask).map_err(e)?;
                held = input.mask;
                last_applied = frame;
                step += 1;
            }
        }

        emu.cycle().map_err(e)?;
        frame += 1;

        let mismatch = lock(&checks).mismatch.take();
        if let Some(why) = mismatch {
            let m = mark
                .as_mut()
                .ok_or_else(|| format!("{why} (before any press)"))?;
            m.attempt += 1;
            if shift(m.attempt).is_none() {
                return Err(format!(
                    "{why}; no shift of the press for boot line \"{}\" within {MAX_SHIFT} frames matches",
                    sync.inputs[m.step].line
                ));
            }
            emu.load_state_bytes(&m.state).map_err(e)?;
            emu.keypad_update(m.held).map_err(e)?;
            (frame, clock, step, held) = (m.frame, m.clock, m.step, m.held);
            let mut c = lock(&checks);
            c.next = m.checks_next;
            c.run_seed_seen = m.run_seed_seen;
            c.mismatch = None;
            if stop.as_ref().is_some_and(|s| s.1 >= m.frame) {
                stop = None;
            }
        }
    }
    let c = lock(&checks);
    Err(format!(
        "the synced boot did not finish in {max_frames} frames ({} of {} checkpoints, dungeon {})",
        c.next,
        c.expected.len(),
        if stop.is_some() {
            "reached"
        } else {
            "not reached"
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# c\nseed 0000f1eb\ninput 900 100 START\ninput 906 120 -\ncheck 0206c590 30bdcabf\nsave 24960 98638\n";

    #[test]
    fn parses_sync_file() {
        let s = parse_sync(TEXT).unwrap();
        assert_eq!(s.seed, 0xF1EB);
        assert_eq!((s.save_frame, s.save_index), (24960, 98638));
        assert_eq!(s.checks, [(0x0206_C590, 0x30BD_CABF)]);
        assert_eq!(s.inputs[0].line, "900 START");
        assert_eq!(
            (s.inputs[0].index, s.inputs[0].mask),
            (100, rt::keymask(rt::keys::START))
        );
        assert_eq!((s.inputs[1].line.as_str(), s.inputs[1].mask), ("906 -", 0));
        assert!(check_matches(&s, &["900 START".into(), "906 -".into(), "1000 A".into()]).is_ok());
        assert!(check_matches(&s, &["900 A".into(), "906 -".into()]).is_err());
        assert!(parse_sync("seed 1\n").is_err());
        assert!(parse_sync("bogus\n").is_err());
    }

    #[test]
    fn shifts_alternate_and_stop() {
        let s: Vec<_> = (0..20).map_while(shift).collect();
        assert_eq!(&s[..5], [0, -1, 1, -2, 2]);
        assert_eq!(s.len(), 2 * MAX_SHIFT as usize + 1);
    }

    #[test]
    fn committed_sync_file_matches_boot_inputs() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../verification/v7-trace");
        let sync =
            parse_sync(&std::fs::read_to_string(dir.join("boot_to_dungeon.sync.txt")).unwrap())
                .unwrap();
        let boot = crate::capture::input_lines(
            &std::fs::read_to_string(dir.join("boot_to_dungeon.txt")).unwrap(),
        );
        check_matches(&sync, &boot).unwrap();
        assert!(sync.checks.last().is_some_and(|c| c.0 == RUN_SEED_DRAW));
    }
}
