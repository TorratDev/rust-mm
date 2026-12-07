//! Loads Blue Rescue Team's ARM9 loader scripts and ground-bank overlay scripts into
//! [`ScriptLibrary`] (`docs/re/scripts.md`, `docs/formats/scripts.md`).

use std::collections::BTreeMap;

use rescue_formats::script::{
    MAX_SCRIPT_COMMANDS, ScriptCommand, SectorActor, SectorEvent, SectorObject, parse_bank_root,
    parse_bank_table, parse_loader_table, parse_script_commands_until_end, read_inline_bytes,
};
use rescue_nds::binary::{binary_bytes, overlay_data, read_overlay_tables};
use rescue_nds::blz;
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;
use rescue_sim::script::vm::{ScriptId, ScriptLibrary, ScriptProgram};

use crate::text::GameText;

/// Parsed placement lists (actors, objects, events) for one `(bank, group, sector)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SectorPlacement {
    pub actors: Vec<SectorActor>,
    pub objects: Vec<SectorObject>,
    pub events: Vec<SectorEvent>,
}

/// Library of sector placement lists keyed by `(bank, group, sector)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundPlacementLibrary {
    pub sectors: BTreeMap<(u16, u16, u8), SectorPlacement>,
}

impl GroundPlacementLibrary {
    #[must_use]
    pub fn get(&self, bank: u16, group: u16, sector: u8) -> Option<&SectorPlacement> {
        self.sectors.get(&(bank, group, sector))
    }

    pub fn insert(&mut self, bank: u16, group: u16, sector: u8, placement: SectorPlacement) {
        self.sectors.insert((bank, group, sector), placement);
    }
}

/// Loaded ground-mode script library, sector placements, and summary counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadedScripts {
    pub library: ScriptLibrary,
    pub placements: GroundPlacementLibrary,
    pub loader_count: usize,
    pub bank_script_count: usize,
    pub bank_overlay_count: usize,
    pub inline_string_count: usize,
}

/// Maps an `apps/game` language code (`e`, `g`, `f`, `i`, `s`) to Blue's script
/// inline-string language index (`0..=4`, matching `GetLanguage()` order).
#[must_use]
pub fn language_index(lang: &str) -> usize {
    match lang {
        "e" => 0,
        "g" => 1,
        "f" => 2,
        "i" => 3,
        "s" => 4,
        _ => 0,
    }
}

/// Decompresses ARM9 and parses all 406 loader scripts and 246 ground-bank entries
/// (overlays 10–144) from `rom` into a [`ScriptLibrary`].
pub fn load_rom_scripts(rom: &[u8], lang: &str) -> Result<LoadedScripts, String> {
    let header = Header::parse(rom).map_err(|e| e.to_string())?;
    let fs = Filesystem::parse(rom, &header).map_err(|e| e.to_string())?;
    let arm9_compressed = binary_bytes(rom, &header.arm9).map_err(|e| e.to_string())?;
    let arm9 = blz::decompress(arm9_compressed).map_err(|e| e.to_string())?;
    let (arm9_overlays, _) = read_overlay_tables(rom, &header).map_err(|e| e.to_string())?;

    let lang_idx = language_index(lang);
    load_scripts_from_images(&arm9, header.arm9.ram_addr, lang_idx, |ov_id| {
        let Some(ov) = arm9_overlays.iter().find(|o| o.id == ov_id) else {
            return Ok(None);
        };
        let bytes = overlay_data(rom, &fs, ov).map_err(|e| e.to_string())?;
        Ok(Some((ov.ram_addr, bytes)))
    })
}

/// Parses loader and bank scripts from an already-decompressed ARM9 image and an
/// on-demand overlay loader `load_overlay(overlay_id) -> Result<Option<(ram_addr, bytes)>, String>`.
pub fn load_scripts_from_images<F>(
    arm9: &[u8],
    arm9_ram_addr: u32,
    lang_index: usize,
    mut load_overlay: F,
) -> Result<LoadedScripts, String>
where
    F: FnMut(u32) -> Result<Option<(u32, Vec<u8>)>, String>,
{
    let mut out = LoadedScripts::default();

    let loaders = parse_loader_table(arm9, arm9_ram_addr).map_err(|e| e.to_string())?;
    for (idx, entry) in loaders.iter().enumerate() {
        if entry.script_ptr < arm9_ram_addr {
            continue;
        }
        let Ok(cmds) = parse_script_commands_until_end(
            arm9,
            arm9_ram_addr,
            entry.script_ptr,
            MAX_SCRIPT_COMMANDS,
        ) else {
            continue;
        };
        let strings = extract_inline_strings(&cmds, arm9, arm9_ram_addr, None, lang_index);
        out.inline_string_count += strings.len();
        out.library.insert(
            ScriptId::Loader(u16::try_from(idx).unwrap_or(u16::MAX)),
            ScriptProgram::with_strings(cmds, strings),
        );
        out.loader_count += 1;
    }

    let banks = parse_bank_table(arm9, arm9_ram_addr).map_err(|e| e.to_string())?;
    let mut overlay_cache: BTreeMap<u32, Option<(u32, Vec<u8>)>> = BTreeMap::new();

    for (bank_idx, bank) in banks.iter().enumerate() {
        if bank.root_ptr == 0 {
            continue;
        }
        if let std::collections::btree_map::Entry::Vacant(e) = overlay_cache.entry(bank.overlay_id)
        {
            let loaded = load_overlay(bank.overlay_id)?;
            e.insert(loaded);
        }
        let Some((ov_ram_addr, ov_bytes)) =
            overlay_cache.get(&bank.overlay_id).and_then(Option::as_ref)
        else {
            continue;
        };
        let ov_ram = *ov_ram_addr;
        if bank.root_ptr < ov_ram {
            continue;
        }
        let table = parse_bank_root(ov_bytes, ov_ram, bank.root_ptr).map_err(|e| e.to_string())?;
        let bank_u16 = u16::try_from(bank_idx).unwrap_or(u16::MAX);
        for group in &table.groups {
            for sec in group {
                if !sec.actors.is_empty() || !sec.objects.is_empty() || !sec.events.is_empty() {
                    out.placements.insert(
                        bank_u16,
                        sec.group,
                        sec.sector,
                        SectorPlacement {
                            actors: sec.actors.clone(),
                            objects: sec.objects.clone(),
                            events: sec.events.clone(),
                        },
                    );
                }
                for (list_idx, &script_ptr) in sec.script_ptrs.iter().enumerate() {
                    if script_ptr < ov_ram {
                        continue;
                    }
                    let Ok(cmds) = parse_script_commands_until_end(
                        ov_bytes,
                        ov_ram,
                        script_ptr,
                        MAX_SCRIPT_COMMANDS,
                    ) else {
                        continue;
                    };
                    let strings = extract_inline_strings(
                        &cmds,
                        ov_bytes,
                        ov_ram,
                        Some((arm9, arm9_ram_addr)),
                        lang_index,
                    );
                    out.inline_string_count += strings.len();
                    out.library.insert(
                        ScriptId::Bank {
                            bank: bank_u16,
                            group: sec.group,
                            sector: sec.sector,
                            index: u16::try_from(list_idx).unwrap_or(u16::MAX),
                        },
                        ScriptProgram::with_strings(cmds, strings),
                    );
                    out.bank_script_count += 1;
                }
            }
        }
    }

    out.bank_overlay_count = overlay_cache.values().filter(|v| v.is_some()).count();
    Ok(out)
}

fn has_inline_string(opcode: u8) -> bool {
    matches!(opcode, 0x32..=0x3A | 0x3C..=0x3F | 0xD0..=0xD9)
}

fn extract_inline_strings(
    cmds: &[ScriptCommand],
    primary: &[u8],
    primary_ram_addr: u32,
    fallback: Option<(&[u8], u32)>,
    lang_index: usize,
) -> BTreeMap<usize, String> {
    let mut strings = BTreeMap::new();
    for (idx, cmd) in cmds.iter().enumerate() {
        if !has_inline_string(cmd.opcode) || cmd.words[0] == 0 {
            continue;
        }
        let raw = read_inline_bytes(primary, primary_ram_addr, cmd, lang_index).or_else(|err| {
            if let Some((fb_mem, fb_ram)) = fallback {
                read_inline_bytes(fb_mem, fb_ram, cmd, lang_index)
            } else {
                Err(err)
            }
        });
        if let Ok(bytes) = raw
            && !bytes.is_empty()
        {
            strings.insert(idx, GameText::decode_script_bytes(bytes));
        }
    }
    strings
}

#[cfg(test)]
mod tests {
    use super::*;
    use rescue_formats::script::{
        BANK_ENTRY_COUNT, BANK_ENTRY_LEN, BANK_TABLE_ADDR, LOADER_ENTRY_COUNT, LOADER_ENTRY_LEN,
        LOADER_TABLE_ADDR,
    };
    use rescue_sim::rng::GlobalRng;
    use rescue_sim::script::vars::{ComputedVars, ScriptVars};
    use rescue_sim::script::vm::{ScriptEvent, ScriptVm};

    use crate::text::TextVars;

    fn push_cmd(buf: &mut Vec<u8>, op: u8, arg: u8, param: i16, a: i32, b: i32, words: [u32; 3]) {
        buf.push(op);
        buf.push(arg);
        buf.extend_from_slice(&param.to_le_bytes());
        buf.extend_from_slice(&a.to_le_bytes());
        buf.extend_from_slice(&b.to_le_bytes());
        for w in words {
            buf.extend_from_slice(&w.to_le_bytes());
        }
    }

    fn build_synthetic_arm9_and_overlay() -> (u32, Vec<u8>, u32, Vec<u8>) {
        // ARM9 region covering both LOADER_TABLE_ADDR (0x020DA5D4) and BANK_TABLE_ADDR (0x020DB8E0).
        let arm9_ram = 0x020D_A500u32;
        let mut arm9 = vec![0u8; 0x4000];
        let loader_off = (LOADER_TABLE_ADDR - arm9_ram) as usize;
        let bank_off = (BANK_TABLE_ADDR - arm9_ram) as usize;

        // Loader 0 script at +0x3000:
        // - 0x37 dialogue: "$m0 of $t!" (lang 0) / "$m0 aus $t!" (lang 1)
        // - 0xEF end
        let loader_script_off = 0x3000usize;
        let loader_str_off = 0x3200usize;
        let en = b"Hello $m0~27s $t!\0";
        let de = b"Hallo $m0 von $t!\0";
        arm9[loader_str_off..loader_str_off + en.len()].copy_from_slice(en);
        arm9[loader_str_off + en.len()..loader_str_off + en.len() + de.len()].copy_from_slice(de);

        let mut loader_cmds = Vec::new();
        push_cmd(
            &mut loader_cmds,
            0x37,
            0,
            -1,
            0,
            0,
            [arm9_ram + loader_str_off as u32, en.len() as u32, 0],
        );
        push_cmd(&mut loader_cmds, 0xEF, 0, 0, 0, 0, [0; 3]);
        arm9[loader_script_off..loader_script_off + loader_cmds.len()]
            .copy_from_slice(&loader_cmds);

        // Loader entry 0 points to loader_script_off; remaining 405 entries stay 0.
        let l0 = loader_off;
        arm9[l0..l0 + 4].copy_from_slice(&(arm9_ram + loader_script_off as u32).to_le_bytes());
        arm9[l0 + 4..l0 + 6].copy_from_slice(&1u16.to_le_bytes());
        arm9[l0 + 6..l0 + 8].copy_from_slice(&2u16.to_le_bytes());

        // ARM9 fallback string at +0x3400 for bank script to reference.
        let arm9_fb_str_off = 0x3400usize;
        arm9[arm9_fb_str_off..arm9_fb_str_off + 11].copy_from_slice(b"Found $i0!\0");

        // Bank entries 0 and 1 both reference overlay 10 (tests caching).
        let ov_ram = 0x0215_D720u32;
        for b_idx in 0..2 {
            let bo = bank_off + b_idx * BANK_ENTRY_LEN;
            arm9[bo..bo + 4].copy_from_slice(&10u32.to_le_bytes());
            arm9[bo + 4..bo + 8].copy_from_slice(&ov_ram.to_le_bytes());
        }
        assert!(loader_off + LOADER_ENTRY_COUNT * LOADER_ENTRY_LEN <= bank_off);
        assert!(bank_off + BANK_ENTRY_COUNT * BANK_ENTRY_LEN <= loader_script_off);

        // Build synthetic overlay 10.
        let mut ov = vec![0u8; 0x400];
        // Root at +0x00: 1 group at ov_ram + 0x10
        ov[0x00..0x04].copy_from_slice(&1u32.to_le_bytes());
        ov[0x04..0x08].copy_from_slice(&(ov_ram + 0x10).to_le_bytes());
        // Group 0 at +0x10: 1 sector at ov_ram + 0x20
        ov[0x10..0x14].copy_from_slice(&1u32.to_le_bytes());
        ov[0x14..0x18].copy_from_slice(&(ov_ram + 0x20).to_le_bytes());
        // Sector 0 at +0x20..+0x48: count = 1 at +0x40, list_ptr = ov_ram + 0x60 at +0x44
        ov[0x40..0x44].copy_from_slice(&1u32.to_le_bytes());
        ov[0x44..0x48].copy_from_slice(&(ov_ram + 0x60).to_le_bytes());
        // List[0] at +0x60 -> element at ov_ram + 0x70
        ov[0x60..0x64].copy_from_slice(&(ov_ram + 0x70).to_le_bytes());
        // Element at +0x70: script_ptr at +0x78 = ov_ram + 0x100
        let bank_script_off = 0x100usize;
        ov[0x78..0x7C].copy_from_slice(&(ov_ram + bank_script_off as u32).to_le_bytes());

        // Bank script at +0x100:
        // - 0xD2 choice prompt (overlay string: "Caf\xE9")
        // - 0xD9 option 0 (ARM9 fallback string: "Found $i0!")
        // - 0xEF end
        let ov_str_off = 0x200usize;
        ov[ov_str_off..ov_str_off + 5].copy_from_slice(b"Caf\xE9\0");

        let mut bank_cmds = Vec::new();
        push_cmd(
            &mut bank_cmds,
            0xD2,
            0,
            -1,
            0,
            0,
            [ov_ram + ov_str_off as u32, 0, 0],
        );
        push_cmd(
            &mut bank_cmds,
            0xD9,
            0,
            0,
            1,
            0,
            [arm9_ram + arm9_fb_str_off as u32, 0, 0],
        );
        push_cmd(&mut bank_cmds, 0xEF, 0, 0, 0, 0, [0; 3]);
        ov[bank_script_off..bank_script_off + bank_cmds.len()].copy_from_slice(&bank_cmds);

        (arm9_ram, arm9, ov_ram, ov)
    }

    #[test]
    fn loads_loader_and_bank_scripts_with_caching_and_lang_strings() {
        let (arm9_ram, arm9, ov_ram, ov) = build_synthetic_arm9_and_overlay();

        let mut overlay_loads = 0usize;
        let loaded_en = load_scripts_from_images(&arm9, arm9_ram, language_index("e"), |ov_id| {
            overlay_loads += 1;
            assert_eq!(ov_id, 10);
            Ok(Some((ov_ram, ov.clone())))
        })
        .unwrap();

        assert_eq!(overlay_loads, 1, "shared overlay 10 should be cached");
        assert_eq!(loaded_en.loader_count, 1);
        assert_eq!(loaded_en.bank_script_count, 2);
        assert_eq!(loaded_en.bank_overlay_count, 1);
        assert_eq!(loaded_en.inline_string_count, 5);

        let loader0 = loaded_en.library.get(&ScriptId::Loader(0)).unwrap();
        assert_eq!(loader0.text_at(0), "Hello $m0's $t!");

        let bank0 = loaded_en
            .library
            .get(&ScriptId::Bank {
                bank: 0,
                group: 0,
                sector: 0,
                index: 0,
            })
            .unwrap();
        assert_eq!(bank0.text_at(0), "Café");
        assert_eq!(bank0.text_at(1), "Found $i0!");

        // German language index selects the second inline string on Loader(0).
        let loaded_de = load_scripts_from_images(&arm9, arm9_ram, language_index("g"), |_| {
            Ok(Some((ov_ram, ov.clone())))
        })
        .unwrap();
        assert_eq!(
            loaded_de
                .library
                .get(&ScriptId::Loader(0))
                .unwrap()
                .text_at(0),
            "Hallo $m0 von $t!"
        );
    }

    #[test]
    fn script_vm_steps_loaded_scripts_and_expands_text_vars() {
        let (arm9_ram, arm9, ov_ram, ov) = build_synthetic_arm9_and_overlay();
        let loaded = load_scripts_from_images(&arm9, arm9_ram, language_index("e"), |_| {
            Ok(Some((ov_ram, ov.clone())))
        })
        .unwrap();

        let mut text_vars = TextVars::with_party("Pikachu", "Charmander", Some("Rescuers"));
        text_vars.set_item(0, "Apple");

        let mut vm = ScriptVm::new();
        let mut vars = ScriptVars::default();
        let mut computed = ComputedVars::default();
        let mut rng = GlobalRng::from_state(1);

        vm.start_loader(0);
        let events = vm.step_frame(
            &loaded.library,
            &mut vars,
            &mut computed,
            &mut rng,
            false,
            0,
        );
        let dialogue = events.iter().find_map(|e| match e {
            ScriptEvent::DialogueOpened { text, .. } => Some(text.clone()),
            _ => None,
        });
        assert_eq!(
            text_vars.expand(&dialogue.expect("dialogue opened")),
            "Hello Pikachu's Rescuers!"
        );

        // Also step the bank choice script and verify ARM9 fallback option string expands.
        vm.start_main(
            ScriptId::Bank {
                bank: 0,
                group: 0,
                sector: 0,
                index: 0,
            },
            0,
            0,
        );
        let events = vm.step_frame(
            &loaded.library,
            &mut vars,
            &mut computed,
            &mut rng,
            false,
            0,
        );
        let choice = events.iter().find_map(|e| match e {
            ScriptEvent::ChoiceOpened { prompt, options } => {
                Some((prompt.clone(), options.clone()))
            }
            _ => None,
        });
        let (prompt, options) = choice.expect("choice opened");
        assert_eq!(prompt, "Café");
        assert_eq!(text_vars.expand(&options[0]), "Found Apple!");
    }
}
