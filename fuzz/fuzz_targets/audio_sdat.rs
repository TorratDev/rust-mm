//! SDAT, SBNK, SWAR, SSEQ, SSAR, and STRM parsers + sequencer render on arbitrary input.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rescue_audio::{Sbnk, Sdat, SoundEngine, Ssar, Sseq, Strm, Swar};

fuzz_target!(|data: &[u8]| {
    if let Ok(sdat) = Sdat::parse(data.to_vec()) {
        let mut eng = SoundEngine::new(sdat, 32_000);
        let _ = eng.play_bgm(0);
        let _ = eng.play_sfx(0);
        let mut buf = [0.0f32; 256];
        eng.render_mono(&mut buf, 1.0, 1.0, 1.0);
    }
    let _ = Sbnk::parse(data);
    let _ = Swar::parse(data);
    let _ = Sseq::parse(data);
    let _ = Ssar::parse(data);
    let _ = Strm::parse(data);
    for magic in [&b"SDAT"[..], b"SBNK", b"SWAR", b"SSEQ", b"SSAR", b"STRM"] {
        let d = [magic, data].concat();
        let _ = Sdat::parse(d.clone());
        let _ = Sbnk::parse(&d);
        let _ = Swar::parse(&d);
        let _ = Sseq::parse(&d);
        let _ = Ssar::parse(&d);
        let _ = Strm::parse(&d);
    }
});
