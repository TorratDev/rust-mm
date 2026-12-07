//! ROM-gated ground script parser and boot-script VM tests (#523, #528).
//!
//! Skipped unless `RESCUE_ROM` (or `rescue.toml`) points to a supported dump.

use rescue_formats::script::{
    BANK_ENTRY_COUNT, LOADER_ENTRY_COUNT, MAX_SCRIPT_COMMANDS, parse_bank_root, parse_bank_table,
    parse_loader_table, parse_script_commands, parse_script_commands_until_end, read_inline_bytes,
};
use rescue_formats::text::decode as decode_text;
use rescue_nds::binary::{binary_bytes, overlay_data, read_overlay_tables};
use rescue_nds::blz;
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;
use rescue_sim::rng::GlobalRng;
use rescue_sim::script::vars::{ComputedVars, ScriptVars};
use rescue_sim::script::vm::{ScriptEvent, ScriptId, ScriptLibrary, ScriptProgram, ScriptVm};

rescue_tests::rom_test! {
    /// Parses all 406 loader table entries and all 246 bank table entries from ARM9,
    /// plus every bank's overlay root/group/sector hierarchy and entry scripts.
    fn rom_scripts_parse_cleanly(rom) {
        let bytes = rom.read();
        let header = Header::parse(&bytes).expect("header parses");
        let fs = Filesystem::parse(&bytes, &header).expect("FNT/FAT parses");
        let arm9 = blz::decompress(binary_bytes(&bytes, &header.arm9).expect("arm9"))
            .expect("arm9 decompresses");
        let (arm9_overlays, _) = read_overlay_tables(&bytes, &header).expect("overlay tables");

        let loaders = parse_loader_table(&arm9, header.arm9.ram_addr).expect("loader table");
        assert_eq!(loaders.len(), LOADER_ENTRY_COUNT);
        for entry in &loaders {
            if entry.script_ptr >= header.arm9.ram_addr {
                let cmds = parse_script_commands(&arm9, header.arm9.ram_addr, entry.script_ptr, 4096)
                    .expect("loader script parses");
                assert!(!cmds.is_empty());
            }
        }

        let banks = parse_bank_table(&arm9, header.arm9.ram_addr).expect("bank table");
        assert_eq!(banks.len(), BANK_ENTRY_COUNT);
        for bank in &banks {
            if let Some(ov) = arm9_overlays.iter().find(|o| o.id == bank.overlay_id)
                && bank.root_ptr >= ov.ram_addr
            {
                let ov_bytes = overlay_data(&bytes, &fs, ov).expect("bank overlay decodes");
                let table = parse_bank_root(&ov_bytes, ov.ram_addr, bank.root_ptr)
                    .expect("bank root parses");
                for group in &table.groups {
                    for sec in group {
                        for &ptr in &sec.script_ptrs {
                            if ptr >= ov.ram_addr {
                                let cmds = parse_script_commands(&ov_bytes, ov.ram_addr, ptr, 4096)
                                    .expect("bank script parses");
                                assert!(!cmds.is_empty());
                            }
                        }
                    }
                }
            }
        }
    }
}

rescue_tests::rom_test! {
    /// Runs loader script `0xF` (boot scene) in `ScriptVm` and verifies it reaches its `0x1E`
    /// bank load event (#528).
    fn rom_boot_loader_script_reaches_bank_load(rom) {
        let bytes = rom.read();
        let header = Header::parse(&bytes).expect("header parses");
        let arm9 = blz::decompress(binary_bytes(&bytes, &header.arm9).expect("arm9"))
            .expect("arm9 decompresses");
        let loaders = parse_loader_table(&arm9, header.arm9.ram_addr).expect("loader table");

        let mut lib = ScriptLibrary::new();
        for (idx, entry) in loaders.iter().enumerate() {
            if entry.script_ptr >= header.arm9.ram_addr
                && let Ok(cmds) =
                    parse_script_commands_until_end(&arm9, header.arm9.ram_addr, entry.script_ptr, 512)
            {
                lib.insert(ScriptId::Loader(idx as u16), ScriptProgram::new(cmds));
            }
        }

        let mut vm = ScriptVm::new();
        let mut vars = ScriptVars::default();
        let mut computed = ComputedVars::default();
        let mut rng = GlobalRng::from_state(1);
        vm.start_loader(0xF);

        let mut saw_bank_load = false;
        for _ in 0..64 {
            let events = vm.step_frame(&lib, &mut vars, &mut computed, &mut rng, true, 0);
            if events
                .iter()
                .any(|e| matches!(e, ScriptEvent::BankLoaded { is_1e: true, .. }))
            {
                saw_bank_load = true;
                break;
            }
        }
        assert!(saw_bank_load, "loader script 0xF did not reach a 0x1E bank load");
    }
}

rescue_tests::rom_test! {
    /// Loads ARM9 loader scripts and ground-bank overlay scripts into `ScriptLibrary`
    /// with decoded inline strings (#722).
    fn rom_scripts_decode_inline_strings(rom) {
        use std::collections::BTreeMap;

        let bytes = rom.read();
        let header = Header::parse(&bytes).expect("header parses");
        let fs = Filesystem::parse(&bytes, &header).expect("FNT/FAT parses");
        let arm9 = blz::decompress(binary_bytes(&bytes, &header.arm9).expect("arm9"))
            .expect("arm9 decompresses");
        let (arm9_overlays, _) = read_overlay_tables(&bytes, &header).expect("overlay tables");

        let mut lib = ScriptLibrary::new();
        let mut inline_count = 0usize;

        let loaders = parse_loader_table(&arm9, header.arm9.ram_addr).expect("loader table");
        for (idx, entry) in loaders.iter().enumerate() {
            if entry.script_ptr >= header.arm9.ram_addr
                && let Ok(cmds) = parse_script_commands_until_end(
                    &arm9,
                    header.arm9.ram_addr,
                    entry.script_ptr,
                    MAX_SCRIPT_COMMANDS,
                )
            {
                let mut strings = BTreeMap::new();
                for (c_idx, cmd) in cmds.iter().enumerate() {
                    if matches!(cmd.opcode, 0x32..=0x3A | 0x3C..=0x3F | 0xD0..=0xD9)
                        && cmd.words[0] != 0
                        && let Ok(raw) = read_inline_bytes(&arm9, header.arm9.ram_addr, cmd, 0)
                        && !raw.is_empty()
                    {
                        assert!(!decode_text(raw).is_empty());
                        strings.insert(c_idx, String::from_utf8_lossy(raw).into_owned());
                        inline_count += 1;
                    }
                }
                lib.insert(ScriptId::Loader(idx as u16), ScriptProgram::with_strings(cmds, strings));
            }
        }

        let banks = parse_bank_table(&arm9, header.arm9.ram_addr).expect("bank table");
        for (bank_idx, bank) in banks.iter().enumerate() {
            if let Some(ov) = arm9_overlays.iter().find(|o| o.id == bank.overlay_id)
                && bank.root_ptr >= ov.ram_addr
            {
                let ov_bytes = overlay_data(&bytes, &fs, ov).expect("bank overlay decodes");
                let table = parse_bank_root(&ov_bytes, ov.ram_addr, bank.root_ptr)
                    .expect("bank root parses");
                for group in &table.groups {
                    for sec in group {
                        for (list_idx, &ptr) in sec.script_ptrs.iter().enumerate() {
                            if ptr >= ov.ram_addr
                                && let Ok(cmds) = parse_script_commands_until_end(
                                    &ov_bytes,
                                    ov.ram_addr,
                                    ptr,
                                    MAX_SCRIPT_COMMANDS,
                                )
                            {
                                let mut strings = BTreeMap::new();
                                for (c_idx, cmd) in cmds.iter().enumerate() {
                                    if matches!(cmd.opcode, 0x32..=0x3A | 0x3C..=0x3F | 0xD0..=0xD9)
                                        && cmd.words[0] != 0
                                        && let Ok(raw) = read_inline_bytes(&ov_bytes, ov.ram_addr, cmd, 0)
                                            .or_else(|_| read_inline_bytes(&arm9, header.arm9.ram_addr, cmd, 0))
                                        && !raw.is_empty()
                                    {
                                        assert!(!decode_text(raw).is_empty());
                                        strings.insert(c_idx, String::from_utf8_lossy(raw).into_owned());
                                        inline_count += 1;
                                    }
                                }
                                lib.insert(
                                    ScriptId::Bank {
                                        bank: bank_idx as u16,
                                        group: sec.group,
                                        sector: sec.sector,
                                        index: list_idx as u16,
                                    },
                                    ScriptProgram::with_strings(cmds, strings),
                                );
                            }
                        }
                    }
                }
            }
        }

        assert!(!lib.scripts.is_empty());
        assert!(inline_count > 0, "expected decoded inline strings");
    }
}
