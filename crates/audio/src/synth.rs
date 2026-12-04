//! Nintendo DS sound hardware synthesizer approximation.
//!
//! Models PCM/ADPCM sample playback with linear interpolation, PSG pulse waves
//! (8 duty cycles), 15-bit LFSR noise, DS-curve ADSR envelopes stepped at 192 Hz,
//! LFO modulation (pitch, volume, pan), and stereo panning.

use std::sync::Arc;

use crate::sbnk::SubInstrument;
use crate::swar::{DecodedWave, Swar};

/// DS audio sequencer/envelope tick rate in Hz.
pub const DS_TICK_HZ: f64 = 192.0;

/// Envelope attenuation floor in centibels / dB (DS hardware ~ -92.544 dB = -723 * 0.128 dB).
const ENV_MIN_DB: f32 = -92.544;

/// Converts a DS `0..=127` sustain level into dB attenuation (`0.0` at 127, `-92.544` at 0).
fn sustain_to_db(sustain: u8) -> f32 {
    if sustain >= 127 {
        return 0.0;
    }
    if sustain == 0 {
        return ENV_MIN_DB;
    }
    // Standard Nitro attenuation curve: 20 * log10(sustain / 127)
    20.0 * (f32::from(sustain) / 127.0).log10()
}

/// Converts a DS `0..=127` attack rate to per-192Hz-tick linear multiplier in `[0, 1]`.
fn attack_step(attack: u8) -> f32 {
    if attack >= 127 {
        return 1.0;
    }
    // DS attack: higher value = faster attack.
    // Nitro maps 0..=127 roughly to ~1.5s down to ~5ms.
    let val = f32::from(attack);
    if val >= 109.0 {
        (127.0 - val).max(1.0) / 127.0 * 0.5 + 0.5
    } else {
        // Exponentially faster as attack approaches 127.
        let ticks = (2.0f32).powf((127.0 - val) / 16.0).max(1.0);
        (1.0 / ticks).clamp(0.002, 1.0)
    }
}

/// Converts a DS `0..=127` decay/release rate to per-192Hz-tick dB drop.
fn decay_release_db_step(rate: u8) -> f32 {
    if rate >= 127 {
        return 96.0;
    }
    if rate == 0 {
        return 0.015;
    }
    // Nitro decay/release: higher value = faster drop in dB per 192 Hz tick.
    let r = f32::from(rate);
    0.04 * (2.0f32).powf(r / 15.0)
}

/// Converts decibels to linear amplitude gain.
#[inline]
fn db_to_gain(db: f32) -> f32 {
    if db <= ENV_MIN_DB {
        0.0
    } else if db >= 0.0 {
        1.0
    } else {
        (10.0f32).powf(db / 20.0)
    }
}

/// ADSR envelope phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvStage {
    Attack,
    Decay,
    Sustain,
    Release,
    Finished,
}

/// DS ADSR envelope state.
#[derive(Debug, Clone)]
struct Envelope {
    stage: EnvStage,
    /// Current linear level during Attack (`0.0..=1.0`), then dB during Decay/Sustain/Release.
    attack_level: f32,
    db: f32,
    attack_rate: f32,
    decay_step: f32,
    sustain_db: f32,
    release_step: f32,
}

impl Envelope {
    fn new(attack: u8, decay: u8, sustain: u8, release: u8) -> Self {
        let mut env = Self {
            stage: EnvStage::Attack,
            attack_level: 0.0,
            db: 0.0,
            attack_rate: attack_step(attack),
            decay_step: decay_release_db_step(decay),
            sustain_db: sustain_to_db(sustain),
            release_step: decay_release_db_step(release),
        };
        if attack >= 127 {
            env.attack_level = 1.0;
            env.stage = EnvStage::Decay;
        }
        env
    }

    /// Steps the envelope by one 192 Hz tick.
    fn tick(&mut self) {
        match self.stage {
            EnvStage::Attack => {
                self.attack_level += self.attack_rate * (1.0 - self.attack_level).max(0.05);
                if self.attack_level >= 0.999 {
                    self.attack_level = 1.0;
                    self.db = 0.0;
                    self.stage = EnvStage::Decay;
                }
            }
            EnvStage::Decay => {
                self.db -= self.decay_step;
                if self.db <= self.sustain_db {
                    self.db = self.sustain_db;
                    self.stage = EnvStage::Sustain;
                }
            }
            EnvStage::Sustain => {}
            EnvStage::Release => {
                self.db -= self.release_step;
                if self.db <= ENV_MIN_DB {
                    self.db = ENV_MIN_DB;
                    self.stage = EnvStage::Finished;
                }
            }
            EnvStage::Finished => {}
        }
    }

    fn trigger_release(&mut self) {
        if self.stage != EnvStage::Release && self.stage != EnvStage::Finished {
            if self.stage == EnvStage::Attack {
                self.db = if self.attack_level > 0.0001 {
                    20.0 * self.attack_level.log10()
                } else {
                    ENV_MIN_DB
                };
            }
            self.stage = EnvStage::Release;
        }
    }

    #[inline]
    fn gain(&self) -> f32 {
        match self.stage {
            EnvStage::Attack => self.attack_level,
            EnvStage::Finished => 0.0,
            _ => db_to_gain(self.db),
        }
    }
}

/// What sound source a voice renders.
#[derive(Clone)]
enum VoiceSource {
    Pcm {
        wave: Arc<DecodedWave>,
        wave_idx: usize,
        phase: f64,
    },
    Psg {
        duty_fraction: f64,
        phase: f64,
    },
    Noise {
        lfsr: u16,
        phase: f64,
    },
}

/// One active synthesizer voice.
#[derive(Clone)]
pub struct Voice {
    pub track_id: u8,
    pub priority: u8,
    pub active: bool,
    pub released: bool,
    pub age: u64,
    source: VoiceSource,
    base_note: u8,
    note: f64,
    velocity: f32,
    inst_pan: i32,
    env: Envelope,
    /// Remaining note duration in sequence ticks (`None` when tied/infinite until note-off).
    remaining_ticks: Option<u32>,
    /// Portamento glide state.
    porta_target: f64,
    porta_step: f64,
}

impl Voice {
    /// Steps the voice's envelope by one 192 Hz tick.
    pub fn tick_192hz(&mut self) {
        self.env.tick();
        if self.env.stage == EnvStage::Finished {
            self.active = false;
        }
        if (self.note - self.porta_target).abs() > 1e-4 {
            let diff = self.porta_target - self.note;
            if diff.abs() <= self.porta_step {
                self.note = self.porta_target;
            } else {
                self.note += diff.signum() * self.porta_step;
            }
        }
    }

    /// Decrements note duration by 1 sequence tick; releases when it reaches 0.
    pub fn tick_seq(&mut self) {
        if let Some(left) = self.remaining_ticks.as_mut() {
            if *left <= 1 {
                *left = 0;
                self.release();
            } else {
                *left -= 1;
            }
        }
    }

    pub fn release(&mut self) {
        if !self.released {
            self.released = true;
            self.remaining_ticks = None;
            self.env.trigger_release();
        }
    }

    /// Renders 1 stereo frame `(left, right)` at `sample_rate`, applying track parameters.
    #[allow(clippy::too_many_arguments)]
    fn render_sample(
        &mut self,
        sample_rate: f64,
        pitch_semitones: f64,
        track_gain: f32,
        track_pan: i32,
        lfo_vol_db: f32,
        lfo_pan: i32,
    ) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }

        let effective_note = self.note + pitch_semitones;
        let semitone_diff = effective_note - f64::from(self.base_note);
        let pitch_ratio = 2.0f64.powf(semitone_diff / 12.0);

        let raw = match &mut self.source {
            VoiceSource::Pcm { wave, phase, .. } => {
                if wave.samples.is_empty() {
                    self.active = false;
                    return (0.0, 0.0);
                }
                let step = (f64::from(wave.sample_rate) * pitch_ratio) / sample_rate;
                let idx = *phase as usize;
                let sample = if idx >= wave.samples.len() {
                    if wave.loops && wave.loop_end > wave.loop_start {
                        let loop_len = (wave.loop_end - wave.loop_start) as f64;
                        *phase =
                            wave.loop_start as f64 + ((*phase - wave.loop_start as f64) % loop_len);
                        let i0 = (*phase as usize).min(wave.samples.len() - 1);
                        let i1 = if i0 + 1 >= wave.loop_end {
                            wave.loop_start
                        } else {
                            (i0 + 1).min(wave.samples.len() - 1)
                        };
                        let frac = (*phase - (*phase).floor()) as f32;
                        let s0 = f32::from(wave.samples[i0]) / 32768.0;
                        let s1 = f32::from(wave.samples[i1]) / 32768.0;
                        s0 + (s1 - s0) * frac
                    } else {
                        self.active = false;
                        return (0.0, 0.0);
                    }
                } else {
                    let i0 = idx;
                    let i1 = if wave.loops && i0 + 1 >= wave.loop_end {
                        wave.loop_start.min(wave.samples.len() - 1)
                    } else {
                        (i0 + 1).min(wave.samples.len() - 1)
                    };
                    let frac = (*phase - (*phase).floor()) as f32;
                    let s0 = f32::from(wave.samples[i0]) / 32768.0;
                    let s1 = f32::from(wave.samples[i1]) / 32768.0;
                    s0 + (s1 - s0) * frac
                };

                *phase += step;
                if wave.loops && wave.loop_end > wave.loop_start {
                    let le = wave.loop_end as f64;
                    if *phase >= le {
                        let loop_len = (wave.loop_end - wave.loop_start) as f64;
                        *phase = wave.loop_start as f64 + ((*phase - le) % loop_len);
                    }
                } else if *phase >= wave.samples.len() as f64 {
                    self.active = false;
                }
                sample
            }
            VoiceSource::Psg {
                duty_fraction,
                phase,
            } => {
                let freq = 440.0 * 2.0f64.powf((effective_note - 69.0) / 12.0);
                let step = freq / sample_rate;
                let s = if *duty_fraction <= 0.0 {
                    0.0
                } else if *phase < *duty_fraction {
                    0.5
                } else {
                    -0.5
                };
                *phase = (*phase + step).rem_euclid(1.0);
                s
            }
            VoiceSource::Noise { lfsr, phase } => {
                let freq = (440.0 * 2.0f64.powf((effective_note - 69.0) / 12.0) * 16.0)
                    .clamp(100.0, sample_rate * 2.0);
                let step = freq / sample_rate;
                *phase += step;
                while *phase >= 1.0 {
                    *phase -= 1.0;
                    let carry = *lfsr & 1;
                    *lfsr >>= 1;
                    if carry != 0 {
                        *lfsr ^= 0x6000;
                    }
                    if *lfsr == 0 {
                        *lfsr = 0x7FFF;
                    }
                }
                if (*lfsr & 1) != 0 { 0.35 } else { -0.35 }
            }
        };

        let env_gain = self.env.gain();
        let mod_gain = db_to_gain(lfo_vol_db);
        let amp = raw * self.velocity * track_gain * env_gain * mod_gain;

        // Combine instrument pan, track pan, and LFO pan (each centered around 64).
        let pan_val = (self.inst_pan + (track_pan - 64) + lfo_pan).clamp(0, 127) as f32 / 127.0;
        let left = amp * (1.0 - pan_val).sqrt();
        let right = amp * pan_val.sqrt();
        (left, right)
    }
}

/// Track-level modulation & pitch state passed to [`Synth::render_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct TrackAudioState {
    pub pitch_semitones: f64,
    pub track_gain: f32,
    pub pan: i32,
    pub lfo_vol_db: f32,
    pub lfo_pan: i32,
}

/// Hardware voice pool for a single sequence player (up to 16 DS channels).
#[derive(Clone)]
pub struct Synth {
    voices: Vec<Voice>,
    max_voices: usize,
    sample_rate: f64,
    next_age: u64,
}

impl Synth {
    pub fn new(sample_rate: u32, max_voices: usize) -> Self {
        Self {
            voices: Vec::with_capacity(max_voices),
            max_voices: max_voices.max(1),
            sample_rate: f64::from(sample_rate.max(1)),
            next_age: 1,
        }
    }

    pub fn active_count(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    pub fn release_track(&mut self, track_id: u8) {
        for v in &mut self.voices {
            if v.active && v.track_id == track_id {
                v.release();
            }
        }
    }

    pub fn kill_all(&mut self) {
        self.voices.clear();
    }

    pub fn tick_192hz(&mut self) {
        for v in &mut self.voices {
            if v.active {
                v.tick_192hz();
            }
        }
        self.voices.retain(|v| v.active);
    }

    pub fn tick_seq_track(&mut self, track_id: u8) {
        for v in &mut self.voices {
            if v.active && v.track_id == track_id {
                v.tick_seq();
            }
        }
    }

    /// Spawns a new note voice from an [`Sbnk`](crate::sbnk::Sbnk) sub-instrument and wave archives.
    #[allow(clippy::too_many_arguments)]
    pub fn note_on(
        &mut self,
        track_id: u8,
        priority: u8,
        sub: &SubInstrument,
        wave_arcs: &[Option<Arc<Swar>>; 4],
        note: u8,
        velocity: u8,
        duration_ticks: Option<u32>,
        adsr_override: [Option<u8>; 4],
        porta_from: Option<(f64, f64)>,
    ) {
        let (param, source) = match sub {
            SubInstrument::Pcm(p) => {
                let slot = usize::from(p.swar_slot);
                let Some(swar) = wave_arcs.get(slot).and_then(|w| w.as_ref()) else {
                    return;
                };
                let Some(wave) = swar.wave(p.swav_id) else {
                    return;
                };
                (
                    *p,
                    VoiceSource::Pcm {
                        wave: Arc::new(wave.clone()),
                        wave_idx: usize::from(p.swav_id),
                        phase: 0.0,
                    },
                )
            }
            SubInstrument::Psg { duty, param } => {
                let frac = match duty & 7 {
                    0 => 0.125,
                    1 => 0.25,
                    2 => 0.375,
                    3 => 0.5,
                    4 => 0.625,
                    5 => 0.75,
                    6 => 0.875,
                    _ => 0.0,
                };
                (
                    *param,
                    VoiceSource::Psg {
                        duty_fraction: frac,
                        phase: 0.0,
                    },
                )
            }
            SubInstrument::Noise(param) => (
                *param,
                VoiceSource::Noise {
                    lfsr: 0x7FFF,
                    phase: 0.0,
                },
            ),
        };

        let attack = adsr_override[0].unwrap_or(param.attack);
        let decay = adsr_override[1].unwrap_or(param.decay);
        let sustain = adsr_override[2].unwrap_or(param.sustain);
        let release = adsr_override[3].unwrap_or(param.release);

        let target_note = f64::from(note);
        let (start_note, porta_step) = match porta_from {
            Some((from_note, step)) => (from_note, step),
            None => (target_note, 0.0),
        };

        let vel_gain = (f32::from(velocity) / 127.0).powi(2);

        let voice = Voice {
            track_id,
            priority,
            active: true,
            released: false,
            age: self.next_age,
            source,
            base_note: param.base_note,
            note: start_note,
            velocity: vel_gain,
            inst_pan: i32::from(param.pan),
            env: Envelope::new(attack, decay, sustain, release),
            remaining_ticks: duration_ticks,
            porta_target: target_note,
            porta_step,
        };
        self.next_age = self.next_age.wrapping_add(1);

        if self.voices.len() < self.max_voices {
            self.voices.push(voice);
            return;
        }

        // Steal lowest-priority / released / oldest voice.
        if let Some((victim_idx, _)) = self.voices.iter().enumerate().min_by_key(|(_, v)| {
            (
                if !v.active {
                    0u8
                } else if v.released {
                    1u8
                } else {
                    2u8
                },
                v.priority,
                v.age,
            )
        }) {
            let victim = &self.voices[victim_idx];
            if !victim.active || victim.released || victim.priority <= priority {
                self.voices[victim_idx] = voice;
            }
        }
    }

    /// Renders one stereo sample across all active voices using per-track state.
    pub fn render_frame(&mut self, tracks: &[TrackAudioState; 16]) -> (f32, f32) {
        let mut l = 0.0f32;
        let mut r = 0.0f32;
        for v in &mut self.voices {
            if !v.active {
                continue;
            }
            let st = tracks
                .get(usize::from(v.track_id))
                .copied()
                .unwrap_or_default();
            let (vl, vr) = v.render_sample(
                self.sample_rate,
                st.pitch_semitones,
                st.track_gain,
                st.pan,
                st.lfo_vol_db,
                st.lfo_pan,
            );
            l += vl;
            r += vr;
        }
        (l, r)
    }
}

/// Exposes `VoiceSource` wave_idx for debugging/tests without leaking internals.
#[allow(dead_code)]
fn _unused_wave_idx(v: &Voice) -> Option<usize> {
    match &v.source {
        VoiceSource::Pcm { wave_idx, .. } => Some(*wave_idx),
        _ => None,
    }
}
