//! Nintendo DS `SSEQ` / `SSAR` bytecode sequencer.

use std::sync::Arc;

use crate::read::Cursor;
use crate::sbnk::Sbnk;
use crate::swar::Swar;
use crate::synth::{DS_TICK_HZ, Synth, TrackAudioState};

const MAX_TRACKS: usize = 16;
const MAX_STACK: usize = 3;
const MAX_CMDS_PER_TICK: usize = 256;

#[derive(Debug, Clone, Copy, Default)]
struct LoopFrame {
    start_pos: usize,
    remaining: u8,
}

#[derive(Debug, Clone)]
struct Track {
    active: bool,
    pc: usize,
    wait_ticks: u32,
    program: u16,
    vol: u8,
    expression: u8,
    pan: u8,
    transpose: i8,
    pitch_bend: i8,
    pitch_bend_range: u8,
    priority: u8,
    mono: bool,
    tie: bool,
    porta_on: bool,
    porta_key: u8,
    porta_time: u8,
    sweep_pitch: i16,
    mod_type: u8,
    mod_depth: u8,
    mod_speed: u8,
    mod_range: u8,
    mod_delay: u16,
    mod_delay_cnt: u16,
    mod_phase: f64,
    adsr_override: [Option<u8>; 4],
    last_note: Option<u8>,
    call_stack: [usize; MAX_STACK],
    call_sp: usize,
    loop_stack: [LoopFrame; MAX_STACK],
    loop_sp: usize,
    cmp_flag: bool,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            active: false,
            pc: 0,
            wait_ticks: 0,
            program: 0,
            vol: 127,
            expression: 127,
            pan: 64,
            transpose: 0,
            pitch_bend: 0,
            pitch_bend_range: 2,
            priority: 64,
            mono: false,
            tie: false,
            porta_on: false,
            porta_key: 60,
            porta_time: 0,
            sweep_pitch: 0,
            mod_type: 0,
            mod_depth: 0,
            mod_speed: 16,
            mod_range: 1,
            mod_delay: 0,
            mod_delay_cnt: 0,
            mod_phase: 0.0,
            adsr_override: [None; 4],
            last_note: None,
            call_stack: [0; MAX_STACK],
            call_sp: 0,
            loop_stack: [LoopFrame::default(); MAX_STACK],
            loop_sp: 0,
            cmp_flag: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ArgOverride {
    None,
    Random { min: i16, max: i16 },
    Variable { var_idx: u8 },
}

/// Drives one playing `SSEQ` or `SSAR` sub-sequence with up to 16 tracks.
#[derive(Clone)]
pub struct SeqPlayer {
    bytecode: Arc<[u8]>,
    bank: Arc<Sbnk>,
    wave_arcs: [Option<Arc<Swar>>; 4],
    synth: Synth,
    tracks: [Track; MAX_TRACKS],
    vars: [i16; 32],
    master_vol: u8,
    seq_vol: u8,
    tempo: u16,
    tempo_acc: u32,
    samples_per_192hz: f64,
    tick_sample_acc: f64,
    rng_state: u32,
}

impl SeqPlayer {
    /// Creates a new sequencer playing `bytecode` starting at `start_offset`.
    pub fn new(
        bytecode: Arc<[u8]>,
        start_offset: usize,
        seq_vol: u8,
        bank: Arc<Sbnk>,
        wave_arcs: [Option<Arc<Swar>>; 4],
        sample_rate: u32,
    ) -> Self {
        let mut tracks: [Track; MAX_TRACKS] = std::array::from_fn(|_| Track::default());
        tracks[0].active = start_offset < bytecode.len();
        tracks[0].pc = start_offset;

        let sr = f64::from(sample_rate.max(1));
        Self {
            bytecode,
            bank,
            wave_arcs,
            synth: Synth::new(sample_rate, 16),
            tracks,
            vars: [-1; 32],
            master_vol: 127,
            seq_vol,
            tempo: 120,
            tempo_acc: 0,
            samples_per_192hz: sr / DS_TICK_HZ,
            tick_sample_acc: 0.0,
            rng_state: 0x1234_5678,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.tracks.iter().all(|t| !t.active) && self.synth.active_count() == 0
    }

    fn next_rand(&mut self, min: i16, max: i16) -> i16 {
        self.rng_state = self
            .rng_state
            .wrapping_mul(1664525)
            .wrapping_add(1013904223);
        let lo = i32::from(min.min(max));
        let hi = i32::from(min.max(max));
        let span = (hi - lo + 1).max(1) as u32;
        (lo + ((self.rng_state >> 16) % span) as i32) as i16
    }

    fn tick_192hz(&mut self) {
        self.synth.tick_192hz();
        for t in &mut self.tracks {
            if !t.active {
                continue;
            }
            if t.mod_delay_cnt > 0 {
                t.mod_delay_cnt -= 1;
            } else if t.mod_depth > 0 {
                // DS mod_speed is in ~cycles per 256 ticks
                t.mod_phase = (t.mod_phase + f64::from(t.mod_speed) / 256.0).rem_euclid(1.0);
            }
        }

        self.tempo_acc += u32::from(self.tempo);
        while self.tempo_acc >= 240 {
            self.tempo_acc -= 240;
            for tid in 0..MAX_TRACKS {
                if self.tracks[tid].active {
                    self.step_track(tid);
                }
            }
        }
    }

    fn step_track(&mut self, tid: usize) {
        self.synth.tick_seq_track(tid as u8);

        if self.tracks[tid].wait_ticks > 0 {
            self.tracks[tid].wait_ticks -= 1;
            if self.tracks[tid].wait_ticks > 0 {
                return;
            }
        }

        let bytecode = Arc::clone(&self.bytecode);
        let mut cursor = Cursor::new(&bytecode, self.tracks[tid].pc);
        let mut cmds = 0usize;

        while self.tracks[tid].active
            && self.tracks[tid].wait_ticks == 0
            && cmds < MAX_CMDS_PER_TICK
        {
            cmds += 1;
            let Some(op) = cursor.read_u8() else {
                self.tracks[tid].active = false;
                break;
            };

            let (op, arg_ovr, cond_skip) = self.resolve_prefixes(tid, op, &mut cursor);
            let Some(op) = op else {
                self.tracks[tid].active = false;
                break;
            };

            if cond_skip {
                self.skip_command(op, &mut cursor);
                continue;
            }

            if !self.exec_command(tid, op, arg_ovr, &mut cursor) {
                break;
            }
        }

        self.tracks[tid].pc = cursor.pos();
    }

    fn resolve_prefixes(
        &mut self,
        tid: usize,
        mut op: u8,
        cursor: &mut Cursor<'_>,
    ) -> (Option<u8>, ArgOverride, bool) {
        let mut ovr = ArgOverride::None;
        let mut cond_skip = false;

        for _ in 0..4 {
            match op {
                0xA0 => {
                    let Some(min) = cursor.read_i16() else {
                        return (None, ovr, cond_skip);
                    };
                    let Some(max) = cursor.read_i16() else {
                        return (None, ovr, cond_skip);
                    };
                    ovr = ArgOverride::Random { min, max };
                }
                0xA1 => {
                    let Some(var_idx) = cursor.read_u8() else {
                        return (None, ovr, cond_skip);
                    };
                    ovr = ArgOverride::Variable { var_idx };
                }
                0xA2 => {
                    if !self.tracks[tid].cmp_flag {
                        cond_skip = true;
                    }
                }
                _ => return (Some(op), ovr, cond_skip),
            }
            let Some(next_op) = cursor.read_u8() else {
                return (None, ovr, cond_skip);
            };
            op = next_op;
        }
        (Some(op), ovr, cond_skip)
    }

    fn apply_override_i32(&mut self, ovr: ArgOverride, normal: i32) -> i32 {
        match ovr {
            ArgOverride::None => normal,
            ArgOverride::Random { min, max } => i32::from(self.next_rand(min, max)),
            ArgOverride::Variable { var_idx } => {
                i32::from(self.vars.get(usize::from(var_idx)).copied().unwrap_or(0))
            }
        }
    }

    fn exec_command(
        &mut self,
        tid: usize,
        op: u8,
        ovr: ArgOverride,
        cursor: &mut Cursor<'_>,
    ) -> bool {
        match op {
            0x00..=0x7F => {
                let Some(vel) = cursor.read_u8() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let dur_raw = match ovr {
                    ArgOverride::None => {
                        let Some(d) = cursor.read_vlq() else {
                            self.tracks[tid].active = false;
                            return false;
                        };
                        d
                    }
                    _ => {
                        // With 0xA0/0xA1 prefix, the SSEQ stream omits the trailing arg bytes
                        // or replaces the last arg; Nitro replaces the duration value directly.
                        let _ = cursor.read_vlq();
                        self.apply_override_i32(ovr, 0).max(0) as u32
                    }
                };

                let note =
                    (i16::from(op) + i16::from(self.tracks[tid].transpose)).clamp(0, 127) as u8;
                let track = &self.tracks[tid];
                if track.mono {
                    self.synth.release_track(tid as u8);
                }

                let porta_from = if self.tracks[tid].porta_on {
                    let from = f64::from(self.tracks[tid].porta_key);
                    let step = if self.tracks[tid].porta_time == 0 {
                        12.0
                    } else {
                        12.0 / f64::from(self.tracks[tid].porta_time)
                    };
                    self.tracks[tid].porta_key = note;
                    Some((from, step))
                } else {
                    None
                };

                let track = &mut self.tracks[tid];
                track.last_note = Some(note);
                track.mod_delay_cnt = track.mod_delay;

                let dur_opt = if track.tie || dur_raw == 0 {
                    None
                } else {
                    Some(dur_raw)
                };

                if let Some(sub) = self.bank.resolve(track.program, note).cloned() {
                    self.synth.note_on(
                        tid as u8,
                        track.priority,
                        &sub,
                        &self.wave_arcs,
                        note,
                        vel.clamp(1, 127),
                        dur_opt,
                        track.adsr_override,
                        porta_from,
                    );
                }
                if self.tracks[tid].mono {
                    self.tracks[tid].wait_ticks = dur_raw;
                }
            }
            0x80 => {
                let wait = match ovr {
                    ArgOverride::None => {
                        let Some(w) = cursor.read_vlq() else {
                            self.tracks[tid].active = false;
                            return false;
                        };
                        w
                    }
                    _ => {
                        let _ = cursor.read_vlq();
                        self.apply_override_i32(ovr, 0).max(0) as u32
                    }
                };
                self.tracks[tid].wait_ticks = wait;
            }
            0x81 => {
                let Some(prog) = cursor.read_vlq() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let prog = self.apply_override_i32(ovr, prog as i32).max(0) as u16;
                self.tracks[tid].program = prog;
            }
            0x93 => {
                let Some(target) = cursor.read_u8() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let Some(off) = cursor.read_u24() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let idx = usize::from(target);
                if idx < MAX_TRACKS && (off as usize) < self.bytecode.len() {
                    self.tracks[idx].active = true;
                    self.tracks[idx].pc = off as usize;
                    self.tracks[idx].wait_ticks = 0;
                }
            }
            0x94 => {
                let Some(off) = cursor.read_u24() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                if !cursor.set_pos(off as usize) {
                    self.tracks[tid].active = false;
                    return false;
                }
            }
            0x95 => {
                let Some(off) = cursor.read_u24() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let t = &mut self.tracks[tid];
                if t.call_sp < MAX_STACK && (off as usize) < self.bytecode.len() {
                    t.call_stack[t.call_sp] = cursor.pos();
                    t.call_sp += 1;
                    cursor.set_pos(off as usize);
                }
            }
            0xB0..=0xBD => {
                let Some(var_idx) = cursor.read_u8() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let Some(rhs_raw) = cursor.read_i16() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let rhs = self.apply_override_i32(ovr, i32::from(rhs_raw)) as i16;
                let idx = usize::from(var_idx);
                if idx < 32 {
                    let cur = self.vars[idx];
                    match op {
                        0xB0 => self.vars[idx] = rhs,
                        0xB1 => self.vars[idx] = cur.saturating_add(rhs),
                        0xB2 => self.vars[idx] = cur.saturating_sub(rhs),
                        0xB3 => self.vars[idx] = cur.saturating_mul(rhs),
                        0xB4 => {
                            if rhs != 0 {
                                self.vars[idx] = cur.saturating_div(rhs);
                            }
                        }
                        0xB5 => {
                            let shift = rhs.clamp(-15, 15);
                            self.vars[idx] = if shift >= 0 {
                                cur.wrapping_shl(shift as u32)
                            } else {
                                cur.wrapping_shr((-shift) as u32)
                            };
                        }
                        0xB6 => {
                            self.vars[idx] = if rhs >= 0 {
                                self.next_rand(0, rhs)
                            } else {
                                self.next_rand(rhs, 0)
                            };
                        }
                        0xB8 => self.tracks[tid].cmp_flag = cur == rhs,
                        0xB9 => self.tracks[tid].cmp_flag = cur >= rhs,
                        0xBA => self.tracks[tid].cmp_flag = cur > rhs,
                        0xBB => self.tracks[tid].cmp_flag = cur <= rhs,
                        0xBC => self.tracks[tid].cmp_flag = cur < rhs,
                        0xBD => self.tracks[tid].cmp_flag = cur != rhs,
                        _ => {}
                    }
                }
            }
            0xC0..=0xCF => {
                let Some(arg) = cursor.read_u8() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let val = self.apply_override_i32(ovr, i32::from(arg));
                let t = &mut self.tracks[tid];
                match op {
                    0xC0 => t.pan = val.clamp(0, 127) as u8,
                    0xC1 => t.vol = val.clamp(0, 127) as u8,
                    0xC2 => self.master_vol = val.clamp(0, 127) as u8,
                    0xC3 => t.transpose = val as i8,
                    0xC4 => t.pitch_bend = val as i8,
                    0xC5 => t.pitch_bend_range = val.clamp(0, 127) as u8,
                    0xC6 => t.priority = val.clamp(0, 127) as u8,
                    0xC7 => t.mono = (val & 1) != 0,
                    0xC8 => {
                        t.tie = (val & 1) != 0;
                        self.synth.release_track(tid as u8);
                    }
                    0xC9 => t.porta_key = val.clamp(0, 127) as u8,
                    0xCA => t.mod_depth = val.clamp(0, 127) as u8,
                    0xCB => t.mod_speed = val.clamp(0, 127) as u8,
                    0xCC => t.mod_type = val.clamp(0, 2) as u8,
                    0xCD => t.mod_range = val.clamp(0, 127) as u8,
                    0xCE => t.porta_on = (val & 1) != 0,
                    0xCF => t.porta_time = val.clamp(0, 127) as u8,
                    _ => {}
                }
            }
            0xD0..=0xD6 => {
                let Some(arg) = cursor.read_u8() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let val = self.apply_override_i32(ovr, i32::from(arg)).clamp(0, 127) as u8;
                let t = &mut self.tracks[tid];
                match op {
                    0xD0 => t.adsr_override[0] = Some(val),
                    0xD1 => t.adsr_override[1] = Some(val),
                    0xD2 => t.adsr_override[2] = Some(val),
                    0xD3 => t.adsr_override[3] = Some(val),
                    0xD4 => {
                        if t.loop_sp < MAX_STACK {
                            t.loop_stack[t.loop_sp] = LoopFrame {
                                start_pos: cursor.pos(),
                                remaining: val,
                            };
                            t.loop_sp += 1;
                        }
                    }
                    0xD5 => t.expression = val,
                    0xD6 => {} // printvar (debug no-op)
                    _ => {}
                }
            }
            0xE0 => {
                let Some(v) = cursor.read_u16() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let v = self.apply_override_i32(ovr, i32::from(v)).clamp(0, 65535) as u16;
                self.tracks[tid].mod_delay = v;
            }
            0xE1 => {
                let Some(v) = cursor.read_u16() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                let v = self.apply_override_i32(ovr, i32::from(v)).clamp(1, 65535) as u16;
                self.tempo = v;
            }
            0xE3 => {
                let Some(v) = cursor.read_i16() else {
                    self.tracks[tid].active = false;
                    return false;
                };
                self.tracks[tid].sweep_pitch = self.apply_override_i32(ovr, i32::from(v)) as i16;
            }
            0xFC => {
                let t = &mut self.tracks[tid];
                if t.loop_sp > 0 {
                    let top = &mut t.loop_stack[t.loop_sp - 1];
                    if top.remaining == 0 {
                        cursor.set_pos(top.start_pos);
                    } else if top.remaining > 1 {
                        top.remaining -= 1;
                        cursor.set_pos(top.start_pos);
                    } else {
                        t.loop_sp -= 1;
                    }
                }
            }
            0xFD => {
                let t = &mut self.tracks[tid];
                if t.call_sp > 0 {
                    t.call_sp -= 1;
                    let ret = t.call_stack[t.call_sp];
                    cursor.set_pos(ret);
                }
            }
            0xFE => {
                let _ = cursor.read_u16();
            }
            0xFF => {
                self.tracks[tid].active = false;
                self.synth.release_track(tid as u8);
                return false;
            }
            _ => {
                // Unknown opcode: stop track safely.
                self.tracks[tid].active = false;
                return false;
            }
        }
        true
    }

    fn skip_command(&self, op: u8, cursor: &mut Cursor<'_>) {
        match op {
            0x00..=0x7F => {
                let _ = cursor.read_u8();
                let _ = cursor.read_vlq();
            }
            0x80 | 0x81 => {
                let _ = cursor.read_vlq();
            }
            0x93 => {
                let _ = cursor.read_u8();
                let _ = cursor.read_u24();
            }
            0x94 | 0x95 => {
                let _ = cursor.read_u24();
            }
            0xB0..=0xBD => {
                let _ = cursor.read_u8();
                let _ = cursor.read_i16();
            }
            0xC0..=0xD6 => {
                let _ = cursor.read_u8();
            }
            0xE0 | 0xE1 | 0xE3 | 0xFE => {
                let _ = cursor.read_u16();
            }
            _ => {}
        }
    }

    fn track_audio_states(&self) -> [TrackAudioState; 16] {
        let global_vol = (f32::from(self.master_vol) / 127.0) * (f32::from(self.seq_vol) / 127.0);
        std::array::from_fn(|i| {
            let t = &self.tracks[i];
            let lfo_sin = (t.mod_phase * std::f64::consts::TAU).sin();
            let lfo_scale = if t.mod_delay_cnt == 0 {
                (f64::from(t.mod_depth) / 127.0) * f64::from(t.mod_range) * lfo_sin
            } else {
                0.0
            };
            let pitch_bend = (f64::from(t.pitch_bend) / 127.0) * f64::from(t.pitch_bend_range);
            let lfo_pitch = if t.mod_type == 0 { lfo_scale } else { 0.0 };
            let lfo_vol_db = if t.mod_type == 1 {
                (lfo_scale * 6.0) as f32
            } else {
                0.0
            };
            let lfo_pan = if t.mod_type == 2 {
                (lfo_scale * 32.0) as i32
            } else {
                0
            };
            let track_gain =
                global_vol * (f32::from(t.vol) / 127.0) * (f32::from(t.expression) / 127.0);

            TrackAudioState {
                pitch_semitones: pitch_bend + lfo_pitch,
                track_gain,
                pan: i32::from(t.pan),
                lfo_vol_db,
                lfo_pan,
            }
        })
    }

    /// Renders `frames` stereo samples, accumulating into `out` (`len == frames * 2`).
    pub fn render_add_stereo(&mut self, out: &mut [f32], scale: f32) {
        let mut states = self.track_audio_states();
        for pair in out.chunks_exact_mut(2) {
            self.tick_sample_acc += 1.0;
            if self.tick_sample_acc >= self.samples_per_192hz {
                self.tick_sample_acc -= self.samples_per_192hz;
                self.tick_192hz();
                states = self.track_audio_states();
            }
            let (l, r) = self.synth.render_frame(&states);
            pair[0] += l * scale;
            pair[1] += r * scale;
        }
    }

    /// Renders mono samples, accumulating into `out`.
    pub fn render_add_mono(&mut self, out: &mut [f32], scale: f32) {
        let mut states = self.track_audio_states();
        for o in out.iter_mut() {
            self.tick_sample_acc += 1.0;
            if self.tick_sample_acc >= self.samples_per_192hz {
                self.tick_sample_acc -= self.samples_per_192hz;
                self.tick_192hz();
                states = self.track_audio_states();
            }
            let (l, r) = self.synth.render_frame(&states);
            *o += (l + r) * 0.5 * scale;
        }
    }

    pub fn stop(&mut self) {
        for t in &mut self.tracks {
            t.active = false;
        }
        self.synth.kill_all();
    }
}
