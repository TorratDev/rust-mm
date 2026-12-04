//! ROM-gated SDAT audio archive parsing and synthesis verification (#66).
//!
//! Skipped unless `RESCUE_ROM` (or `rescue.toml`) points to a supported dump.

use rescue_audio::{Sdat, SoundEngine};
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;

rescue_tests::rom_test! {
    /// Parses `sound.sbin` from the configured ROM, validates every SSEQ/SBNK/SWAR/SSAR
    /// entry, and renders key BGM and SFX tracks to confirm finite, non-silent audio.
    fn rom_sdat_parses_and_renders(rom) {
        let bytes = rom.read();
        let header = Header::parse(&bytes).expect("ROM header parses");
        let fs = Filesystem::parse(&bytes, &header).expect("FNT/FAT parses");
        let file = fs.get("sound.sbin").expect("sound.sbin present in ROM");
        let sdat_bytes = fs.data(&bytes, file.id).expect("sound.sbin bytes readable").to_vec();

        let sdat = Sdat::parse(sdat_bytes).expect("SDAT parses");
        assert_eq!(sdat.seq_non_null_count(), 98);
        assert_eq!(sdat.seq_arc_count(), 1);
        assert_eq!(sdat.bank_non_null_count(), 83);
        assert_eq!(sdat.wave_arc_non_null_count(), 4);
        assert_eq!(sdat.strm_count(), 0);

        // Verify every SEQ parses.
        let mut parsed_seqs = 0usize;
        for id in 0..sdat.seq_count() as u16 {
            if sdat.seq_info(id).is_some() {
                sdat.load_sseq(id).unwrap_or_else(|e| panic!("SEQ {id} failed: {e}"));
                parsed_seqs += 1;
            }
        }
        assert_eq!(parsed_seqs, 98);

        // Verify every BANK parses.
        let mut parsed_banks = 0usize;
        for id in 0..sdat.bank_count() as u16 {
            if sdat.bank_info(id).is_some() {
                sdat.load_bank(id).unwrap_or_else(|e| panic!("BANK {id} failed: {e}"));
                parsed_banks += 1;
            }
        }
        assert_eq!(parsed_banks, 83);

        // Verify every WAVEARC decodes (234 total waves).
        let mut total_waves = 0usize;
        for id in 0..sdat.wave_arc_count() as u16 {
            if sdat.wave_arc_info(id).is_some() {
                let swar = sdat.load_wave_arc(id).unwrap_or_else(|e| panic!("SWAR {id} failed: {e}"));
                total_waves += swar.len();
            }
        }
        assert_eq!(total_waves, 234);

        // Verify SSAR[0] parses.
        let ssar = sdat.load_ssar(0).expect("SSAR[0] parses");
        assert_eq!(ssar.len(), 940);

        // Render key BGM tracks and SFX for 1 second (32,000 samples) each.
        for seq_id in [1u16, 7, 13, 40] {
            let mut engine = SoundEngine::new(sdat.clone(), 32_000);
            assert!(engine.play_bgm(seq_id), "play_bgm({seq_id}) should start");
            let mut buf = vec![0.0f32; 32_000];
            engine.render_mono(&mut buf, 1.0, 1.0, 1.0);
            let peak = buf.iter().fold(0.0f32, |a, &v| a.max(v.abs()));
            assert!(peak > 0.01, "BGM {seq_id} rendered silently (peak={peak})");
            assert!(
                buf.iter().all(|v| v.is_finite() && (-1.0..=1.0).contains(v)),
                "BGM {seq_id} produced out-of-range or non-finite samples"
            );
        }

        for sfx_id in [301u16, 302, 303] {
            let mut engine = SoundEngine::new(sdat.clone(), 32_000);
            assert!(engine.play_sfx(sfx_id), "play_sfx({sfx_id}) should start");
            let mut buf = vec![0.0f32; 32_000];
            engine.render_mono(&mut buf, 1.0, 1.0, 1.0);
            let peak = buf.iter().fold(0.0f32, |a, &v| a.max(v.abs()));
            assert!(peak > 0.01, "SFX {sfx_id} rendered silently (peak={peak})");
            assert!(
                buf.iter().all(|v| v.is_finite() && (-1.0..=1.0).contains(v)),
                "SFX {sfx_id} produced out-of-range or non-finite samples"
            );
        }
    }
}
