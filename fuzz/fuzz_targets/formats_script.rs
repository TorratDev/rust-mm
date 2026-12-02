//! Ground script tables, bank hierarchies and command records on arbitrary input.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rescue_formats::script::{
    parse_bank_root, parse_bank_table_at, parse_command, parse_loader_table_at,
    parse_script_commands,
};

fuzz_target!(|data: &[u8]| {
    let _ = parse_command(data);
    let _ = parse_loader_table_at(data, 0, 4);
    let _ = parse_bank_table_at(data, 0, 4);
    let _ = parse_bank_root(data, 0x0215_D720, 0x0215_D720);
    let _ = parse_script_commands(data, 0x0200_0000, 0x0200_0000, 64);
});
