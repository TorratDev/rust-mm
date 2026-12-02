//! The DS save importer on arbitrary bytes: it must return an error or report, never panic.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(save) = rescue_save::ds::read(data) {
        let _ = save.to_native();
    }
});
