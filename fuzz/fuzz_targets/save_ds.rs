//! The DS save importer on arbitrary bytes: it must return an error or report, never panic.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(save) = rescue_save::ds::read(data)
        && let Ok(report) = save.to_native()
    {
        let encoded = rescue_save::write_run(&report.state);
        let _ = rescue_save::load(&encoded);
    }
});
