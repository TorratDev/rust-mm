//! Native Nintendo DS SDAT sound archive parser, SSEQ sequencer, and synthesizer.
//!
//! Pure Rust with zero external runtime dependencies.

pub mod error;
pub mod player;
pub mod read;
pub mod sbnk;
pub mod sdat;
pub mod seq;
pub mod sseq;
pub mod swar;
pub mod synth;

pub use error::AudioError;
pub use player::{MAX_SFX_PLAYERS, SoundEngine};
pub use sbnk::{Instrument, NoteParam, Sbnk, SubInstrument};
pub use sdat::{BankInfo, FatEntry, PlayerInfo, Sdat, SeqArcInfo, SeqInfo, StrmInfo, WaveArcInfo};
pub use seq::SeqPlayer;
pub use sseq::{Ssar, SsarEntry, Sseq, Strm};
pub use swar::{DecodedWave, Swar, WaveType};
pub use synth::{DS_TICK_HZ, EnvStage, Synth, TrackAudioState};

#[cfg(test)]
mod tests {
    use super::*;

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn build_nitro_header(magic: [u8; 4], total_size: u32, blocks: u16) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&magic);
        push_u16(&mut b, 0xFEFF);
        push_u16(&mut b, 0x0100);
        push_u32(&mut b, total_size);
        push_u16(&mut b, 0x10);
        push_u16(&mut b, blocks);
        b
    }

    /// Builds a minimal SWAR with 1 PCM16 wave (440 Hz-like sine/square at 32000 Hz)
    /// and 1 IMA-ADPCM wave.
    fn build_synthetic_swar() -> Vec<u8> {
        let mut swav0 = vec![
            1, // PCM16
            1, // loops = true
        ];
        push_u16(&mut swav0, 32_000); // sample_rate
        push_u16(&mut swav0, 0); // time
        push_u16(&mut swav0, 0); // loop_start_words
        push_u32(&mut swav0, 16); // loop_len_words (32 samples)
        for i in 0..32 {
            let v: i16 = if i < 16 { 12_000 } else { -12_000 };
            swav0.extend_from_slice(&v.to_le_bytes());
        }

        let mut swav1 = vec![
            2, // IMA-ADPCM
            0, // loops = false
        ];
        push_u16(&mut swav1, 16_000);
        push_u16(&mut swav1, 0);
        push_u16(&mut swav1, 1); // loop_start_words = 1 (after 4-byte header)
        push_u32(&mut swav1, 2); // loop_len_words = 2
        // 4-byte ADPCM header + 8 bytes of nibbles (16 samples)
        swav1.extend_from_slice(&0i16.to_le_bytes());
        swav1.push(10); // init index
        swav1.push(0);
        swav1.extend_from_slice(&[0x73, 0x73, 0xF3, 0xF3, 0x73, 0x73, 0xF3, 0xF3]);

        let data_size = 0x30 + 8 + swav0.len() + swav1.len();
        let total = 0x10 + data_size;
        let mut out = build_nitro_header(*b"SWAR", total as u32, 1);
        out.extend_from_slice(b"DATA");
        push_u32(&mut out, data_size as u32);
        out.resize(0x38, 0);
        push_u32(&mut out, 2); // wave_count
        let off0 = 0x3C + 8;
        let off1 = off0 + swav0.len();
        push_u32(&mut out, off0 as u32);
        push_u32(&mut out, off1 as u32);
        out.extend_from_slice(&swav0);
        out.extend_from_slice(&swav1);
        out
    }

    fn push_note_param(out: &mut Vec<u8>, swav_id: u16, base_note: u8) {
        push_u16(out, swav_id);
        push_u16(out, 0); // swar_slot
        out.push(base_note);
        out.push(127); // attack
        out.push(100); // decay
        out.push(100); // sustain
        out.push(100); // release
        out.push(64); // pan
    }

    /// Builds an SBNK with 4 instruments: PCM, PSG pulse, Noise, and DrumSet.
    fn build_synthetic_sbnk() -> Vec<u8> {
        let table_start = 0x3C;
        let inst_count = 4usize;
        let payload_start = table_start + inst_count * 4;

        let mut payload = Vec::new();
        let p0_off = payload_start + payload.len();
        push_note_param(&mut payload, 0, 60);

        let p1_off = payload_start + payload.len();
        push_note_param(&mut payload, 3, 69); // duty 3 (50%)

        let p2_off = payload_start + payload.len();
        push_note_param(&mut payload, 0, 60);

        let p3_off = payload_start + payload.len();
        payload.push(60); // low
        payload.push(61); // high
        push_u16(&mut payload, 1); // PCM
        push_note_param(&mut payload, 1, 60);
        push_u16(&mut payload, 3); // Noise
        push_note_param(&mut payload, 0, 60);

        let total = payload_start + payload.len();
        let mut out = build_nitro_header(*b"SBNK", total as u32, 1);
        out.extend_from_slice(b"DATA");
        push_u32(&mut out, (total - 0x10) as u32);
        out.resize(0x38, 0);
        push_u32(&mut out, inst_count as u32);

        push_u32(&mut out, 1 | ((p0_off as u32) << 8));
        push_u32(&mut out, 2 | ((p1_off as u32) << 8));
        push_u32(&mut out, 3 | ((p2_off as u32) << 8));
        push_u32(&mut out, 16 | ((p3_off as u32) << 8));
        out.extend_from_slice(&payload);
        out
    }

    fn build_sseq(bytecode: &[u8]) -> Vec<u8> {
        let total = 0x1C + bytecode.len();
        let mut out = build_nitro_header(*b"SSEQ", total as u32, 1);
        out.extend_from_slice(b"DATA");
        push_u32(&mut out, (total - 0x10) as u32);
        push_u32(&mut out, 0x1C);
        out.extend_from_slice(bytecode);
        out
    }

    fn build_ssar(bytecode: &[u8]) -> Vec<u8> {
        let data_off = 0x20 + 12;
        let total = data_off + bytecode.len();
        let mut out = build_nitro_header(*b"SSAR", total as u32, 1);
        out.extend_from_slice(b"DATA");
        push_u32(&mut out, (total - 0x10) as u32);
        push_u32(&mut out, data_off as u32);
        push_u32(&mut out, 1); // count
        push_u32(&mut out, 0); // offset 0
        push_u16(&mut out, 0); // bank 0
        out.extend_from_slice(&[127, 64, 64, 0]);
        out.extend_from_slice(bytecode);
        out
    }

    /// Packages 1 SSEQ, 1 SSAR, 1 SBNK, 1 SWAR into a valid SDAT.
    fn build_synthetic_sdat(sseq_bc: &[u8], ssar_bc: &[u8]) -> Vec<u8> {
        let sseq = build_sseq(sseq_bc);
        let ssar = build_ssar(ssar_bc);
        let sbnk = build_synthetic_sbnk();
        let swar = build_synthetic_swar();

        // Build INFO block
        let mut info = Vec::new();
        info.extend_from_slice(b"INFO");
        push_u32(&mut info, 0); // patched later
        let rec_tbl_pos = info.len();
        info.resize(rec_tbl_pos + 32, 0);

        // SEQ table (1 entry)
        let seq_tbl = info.len();
        push_u32(&mut info, 1);
        let seq_entry_off = seq_tbl + 8;
        push_u32(&mut info, seq_entry_off as u32);
        push_u16(&mut info, 0); // file_id 0
        push_u16(&mut info, 0); // unk
        push_u16(&mut info, 0); // bank 0
        info.extend_from_slice(&[127, 64, 64, 0, 0, 0]);

        // SEQARC table (1 entry)
        let ssar_tbl = info.len();
        push_u32(&mut info, 1);
        let ssar_entry_off = ssar_tbl + 8;
        push_u32(&mut info, ssar_entry_off as u32);
        push_u16(&mut info, 1); // file_id 1
        push_u16(&mut info, 0);

        // BANK table (1 entry)
        let bank_tbl = info.len();
        push_u32(&mut info, 1);
        let bank_entry_off = bank_tbl + 8;
        push_u32(&mut info, bank_entry_off as u32);
        push_u16(&mut info, 2); // file_id 2
        push_u16(&mut info, 0);
        push_u16(&mut info, 0); // wave_arc[0] = 0
        push_u16(&mut info, 0xFFFF);
        push_u16(&mut info, 0xFFFF);
        push_u16(&mut info, 0xFFFF);

        // WAVEARC table (1 entry)
        let wa_tbl = info.len();
        push_u32(&mut info, 1);
        let wa_entry_off = wa_tbl + 8;
        push_u32(&mut info, wa_entry_off as u32);
        push_u16(&mut info, 3); // file_id 3
        push_u16(&mut info, 0);

        let info_sz = info.len() as u32;
        info[4..8].copy_from_slice(&info_sz.to_le_bytes());
        info[rec_tbl_pos..rec_tbl_pos + 4].copy_from_slice(&(seq_tbl as u32).to_le_bytes());
        info[rec_tbl_pos + 4..rec_tbl_pos + 8].copy_from_slice(&(ssar_tbl as u32).to_le_bytes());
        info[rec_tbl_pos + 8..rec_tbl_pos + 12].copy_from_slice(&(bank_tbl as u32).to_le_bytes());
        info[rec_tbl_pos + 12..rec_tbl_pos + 16].copy_from_slice(&(wa_tbl as u32).to_le_bytes());

        let info_off = 0x40usize;
        let fat_off = info_off + info.len();
        let fat_sz = 12 + 4 * 16;
        let file_off = fat_off + fat_sz;

        let f0 = file_off + 8;
        let f1 = f0 + sseq.len();
        let f2 = f1 + ssar.len();
        let f3 = f2 + sbnk.len();
        let total_sz = f3 + swar.len();

        let mut fat = Vec::new();
        fat.extend_from_slice(b"FAT ");
        push_u32(&mut fat, fat_sz as u32);
        push_u32(&mut fat, 4);
        for (o, s) in [
            (f0, sseq.len()),
            (f1, ssar.len()),
            (f2, sbnk.len()),
            (f3, swar.len()),
        ] {
            push_u32(&mut fat, o as u32);
            push_u32(&mut fat, s as u32);
            push_u32(&mut fat, 0);
            push_u32(&mut fat, 0);
        }

        let mut sdat = build_nitro_header(*b"SDAT", total_sz as u32, 3);
        push_u32(&mut sdat, 0); // symb_off
        push_u32(&mut sdat, 0); // symb_sz
        push_u32(&mut sdat, info_off as u32);
        push_u32(&mut sdat, info_sz);
        push_u32(&mut sdat, fat_off as u32);
        push_u32(&mut sdat, fat_sz as u32);
        push_u32(&mut sdat, file_off as u32);
        push_u32(&mut sdat, (total_sz - file_off) as u32);
        sdat.resize(info_off, 0);
        sdat.extend_from_slice(&info);
        sdat.extend_from_slice(&fat);
        sdat.extend_from_slice(b"FILE");
        push_u32(&mut sdat, (total_sz - file_off) as u32);
        sdat.extend_from_slice(&sseq);
        sdat.extend_from_slice(&ssar);
        sdat.extend_from_slice(&sbnk);
        sdat.extend_from_slice(&swar);
        sdat
    }

    #[test]
    fn synthetic_sdat_parses_and_renders_deterministically() {
        // SSEQ: set tempo 120, prog 0 (PCM), play note 60 vel 100 dur 24, wait 24,
        // prog 1 (PSG), play note 69 vel 100 dur 24, wait 24, end.
        let sseq_bc = [
            0xE1, 120, 0, // tempo 120
            0x81, 0, // prog 0
            60, 100, 24, // note 60
            0x80, 24, // rest 24
            0x81, 1, // prog 1 (PSG)
            69, 100, 24, // note 69
            0x80, 24,   // rest 24
            0xFF, // end
        ];
        // SSAR: prog 2 (Noise), note 60 vel 120 dur 16, wait 16, end
        let ssar_bc = [0x81, 2, 60, 120, 16, 0x80, 16, 0xFF];

        let raw = build_synthetic_sdat(&sseq_bc, &ssar_bc);
        let sdat = Sdat::parse(raw.clone()).expect("valid synthetic SDAT");
        assert_eq!(sdat.seq_non_null_count(), 1);
        assert_eq!(sdat.seq_arc_count(), 1);
        assert_eq!(sdat.bank_non_null_count(), 1);
        assert_eq!(sdat.wave_arc_non_null_count(), 1);
        assert_eq!(sdat.strm_count(), 0);

        let mut eng1 = SoundEngine::new(sdat.clone(), 32_000);
        let mut eng2 = SoundEngine::new(sdat, 32_000);
        assert!(eng1.play_bgm(0));
        assert!(eng1.play_sfx(0));
        assert!(eng2.play_bgm(0));
        assert!(eng2.play_sfx(0));

        let mut buf1 = vec![0.0f32; 8000];
        let mut buf2 = vec![0.0f32; 8000];
        eng1.render_stereo(&mut buf1, 1.0, 1.0, 1.0);
        eng2.render_stereo(&mut buf2, 1.0, 1.0, 1.0);

        assert_eq!(buf1, buf2, "audio rendering must be deterministic");
        let peak = buf1.iter().fold(0.0f32, |a, &v| a.max(v.abs()));
        assert!(peak > 0.01, "expected audible signal, peak={peak}");
        assert!(
            buf1.iter()
                .all(|v| v.is_finite() && (-1.0..=1.0).contains(v))
        );
    }

    #[test]
    fn sseq_loops_calls_and_variables_work() {
        // Variable 0 = 1, cmp_eq var 0 == 1, cond prefix play note, loop 2x, call sub, end.
        let sseq_bc = [
            0xB0, 0, 1, 0, // var[0] = 1
            0xB8, 0, 1, 0, // cmp_eq var[0] == 1
            0xA2, 60, 100, 8, // if true: note 60
            0xD4, 2, // loop_start 2
            64, 100, 4, // note 64
            0x80, 4,    // rest 4
            0xFC, // loop_end
            0xFF, // end
        ];
        let raw = build_synthetic_sdat(&sseq_bc, &[0xFF]);
        let sdat = Sdat::parse(raw).unwrap();
        let mut eng = SoundEngine::new(sdat, 32_000);
        assert!(eng.play_bgm(0));
        let mut mono = vec![0.0f32; 4000];
        eng.render_mono(&mut mono, 1.0, 1.0, 1.0);
        let peak = mono.iter().fold(0.0f32, |a, &v| a.max(v.abs()));
        assert!(peak > 0.01);
    }

    #[test]
    fn strm_parses_and_decodes_pcm16() {
        let mut raw = build_nitro_header(*b"STRM", 0x58, 2);
        raw.extend_from_slice(b"HEAD");
        push_u32(&mut raw, 0x40);
        raw.push(1); // PCM16
        raw.push(0); // no loop
        raw.push(1); // mono
        raw.push(0);
        push_u16(&mut raw, 32_000); // sample_rate
        push_u16(&mut raw, 0);
        push_u32(&mut raw, 0); // loop_offset
        push_u32(&mut raw, 4); // sample_count
        push_u32(&mut raw, 0x50); // data_off
        push_u32(&mut raw, 1); // block_count
        push_u32(&mut raw, 8); // block_len
        push_u32(&mut raw, 4); // block_samples
        push_u32(&mut raw, 8); // last_block_len
        push_u32(&mut raw, 4); // last_block_samples
        raw.resize(0x50, 0);
        for s in [1000i16, -1000, 2000, -2000] {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        let strm = Strm::parse(&raw).unwrap();
        let decoded = strm.decode().unwrap();
        assert_eq!(decoded, vec![1000, -1000, 2000, -2000]);
    }

    #[test]
    fn malformed_inputs_return_err_without_panicking() {
        assert!(Sdat::parse(Vec::new()).is_err());
        assert!(Sdat::parse(b"SDAT\x00\x00".to_vec()).is_err());
        assert!(Swar::parse(b"SWAR").is_err());
        assert!(Sbnk::parse(b"SBNK").is_err());
        assert!(Sseq::parse(b"SSEQ").is_err());
        assert!(Ssar::parse(b"SSAR").is_err());
        assert!(Strm::parse(b"STRM").is_err());
    }
}
