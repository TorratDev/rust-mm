//! High-level SDAT playback engine managing one BGM sequence and up to 16 SFX sequences.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::sbnk::Sbnk;
use crate::sdat::Sdat;
use crate::seq::SeqPlayer;
use crate::sseq::Ssar;
use crate::swar::Swar;

/// Maximum concurrent SFX sequences sounding at once.
pub const MAX_SFX_PLAYERS: usize = 16;

type CachedBank = (Arc<Sbnk>, [Option<Arc<Swar>>; 4]);

#[derive(Clone)]
struct SfxSlot {
    id: u16,
    player: SeqPlayer,
}

/// Self-contained SDAT sequencer & synthesizer engine.
///
/// Caches decoded `SWAR` wave archives, `SBNK` instrument banks, and `SSAR`
/// sequence archives from the loaded `SDAT` so playback starts without re-decoding.
#[derive(Clone)]
pub struct SoundEngine {
    sdat: Sdat,
    sample_rate: u32,
    swars: BTreeMap<u16, Arc<Swar>>,
    banks: BTreeMap<u16, CachedBank>,
    ssar: Option<Arc<Ssar>>,
    ssar_bytecode: Option<Arc<[u8]>>,
    bgm: Option<(u16, SeqPlayer)>,
    sfx: Vec<SfxSlot>,
}

impl SoundEngine {
    /// Creates a new [`SoundEngine`] from a parsed [`Sdat`] archive.
    pub fn new(sdat: Sdat, sample_rate: u32) -> Self {
        let ssar = sdat.load_ssar(0).ok().map(Arc::new);
        let ssar_bytecode = ssar.as_ref().map(|s| Arc::from(s.data()));
        Self {
            sdat,
            sample_rate: sample_rate.max(1),
            swars: BTreeMap::new(),
            banks: BTreeMap::new(),
            ssar,
            ssar_bytecode,
            bgm: None,
            sfx: Vec::new(),
        }
    }

    pub fn sdat(&self) -> &Sdat {
        &self.sdat
    }

    fn load_bank_cached(&mut self, bank_id: u16) -> Option<CachedBank> {
        if let Some(cached) = self.banks.get(&bank_id) {
            return Some(cached.clone());
        }
        let (info, bank) = self.sdat.load_bank(bank_id).ok()?;
        let bank = Arc::new(bank);
        let mut warcs: [Option<Arc<Swar>>; 4] = [None, None, None, None];
        for (slot, &warc_id) in info.wave_arcs.iter().enumerate() {
            if warc_id == 0xFFFF {
                continue;
            }
            if let Some(w) = self.swars.get(&warc_id) {
                warcs[slot] = Some(Arc::clone(w));
            } else if let Ok(decoded) = self.sdat.load_wave_arc(warc_id) {
                let arc = Arc::new(decoded);
                self.swars.insert(warc_id, Arc::clone(&arc));
                warcs[slot] = Some(arc);
            }
        }
        let pair = (bank, warcs);
        self.banks.insert(bank_id, pair.clone());
        Some(pair)
    }

    /// Starts BGM sequence `seq_id` from `INFO SEQ`, replacing any current BGM.
    /// Returns `true` if the sequence was found and started.
    pub fn play_bgm(&mut self, seq_id: u16) -> bool {
        let Ok((info, sseq)) = self.sdat.load_sseq(seq_id) else {
            return false;
        };
        let Some((bank, warcs)) = self.load_bank_cached(info.bank_id) else {
            return false;
        };
        let bytecode: Arc<[u8]> = Arc::from(sseq.data);
        let player = SeqPlayer::new(bytecode, 0, info.vol, bank, warcs, self.sample_rate);
        self.bgm = Some((seq_id, player));
        true
    }

    pub fn stop_bgm(&mut self) {
        self.bgm = None;
    }

    pub fn current_bgm(&self) -> Option<u16> {
        self.bgm.as_ref().map(|(id, _)| *id)
    }

    /// Starts SFX sub-sequence `sfx_id` from `SSAR[0]`.
    /// Returns `true` if found and started.
    pub fn play_sfx(&mut self, sfx_id: u16) -> bool {
        let (Some(ssar), Some(bytecode)) = (self.ssar.as_ref(), self.ssar_bytecode.as_ref()) else {
            return false;
        };
        let Some(entry) = ssar.entry(sfx_id) else {
            return false;
        };
        let bytecode = Arc::clone(bytecode);
        let Some((bank, warcs)) = self.load_bank_cached(entry.bank_id) else {
            return false;
        };
        if self.sfx.len() >= MAX_SFX_PLAYERS {
            self.sfx.remove(0);
        }
        let player = SeqPlayer::new(
            bytecode,
            entry.offset,
            entry.vol,
            bank,
            warcs,
            self.sample_rate,
        );
        self.sfx.push(SfxSlot { id: sfx_id, player });
        true
    }

    pub fn stop_sfx(&mut self, sfx_id: u16) {
        self.sfx.retain(|s| s.id != sfx_id);
    }

    pub fn stop_all_sfx(&mut self) {
        self.sfx.clear();
    }

    pub fn active_sfx(&self) -> usize {
        self.sfx.len()
    }

    pub fn is_sfx_playing(&self, sfx_id: u16) -> bool {
        self.sfx.iter().any(|s| s.id == sfx_id)
    }

    /// Overwrites `out` with interleaved stereo `f32` samples (`[L, R, L, R, ...]`).
    pub fn render_stereo(&mut self, out: &mut [f32], bgm_vol: f32, sfx_vol: f32, master_vol: f32) {
        out.fill(0.0);
        let bgm_scale = bgm_vol.clamp(0.0, 1.0);
        let sfx_scale = sfx_vol.clamp(0.0, 1.0);
        let master = master_vol.clamp(0.0, 1.0);

        if let Some((_, player)) = self.bgm.as_mut() {
            player.render_add_stereo(out, bgm_scale);
            if player.is_finished() {
                self.bgm = None;
            }
        }
        for slot in &mut self.sfx {
            slot.player.render_add_stereo(out, sfx_scale);
        }
        self.sfx.retain(|slot| !slot.player.is_finished());

        for s in out.iter_mut() {
            *s = (*s * master).clamp(-1.0, 1.0);
        }
    }

    /// Overwrites `out` with mono `f32` samples.
    pub fn render_mono(&mut self, out: &mut [f32], bgm_vol: f32, sfx_vol: f32, master_vol: f32) {
        out.fill(0.0);
        let bgm_scale = bgm_vol.clamp(0.0, 1.0);
        let sfx_scale = sfx_vol.clamp(0.0, 1.0);
        let master = master_vol.clamp(0.0, 1.0);

        if let Some((_, player)) = self.bgm.as_mut() {
            player.render_add_mono(out, bgm_scale);
            if player.is_finished() {
                self.bgm = None;
            }
        }
        for slot in &mut self.sfx {
            slot.player.render_add_mono(out, sfx_scale);
        }
        self.sfx.retain(|slot| !slot.player.is_finished());

        for s in out.iter_mut() {
            *s = (*s * master).clamp(-1.0, 1.0);
        }
    }
}
