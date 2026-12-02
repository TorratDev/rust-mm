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
//! - compares the LCG state at each checkpoint with DeSmuME's, and checks that the
//!   ground-script opcodes run in DeSmuME's order and after as many key presses as in
//!   DeSmuME (a text box that took a press in one emulator and not the other shows here).
//!   A dispatch within [`SCRIPT_TOLERANCE`] LCG steps of a press may fall on either side of
//!   it: timer-driven scripts drift a few frames between the emulators. On a mismatch it
//!   rewinds to just before the last press and moves it by up to [`MAX_SHIFT`] frames; if
//!   no shift helps, it moves the press before it, back to [`MAX_MARKS`] presses. The presses
//!   after a moved one move with it (their LCG indices are offset by as many steps).
//!
//! The run seed is the exception. It is drawn after the dungeon load, which takes dust fewer
//! frames than DeSmuME (about 2, runtime #661), and no key press reaches the LCG there (the
//! VBlank handler already takes its 4 steps a frame). So at the draw the boot sets
//! `sPRNGState` to DeSmuME's value and reports it ([`Boot::run_seed_pinned`]), but only when
//! dust's state is within [`MAX_PIN_DISTANCE`] LCG steps of DeSmuME's; further off it is a
//! failed checkpoint. Every earlier checkpoint is met by timing alone.
//!
//! It stops after the run-seed draw, once the dungeon exists and the LCG index has reached
//! the one after DeSmuME's state frame.

use std::sync::{Arc, Mutex, PoisonError};

use rescue_emu_probe::{self as rt, Emu, LcgClock, StateBytes};

/// The run-seed `Rand32Bit` call in `RunDungeon_Async`; only its first hit is a checkpoint.
pub const RUN_SEED_DRAW: u32 = 0x0206_DEA8;
/// The ground-script interpreter's opcode dispatch, `r2` = opcode (docs/re/scripts.md).
pub const SCRIPT_DISPATCH: u32 = 0x0214_2344;
/// How close (LCG steps, about 4 to 6 a frame) to a press a script dispatch may fall on the
/// other side of it than in DeSmuME.
pub const SCRIPT_TOLERANCE: u64 = 150;
/// How far (frames) a press may move to make a checkpoint match.
pub const MAX_SHIFT: i32 = 8;
/// Rewind points kept: a mismatch may move any of the last this many presses.
const MAX_MARKS: usize = 4;
/// Rewind point: taken when the LCG is this many steps short of the next press.
const MARGIN: u64 = 16;
/// The LCG never jumps further than this in one frame (the largest seen is about 120).
const MAX_STEPS_PER_FRAME: u64 = 1000;
/// The run seed is pinned only when dust's LCG at the draw is within this many steps of
/// DeSmuME's (#661 saw 14); further off is a divergence, not load timing.
pub const MAX_PIN_DISTANCE: u64 = 64;

/// A parsed `boot_to_dungeon.sync.txt`.
#[derive(Debug, PartialEq)]
pub struct Sync {
    pub seed: u32,
    pub inputs: Vec<SyncInput>,
    /// (address, LCG state when the ARM9 reaches it), in order.
    pub checks: Vec<(u32, u32)>,
    /// (LCG index, opcode) of each ground-script dispatch after the seed, in order.
    pub scripts: Vec<(u64, u8)>,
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
    let (mut inputs, mut checks, mut scripts) = (Vec::new(), Vec::new(), Vec::new());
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
            ["script", index, op] => {
                scripts.push((
                    num(index)?,
                    u8::try_from(hex(op)?).map_err(|_| bad("opcode"))?,
                ));
            }
            ["save", frame, index] => save = Some((num(frame)?, num(index)?)),
            _ => return Err(bad("unknown line")),
        }
    }
    let (save_frame, save_index) = save.ok_or("sync file has no save line")?;
    Ok(Sync {
        seed: seed.ok_or("sync file has no seed line")?,
        inputs,
        checks,
        scripts,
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

/// Checkpoint progress; [`Copy`] parts are saved with each rewind point.
#[derive(Clone, Copy, Default)]
struct Progress {
    next: usize,
    run_seed_seen: bool,
    script_next: usize,
    presses: usize,
}

/// What [`boot`] did.
#[derive(Debug, PartialEq, Eq)]
pub struct Boot {
    /// The frame the emulator is left on.
    pub frame: u32,
    /// dust's `sPRNGState` at the run-seed draw, when it differed from DeSmuME's and was set to
    /// DeSmuME's.
    pub run_seed_pinned: Option<u32>,
    /// Presses moved to meet a checkpoint, as (boot line, frames).
    pub moved: Vec<(String, i32)>,
    /// Every key change the boot kept (rewound ones removed), as (dust frame, mask) from
    /// power-on: replayed by frame number, they give the same dust run without the sync
    /// (the run-seed pin aside). The probes in `apps/probes` boot from them (#663).
    pub inputs: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Checks {
    expected: Vec<(u32, u32)>,
    scripts: Vec<(u64, u8)>,
    /// DeSmuME's LCG index of each press, and dust's for those made so far.
    press_targets: Vec<u64>,
    press_indices: Vec<u64>,
    at: Progress,
    run_seed_pinned: Option<u32>,
    /// The LCG clock, once seeded; shared with the hooks.
    clock: Option<LcgClock>,
    mismatch: Option<String>,
}

impl Checks {
    /// Why a dispatch of `op` at dust LCG index `index` differs from DeSmuME's
    /// (`want_op` at `want_index`), or `None`.
    fn script_mismatch(&self, want_index: u64, want_op: u8, op: u8, index: u64) -> Option<String> {
        if op != want_op {
            return Some(format!(
                "DeSmuME ran opcode {want_op:02X}, dust ran {op:02X}"
            ));
        }
        let want_presses = self.press_targets.partition_point(|&p| p <= want_index);
        let got = self.at.presses;
        if got == want_presses {
            return None;
        }
        // The press between the two counts, where dust made it or will make it.
        let between = got.min(want_presses);
        let press_index = self
            .press_indices
            .get(between)
            .or(self.press_targets.get(between))
            .copied()
            .unwrap_or(u64::MAX);
        if got.abs_diff(want_presses) == 1 && index.abs_diff(press_index) <= SCRIPT_TOLERANCE {
            return None;
        }
        Some(format!(
            "opcode {op:02X} ran after {want_presses} presses in DeSmuME, after {got} in dust"
        ))
    }
}

/// Whether one LCG state is within [`MAX_PIN_DISTANCE`] steps of the other, either way.
fn pin_distance_ok(a: u32, b: u32) -> bool {
    LcgClock::new(a).advance_to(b, MAX_PIN_DISTANCE).is_some()
        || LcgClock::new(b).advance_to(a, MAX_PIN_DISTANCE).is_some()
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
    progress: Progress,
    /// First frame whose LCG index reached the press's index.
    first_due: Option<u32>,
    attempt: usize,
    /// [`carry`](boot) when the point was taken.
    carry: i64,
}

/// Frame shifts tried in order: 0, -1, 1, -2, 2, ...
fn shift(attempt: usize) -> Option<i32> {
    let a = i32::try_from(attempt).ok()?;
    let s = if a % 2 == 1 { -(a + 1) / 2 } else { a / 2 };
    (s.abs() <= MAX_SHIFT).then_some(s)
}

impl Sync {
    /// DeSmuME's LCG index before `frame`, interpolated between the input lines around it.
    pub fn index_at(&self, frame: u32) -> u64 {
        let mut points: Vec<(u32, u64)> = self.inputs.iter().map(|i| (i.frame, i.index)).collect();
        points.push((self.save_frame, self.save_index));
        points.sort_unstable();
        let mut prev = (0, 0);
        for (f, i) in points {
            if f >= frame {
                let span = u64::from(f - prev.0).max(1);
                return prev.1 + (i - prev.1) * u64::from(frame - prev.0) / span;
            }
            prev = (f, i);
        }
        prev.1
    }
}

/// What the probes (#665) add to [`boot`].
#[derive(Default)]
pub struct Watch<'a> {
    /// Stop before DeSmuME frame `stop_frame`, by its LCG index ([`Sync::index_at`]), for a
    /// probe that plays the boot inputs for a number of frames.
    pub stop_frame: Option<u32>,
    /// Called with the frame a rewind goes back to, before it is replayed: hooks that log
    /// events drop the ones from that frame on.
    pub on_rewind: Option<&'a mut dyn FnMut(u32)>,
}

/// Runs the synced boot from frame `start` (after the boot seed is set) until the run seed is
/// drawn, the dungeon exists and the LCG index has reached DeSmuME's at its state frame.
pub fn boot(emu: &Emu, sync: &Sync, start: u32, max_frames: u32) -> Result<Boot, String> {
    boot_with(emu, sync, start, max_frames, Watch::default())
}

/// [`boot`], stopping early or reporting rewinds as `watch` asks.
pub fn boot_with(
    emu: &Emu,
    sync: &Sync,
    start: u32,
    max_frames: u32,
    mut watch: Watch<'_>,
) -> Result<Boot, String> {
    let stop_index = watch.stop_frame.map(|f| sync.index_at(f));
    let e = |err: rt::Error| err.to_string();
    let checks = Arc::new(Mutex::new(Checks {
        expected: sync.checks.clone(),
        scripts: sync.scripts.clone(),
        press_targets: sync
            .inputs
            .iter()
            .filter(|i| i.mask != 0)
            .map(|i| i.index)
            .collect(),
        ..Default::default()
    }));
    if !sync.scripts.is_empty() {
        let checks = Arc::clone(&checks);
        emu.register_exec(SCRIPT_DISPATCH, move |ram, hit| {
            let mut c = lock(&checks);
            let Some(mut clock) = c.clock else {
                return Ok(()); // before the seed, as in boot_sync_ref.py
            };
            if clock
                .advance_to(ram.u32(rt::S_PRNG)?, MAX_STEPS_PER_FRAME)
                .is_none()
            {
                c.mismatch
                    .get_or_insert_with(|| "the global LCG left the boot seed's sequence".into());
                return Ok(());
            }
            let op = (hit.regs.gprs[2] & 0xFF) as u8;
            let k = c.at.script_next;
            if let Some(&(want_index, want_op)) = c.scripts.get(k) {
                if c.mismatch.is_none()
                    && let Some(why) = c.script_mismatch(want_index, want_op, op, clock.index)
                {
                    c.mismatch = Some(format!("script dispatch {k}: {why}"));
                }
                c.at.script_next += 1;
            }
            Ok(())
        })
        .map_err(e)?;
    }
    let mut addrs: Vec<u32> = sync.checks.iter().map(|c| c.0).collect();
    addrs.sort_unstable();
    addrs.dedup();
    for addr in addrs {
        let checks = Arc::clone(&checks);
        emu.register_exec(addr, move |ram, _| {
            let mut c = lock(&checks);
            if addr == RUN_SEED_DRAW {
                if c.at.run_seed_seen {
                    return Ok(());
                }
                c.at.run_seed_seen = true;
            }
            let Some(&(want_addr, want)) = c.expected.get(c.at.next) else {
                return Ok(());
            };
            let got = ram.u32(rt::S_PRNG)?;
            if addr == RUN_SEED_DRAW && want_addr == addr && got != want && pin_distance_ok(got, want) {
                ram.write_u32(rt::S_PRNG, want)?;
                c.run_seed_pinned = Some(got);
            } else if c.mismatch.is_none() && (want_addr, want) != (addr, got) {
                c.mismatch = Some(format!(
                    "checkpoint {}: DeSmuME reached {want_addr:08X} with LCG {want:08X}, dust reached {addr:08X} with {got:08X}",
                    c.at.next
                ));
            }
            c.at.next += 1;
            Ok(())
        })
        .map_err(e)?;
    }

    let ram = emu.ram();
    let mut clock = LcgClock::new(sync.seed);
    let (mut frame, mut step, mut held) = (start, 0usize, 0u32);
    // Frame the previous input was applied on, for frame-relative releases.
    let mut last_applied = start;
    // Rewind points of the last presses, oldest first.
    let mut marks: Vec<Mark> = Vec::new();
    // While a mismatch is being retried: the step whose press is moved, and the checkpoint
    // progress that clears it once passed.
    let mut blame: Option<(usize, Progress)> = None;
    // LCG steps a moved press put between dust and DeSmuME: the presses after it keep their
    // place relative to the game, not to DeSmuME's index.
    let mut carry: i64 = 0;
    // (step, frames) of each press made off its LCG index to meet a checkpoint.
    let mut moved: Vec<(usize, i32)> = Vec::new();
    let mut applied: Vec<(u32, u32)> = Vec::new();
    let mut seeded = false;
    while frame < max_frames {
        let value = ram.u32(rt::S_PRNG).map_err(e)?;
        // Before SeedRng runs the state is 0, 1, or `1` stepped by VBlank; lock onto `sync.seed`'s
        // LCG sequence once SeedRng has written it.
        if !seeded {
            if clock.advance_to(value, MAX_STEPS_PER_FRAME).is_some() {
                seeded = true;
                lock(&checks).clock = Some(clock);
            }
        } else {
            clock
                .advance_to(value, MAX_STEPS_PER_FRAME)
                .ok_or_else(|| {
                    format!("frame {frame}: the global LCG left the boot seed's sequence")
                })?;
            lock(&checks).clock = Some(clock);
        }
        if stop_index.is_some_and(|stop| seeded && clock.index >= stop) {
            let c = lock(&checks);
            return Ok(Boot {
                frame,
                run_seed_pinned: c.run_seed_pinned,
                moved: moved
                    .iter()
                    .map(|&(s, frames)| (sync.inputs[s].line.clone(), frames))
                    .collect(),
                inputs: applied,
            });
        }
        if let Some(input) = sync.inputs.get(step).filter(|_| seeded) {
            let by_index = step == 0 || sync.inputs[step - 1].mask == 0;
            let due = if by_index {
                let target = input.index.saturating_add_signed(carry);
                if marks.last().is_none_or(|m| m.step != step) && clock.index + MARGIN >= target {
                    if marks.len() == MAX_MARKS {
                        marks.remove(0);
                    }
                    let c = lock(&checks);
                    marks.push(Mark {
                        state: emu.save_state_bytes().map_err(e)?,
                        frame,
                        clock,
                        step,
                        held,
                        progress: c.at,
                        first_due: None,
                        attempt: 0,
                        carry,
                    });
                }
                match marks.last_mut().filter(|m| m.step == step) {
                    Some(m) => {
                        if m.first_due.is_none() && clock.index >= target {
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
                if let Some(m) = marks
                    .last()
                    .filter(|m| by_index && m.step == step && m.attempt > 0)
                {
                    moved.push((step, shift(m.attempt).unwrap_or(0)));
                    let moved = i64::try_from(clock.index).unwrap_or(i64::MAX);
                    let planned = i64::try_from(input.index).unwrap_or(i64::MAX) + m.carry;
                    carry = m.carry + (moved - planned);
                }
                emu.keypad_update(input.mask).map_err(e)?;
                applied.push((frame, input.mask));
                if input.mask != 0 {
                    let mut c = lock(&checks);
                    c.at.presses += 1;
                    c.press_indices.push(clock.index);
                }
                held = input.mask;
                last_applied = frame;
                step += 1;
            }
        }

        emu.cycle().map_err(e)?;
        frame += 1;
        {
            let c = lock(&checks);
            if c.mismatch.is_none()
                && c.at.next >= c.expected.len()
                && c.at.script_next == c.scripts.len()
                && c.clock.is_some_and(|k| k.index >= sync.save_index)
                && ram.u32(rt::G_DUNGEON).map_err(e)? != 0
            {
                let moved = moved
                    .iter()
                    .map(|&(s, frames)| (sync.inputs[s].line.clone(), frames))
                    .collect();
                return Ok(Boot {
                    frame,
                    run_seed_pinned: c.run_seed_pinned,
                    moved,
                    inputs: applied,
                });
            }
        }

        let mismatch = lock(&checks).mismatch.take();
        if let Some(why) = mismatch {
            // Move the blamed press, else the last one; once its shifts are used up, the one
            // before it (a text box can take or miss a press long before the checkpoint).
            let mut at = match blame {
                Some((blamed, _)) => marks.iter().rposition(|m| m.step == blamed),
                None => marks.len().checked_sub(1),
            }
            .ok_or_else(|| format!("{why} (no press to move)"))?;
            loop {
                marks[at].attempt += 1;
                if shift(marks[at].attempt).is_some() {
                    break;
                }
                marks[at].attempt = 0;
                at = at.checked_sub(1).ok_or_else(|| {
                    format!(
                        "{why}; no shift within {MAX_SHIFT} frames of the last {} presses matches",
                        marks.len()
                    )
                })?;
            }
            marks.truncate(at + 1);
            let m = &marks[at];
            eprintln!(
                "boot sync: {why}; retrying boot line \"{}\" shifted {} frames",
                sync.inputs[m.step].line,
                shift(m.attempt).unwrap_or(0)
            );
            if let Some(on_rewind) = watch.on_rewind.as_mut() {
                on_rewind(m.frame);
            }
            emu.load_state_bytes(&m.state).map_err(e)?;
            emu.keypad_update(m.held).map_err(e)?;
            (frame, clock, step, held, carry) = (m.frame, m.clock, m.step, m.held, m.carry);
            moved.retain(|&(s, _)| s < m.step);
            // The mark is taken before its frame's input, so that frame's change is undone too.
            applied.retain(|&(f, _)| f < m.frame);
            let mut c = lock(&checks);
            blame = Some((m.step, blame.map_or(c.at, |b| b.1)));
            c.clock = Some(clock);
            c.at = m.progress;
            if !c.at.run_seed_seen {
                c.run_seed_pinned = None;
            }
            let presses = c.at.presses;
            c.press_indices.truncate(presses);
            c.mismatch = None;
        } else if let Some((_, failed)) = blame {
            let c = lock(&checks);
            if c.at.next >= failed.next && c.at.script_next >= failed.script_next {
                blame = None;
            }
        }
    }
    let c = lock(&checks);
    Err(format!(
        "the synced boot did not finish in {max_frames} frames ({} of {} checkpoints)",
        c.at.next,
        c.expected.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# c\nseed 0000f1eb\ninput 900 100 START\ninput 906 120 -\ncheck 0206c590 30bdcabf\nscript 1234 e4\nsave 24960 98638\n";

    #[test]
    fn parses_sync_file() {
        let s = parse_sync(TEXT).unwrap();
        assert_eq!(s.seed, 0xF1EB);
        assert_eq!((s.save_frame, s.save_index), (24960, 98638));
        assert_eq!(s.checks, [(0x0206_C590, 0x30BD_CABF)]);
        assert_eq!(s.scripts, [(1234, 0xE4)]);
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
    fn script_checks_allow_jitter_near_a_press_only() {
        let mut c = Checks {
            press_targets: vec![100, 200],
            ..Default::default()
        };
        assert!(c.script_mismatch(150, 0x30, 0x31, 150).is_some()); // other opcode
        assert!(c.script_mismatch(150, 0x30, 0x30, 98).is_none()); // just before press 1
        assert!(c.script_mismatch(250, 0x30, 0x30, 50).is_some()); // a box closed two presses early
        c.at.presses = 1;
        c.press_indices = vec![102];
        assert!(c.script_mismatch(150, 0x30, 0x30, 160).is_none());
        assert!(c.script_mismatch(90, 0x30, 0x30, 110).is_none()); // just after press 1
        assert!(c.script_mismatch(90, 0x30, 0x30, 300).is_some());
    }

    #[test]
    fn pins_only_near_states() {
        let step =
            |s: u32, n: u32| (0..n).fold(s, |s, _| s.wrapping_mul(rt::LCG_MUL).wrapping_add(1));
        let s = 0xFB43_3107;
        assert!(pin_distance_ok(s, step(s, 14)));
        assert!(pin_distance_ok(step(s, 14), s));
        assert!(!pin_distance_ok(s, step(s, 65)));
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
