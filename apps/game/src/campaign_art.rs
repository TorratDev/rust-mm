//! ROM asset loading for Campaign mode (`apps/game`):
//! - `RomQuizData`: parses the 55+1 personality quiz questions, 12-byte answer entries,
//!   stride-13 nature effects, categories, starters, and partner candidates from ARM9.
//! - `CampaignArt`: caches `ground.sbin` map layers, `monster.sbin` sprites (`axXXX`) and
//!   portraits (`kaoXXX`), and `titlemenu.sbin` quiz backdrops.

use std::collections::BTreeMap;

use rescue_data::moves::parse_moves;
use rescue_data::species::{parse_level_data, parse_species};
use rescue_formats::archive::Archive;
use rescue_formats::graphics::Palette;
use rescue_formats::ground;
use rescue_formats::portrait::{self, Portrait};
use rescue_nds::binary::binary_bytes;
use rescue_nds::blz;
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;
use rescue_render::bg::{BgLayer, Frame, ground_layer};
use rescue_sim::state::MoveSlot;

use crate::campaign::GroundMap;
use crate::dungeon::MonsterArt;
use crate::text::GameText;
use crate::title::{FADE_FRAMES, TitleArt};

const QUESTION_COUNT: usize = 55;
const PTR_ARRAY_ADDR: u32 = 0x020B_9848;
const BONUS_REC_ADDR: u32 = 0x020B_84F4;
const CATEGORY_TABLE_ADDR: u32 = 0x020B_970C;
const STARTER_TABLE_ADDR: u32 = 0x020B_96D8;
const PARTNER_TABLE_ADDR: u32 = 0x020B_993C;
const NATURE_DESC_TABLE_ADDR: u32 = 0x020B_87BC;
const GENDER_PROMPT_MSG_ID: u32 = 0x0CB0;
const REVEAL_SPECIES_MSG_ID: u32 = 0x0CB6;
const PARTNER_PROMPT_MSG_ID: u32 = 0x0CB7;
const PARTNER_NICK_PROMPT_MSG_ID: u32 = 0x0CB8;
const QUIZ_END_MSG_ID: u32 = 0x0CB9;
const NATURE_COUNT: usize = 13;
const PARTNER_COUNT: usize = 10;

/// One personality quiz question decoded from ARM9 + `message_<lang>.str`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomQuizQuestion {
    pub prompt: String,
    /// `(answer label, effects row index or 99 for bonus trigger)`.
    pub answers: Vec<(String, i32)>,
    /// Stride-13 nature effect rows indexed by answer value.
    pub effects: Vec<[u8; NATURE_COUNT]>,
}

/// Retail personality quiz tables parsed from ARM9 (`docs/re/progression/p7-quiz-and-starter.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomQuizData {
    /// 55 pool questions + 1 bonus question at index 55.
    pub questions: Vec<RomQuizQuestion>,
    pub categories: [u8; QUESTION_COUNT],
    pub starters: [[u16; 2]; NATURE_COUNT],
    pub partner_ids: [u16; PARTNER_COUNT],
    pub nature_descriptions: [Vec<String>; NATURE_COUNT],
    pub gender_prompt: String,
    pub reveal_species_msg: String,
    pub partner_prompt: Vec<String>,
    pub partner_nick_prompt: String,
    pub quiz_end_pages: Vec<String>,
}

impl RomQuizData {
    /// Parses the personality quiz tables from `rom` and resolves strings via `text`.
    /// Returns `Err` (never panics) on malformed or truncated data.
    pub fn from_rom(rom: &[u8], text: &GameText) -> Result<Self, String> {
        let header = Header::parse(rom).map_err(|e| e.to_string())?;
        let ram_addr = header.arm9.ram_addr;
        let raw_arm9 = binary_bytes(rom, &header.arm9).map_err(|e| e.to_string())?;
        let decompressed;
        let arm9: &[u8] = if ram_addr <= PARTNER_TABLE_ADDR
            && (PARTNER_TABLE_ADDR - ram_addr) as usize + PARTNER_COUNT * 2 <= raw_arm9.len()
        {
            raw_arm9
        } else {
            decompressed = blz::decompress(raw_arm9).map_err(|e| e.to_string())?;
            &decompressed
        };

        let mut questions = Vec::with_capacity(QUESTION_COUNT + 1);
        for i in 0..QUESTION_COUNT {
            let ptr = read_u32(arm9, ram_addr, PTR_ARRAY_ADDR + (i as u32) * 4)?;
            questions.push(parse_question(arm9, ram_addr, ptr, text)?);
        }
        questions.push(parse_question(arm9, ram_addr, BONUS_REC_ADDR, text)?);

        let cat_off = ram_off(arm9.len(), ram_addr, CATEGORY_TABLE_ADDR, QUESTION_COUNT)?;
        let mut categories = [0u8; QUESTION_COUNT];
        categories.copy_from_slice(&arm9[cat_off..cat_off + QUESTION_COUNT]);

        let mut starters = [[0u16; 2]; NATURE_COUNT];
        for (n, pair) in starters.iter_mut().enumerate() {
            let base = STARTER_TABLE_ADDR + (n as u32) * 4;
            pair[0] = read_u16(arm9, ram_addr, base)?;
            pair[1] = read_u16(arm9, ram_addr, base + 2)?;
        }

        let mut partner_ids = [0u16; PARTNER_COUNT];
        for (i, slot) in partner_ids.iter_mut().enumerate() {
            *slot = read_u16(arm9, ram_addr, PARTNER_TABLE_ADDR + (i as u32) * 2)?;
        }

        let mut nature_descriptions: [Vec<String>; NATURE_COUNT] = Default::default();
        for (n, slot) in nature_descriptions.iter_mut().enumerate() {
            let msg_id = read_u16(arm9, ram_addr, NATURE_DESC_TABLE_ADDR + (n as u32) * 2)?;
            *slot = text_id_pages(text, u32::from(msg_id))
                .ok_or_else(|| format!("missing nature description message {msg_id}"))?;
        }

        let gender_prompt = text_id_str(text, GENDER_PROMPT_MSG_ID)
            .ok_or_else(|| format!("missing gender prompt message {GENDER_PROMPT_MSG_ID}"))?;
        let reveal_species_msg = text_id_str(text, REVEAL_SPECIES_MSG_ID)
            .ok_or_else(|| format!("missing reveal species message {REVEAL_SPECIES_MSG_ID}"))?;
        let partner_prompt = text_id_pages(text, PARTNER_PROMPT_MSG_ID)
            .ok_or_else(|| format!("missing partner prompt message {PARTNER_PROMPT_MSG_ID}"))?;
        let partner_nick_prompt = text_id_str(text, PARTNER_NICK_PROMPT_MSG_ID)
            .ok_or_else(|| format!("missing partner nick prompt {PARTNER_NICK_PROMPT_MSG_ID}"))?;
        let quiz_end_pages = text_id_pages(text, QUIZ_END_MSG_ID)
            .ok_or_else(|| format!("missing quiz end message {QUIZ_END_MSG_ID}"))?;

        Ok(Self {
            questions,
            categories,
            starters,
            partner_ids,
            nature_descriptions,
            gender_prompt,
            reveal_species_msg,
            partner_prompt,
            partner_nick_prompt,
            quiz_end_pages,
        })
    }
}

fn parse_question(
    arm9: &[u8],
    ram_addr: u32,
    rec_addr: u32,
    text: &GameText,
) -> Result<RomQuizQuestion, String> {
    let text_id = read_u16(arm9, ram_addr, rec_addr)?;
    let answers_ptr = read_u32(arm9, ram_addr, rec_addr + 4)?;
    let effects_ptr = read_u32(arm9, ram_addr, rec_addr + 8)?;

    let prompt = text_id_str(text, u32::from(text_id))
        .ok_or_else(|| format!("missing quiz prompt message {text_id}"))?;

    let mut answers = Vec::new();
    let mut max_row: usize = 0;
    for idx in 0..16u32 {
        let entry_addr = answers_ptr.saturating_add(idx * 12);
        let value = read_i32(arm9, ram_addr, entry_addr + 4)?;
        if value < 0 {
            break;
        }
        let ans_tid = read_u32(arm9, ram_addr, entry_addr + 8)?;
        let label = text_id_str(text, ans_tid)
            .ok_or_else(|| format!("missing quiz answer message {ans_tid}"))?;
        if value != 99 {
            max_row = max_row.max(value as usize + 1);
        }
        answers.push((label, value));
    }
    if answers.is_empty() {
        return Err(format!("quiz record 0x{rec_addr:08X} has no answers"));
    }

    let mut effects = Vec::with_capacity(max_row);
    for row in 0..max_row {
        let row_addr = effects_ptr.saturating_add((row * NATURE_COUNT) as u32);
        let off = ram_off(arm9.len(), ram_addr, row_addr, NATURE_COUNT)?;
        let mut arr = [0u8; NATURE_COUNT];
        arr.copy_from_slice(&arm9[off..off + NATURE_COUNT]);
        effects.push(arr);
    }

    Ok(RomQuizQuestion {
        prompt,
        answers,
        effects,
    })
}

fn text_id_str(text: &GameText, id: u32) -> Option<String> {
    let idx = id.checked_sub(1)? as usize;
    Some(text.message(idx)?.replace('\n', " "))
}

fn text_id_pages(text: &GameText, id: u32) -> Option<Vec<String>> {
    let idx = id.checked_sub(1)? as usize;
    text.message_pages(idx).map(<[String]>::to_vec)
}

fn ram_off(len: usize, ram_addr: u32, ptr: u32, size: usize) -> Result<usize, String> {
    let rel = ptr
        .checked_sub(ram_addr)
        .ok_or_else(|| format!("pointer 0x{ptr:08X} below RAM base 0x{ram_addr:08X}"))?
        as usize;
    if rel.checked_add(size).is_none_or(|end| end > len) {
        return Err(format!("pointer 0x{ptr:08X} (+{size}) out of bounds"));
    }
    Ok(rel)
}

fn read_u16(buf: &[u8], ram_addr: u32, ptr: u32) -> Result<u16, String> {
    let off = ram_off(buf.len(), ram_addr, ptr, 2)?;
    Ok(u16::from_le_bytes([buf[off], buf[off + 1]]))
}

fn read_u32(buf: &[u8], ram_addr: u32, ptr: u32) -> Result<u32, String> {
    let off = ram_off(buf.len(), ram_addr, ptr, 4)?;
    Ok(u32::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
    ]))
}

fn read_i32(buf: &[u8], ram_addr: u32, ptr: u32) -> Result<i32, String> {
    read_u32(buf, ram_addr, ptr).map(|v| v as i32)
}

/// Level-1 stats and learnset moves for a starter or partner loaded from `system.sbin`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StarterProfile {
    pub hp: i16,
    pub attack: [u8; 2],
    pub defence: [u8; 2],
    pub moves: [MoveSlot; 4],
}

/// Loads level-1 stats (`monspara` + `lvmpNNN`) and level-1 learnset moves (`wazapara`) for
/// `species` from `rom`. Returns `Err` (never panics) on malformed or missing data.
pub fn load_starter_profile(rom: &[u8], species: u16) -> Result<StarterProfile, String> {
    let header = Header::parse(rom).map_err(|e| e.to_string())?;
    let fs = Filesystem::parse(rom, &header).map_err(|e| e.to_string())?;
    let sys_id = fs.get("system.sbin").ok_or("missing system.sbin")?.id;
    let sys = fs.data(rom, sys_id).map_err(|e| e.to_string())?;
    let arc = Archive::parse(sys).map_err(|e| e.to_string())?;

    let wazapara = arc.get(sys, "wazapara").map_err(|e| e.to_string())?;
    let move_data = parse_moves(wazapara).map_err(|e| e.to_string())?;
    let monspara = arc.get(sys, "monspara").map_err(|e| e.to_string())?;
    let species_list = parse_species(monspara).map_err(|e| e.to_string())?;
    let sp = species_list
        .get(usize::from(species))
        .ok_or_else(|| format!("species {species} out of range"))?;

    let lv_bytes = arc
        .get(sys, &format!("lvmp{species:03}"))
        .map_err(|e| e.to_string())?;
    let levels = parse_level_data(lv_bytes).map_err(|e| e.to_string())?;
    let lv1 = levels.first().copied();

    let hp = lv1
        .map(|l| i16::try_from(l.hp).unwrap_or(i16::MAX))
        .filter(|&h| h > 0)
        .unwrap_or_else(|| i16::try_from(sp.base_hp).unwrap_or(20).max(1));
    let attack = lv1
        .map(|l| l.attack)
        .filter(|a| a[0] > 0 || a[1] > 0)
        .unwrap_or([
            u8::try_from(sp.base_attack[0]).unwrap_or(8),
            u8::try_from(sp.base_attack[1]).unwrap_or(8),
        ]);
    let defence = lv1
        .map(|l| l.defense)
        .filter(|d| d[0] > 0 || d[1] > 0)
        .unwrap_or([
            u8::try_from(sp.base_defense[0]).unwrap_or(7),
            u8::try_from(sp.base_defense[1]).unwrap_or(7),
        ]);

    let mut learned: Vec<MoveSlot> = Vec::new();
    if let Some(ls) = move_data.learnsets.get(usize::from(species)) {
        for &(mv_id, lv) in &ls.level_up {
            if lv <= 1
                && let Some(mv) = move_data.moves.get(usize::from(mv_id))
            {
                learned.push(MoveSlot::new(mv));
            }
        }
    }
    if learned.is_empty()
        && let Some(tackle) = move_data.moves.get(0x09A)
    {
        learned.push(MoveSlot::new(tackle));
    }

    let mut moves = [MoveSlot::default(); 4];
    let start = learned.len().saturating_sub(4);
    for (slot, mv) in moves.iter_mut().zip(learned[start..].iter()) {
        *slot = *mv;
    }

    Ok(StarterProfile {
        hp,
        attack,
        defence,
        moves,
    })
}

/// Decoded ground map layers and palettes from `ground.sbin`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedGroundMap {
    pub layers: Vec<BgLayer>,
    pub palettes: Vec<Palette>,
    pub width_px: i32,
    pub height_px: i32,
}

/// Cached ROM art for Quiz and Ground Mode (`titlemenu.sbin`, `ground.sbin`, `monster.sbin`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CampaignArt {
    rom: Vec<u8>,
    pub quiz_bg: Option<Frame>,
    pub quiz_sub: Option<Frame>,
    ground_maps: BTreeMap<GroundMap, Option<CachedGroundMap>>,
    ground_maps_by_id: BTreeMap<i16, Option<CachedGroundMap>>,
    sprites: BTreeMap<u16, Option<MonsterArt>>,
    portraits: BTreeMap<u16, Option<Vec<Portrait>>>,
}

impl CampaignArt {
    /// Initializes the campaign art cache from `rom` and optional `title` backdrops.
    #[must_use]
    pub fn from_rom(rom: Vec<u8>, title: Option<&TitleArt>, backdrop: usize) -> Self {
        let quiz_bg = title.and_then(|t| t.backdrop_frame(backdrop));
        let quiz_sub = title.map(|t| t.menu_top(FADE_FRAMES));
        Self {
            rom,
            quiz_bg,
            quiz_sub,
            ground_maps: BTreeMap::new(),
            ground_maps_by_id: BTreeMap::new(),
            sprites: BTreeMap::new(),
            portraits: BTreeMap::new(),
        }
    }

    /// Ensures the `ground.sbin` map for `map` is loaded and cached.
    pub fn ensure_map(&mut self, map: GroundMap) {
        if self.ground_maps.contains_key(&map) {
            return;
        }
        let loaded = load_ground_map(&self.rom, map_candidates(map));
        self.ground_maps.insert(map, loaded);
    }

    /// Returns the cached `ground.sbin` map for `map`, if loaded.
    #[must_use]
    pub fn map(&self, map: GroundMap) -> Option<&CachedGroundMap> {
        self.ground_maps.get(&map).and_then(Option::as_ref)
    }

    /// Ensures the `ground.sbin` map for numeric ground `map_id` is loaded and cached.
    pub fn ensure_map_id(&mut self, map_id: i16) {
        if self.ground_maps_by_id.contains_key(&map_id) {
            return;
        }
        let loaded = load_ground_map(&self.rom, map_id_candidates(map_id));
        self.ground_maps_by_id.insert(map_id, loaded);
    }

    /// Returns the cached `ground.sbin` map for numeric `map_id`, if loaded.
    #[must_use]
    pub fn map_by_id(&self, map_id: i16) -> Option<&CachedGroundMap> {
        self.ground_maps_by_id.get(&map_id).and_then(Option::as_ref)
    }

    /// Ensures the sprite (`axXXX`) and portrait (`kaoXXX`) for `species` are cached.
    pub fn ensure_species(&mut self, species: u16) {
        if species == 0 {
            return;
        }
        if !self.sprites.contains_key(&species) {
            let art = MonsterArt::from_rom(&self.rom, species).ok();
            self.sprites.insert(species, art);
        }
        if !self.portraits.contains_key(&species) {
            let por = load_portraits(&self.rom, species);
            self.portraits.insert(species, por);
        }
    }

    /// Returns the cached `MonsterArt` for `species`.
    #[must_use]
    pub fn sprite(&self, species: u16) -> Option<&MonsterArt> {
        self.sprites.get(&species).and_then(Option::as_ref)
    }

    /// Returns emotion 0 (or first available) portrait for `species`.
    #[must_use]
    pub fn portrait(&self, species: u16, emotion: u8) -> Option<&Portrait> {
        let list = self.portraits.get(&species).and_then(Option::as_ref)?;
        list.iter()
            .find(|p| p.emotion == usize::from(emotion))
            .or_else(|| list.first())
    }
}

fn map_candidates(map: GroundMap) -> &'static [&'static str] {
    match map {
        GroundMap::TeamBase => &["B01P01A", "B01P01", "B01P02", "T00P01"],
        GroundMap::BaseOutside => &["T00P01", "B01P00A", "B01P01"],
        GroundMap::TownSquare => &["T01P01", "T01P00"],
        GroundMap::PelipperPostOffice => &["T01P02", "T01P02A", "T01P01"],
        GroundMap::MakuhitaDojo => &["T01P03", "T01P01"],
        GroundMap::LuminousCave => &["T01P04", "H01P01", "T01P01"],
        GroundMap::FriendArea(_) => &["A01P01", "A02P01", "A03P01"],
    }
}

fn map_id_candidates(map_id: i16) -> &'static [&'static str] {
    match map_id {
        0 | 16 | 17 => &["S01P01", "S01P01A", "P01P01", "T00P01"],
        1 => &["T01P01", "T01P00"],
        2 => &["T01P02", "T01P02A", "T01P01"],
        9 => &["T00P01", "B01P00A", "B01P01"],
        13 => &["B01P01A", "B01P01", "B01P02", "T00P01"],
        14 => &["T01P03", "T01P01"],
        15 => &["T01P04", "H01P01", "T01P01"],
        _ => &["T00P01", "B01P01A", "T01P01"],
    }
}

fn load_ground_map(rom: &[u8], candidates: &[&str]) -> Option<CachedGroundMap> {
    let header = Header::parse(rom).ok()?;
    let fs = Filesystem::parse(rom, &header).ok()?;
    let entry = fs.get("ground.sbin")?;
    let bytes = fs.data(rom, entry.id).ok()?;
    let arc = Archive::parse(bytes).ok()?;

    for &name in candidates {
        let Ok(bpl_bytes) = arc.get(bytes, name) else {
            continue;
        };
        let Ok(bpc_bytes) = arc.get(bytes, &format!("{name}c")) else {
            continue;
        };
        let Ok(bma_bytes) = arc.get(bytes, &format!("{name}m")) else {
            continue;
        };
        let Ok(bpl) = ground::parse_bpl(bpl_bytes) else {
            continue;
        };
        let Ok(bpc) = ground::parse_bpc(bpc_bytes) else {
            continue;
        };
        let Ok(bma) = ground::parse_bma(bma_bytes) else {
            continue;
        };
        let bpa = [1, 2, 3, 4].map(|slot| {
            arc.get(bytes, &format!("{name}{slot}"))
                .ok()
                .and_then(|b| ground::parse_bpa(b).ok())
        });
        let mut layers = Vec::new();
        for l in 0..bma.layers.len().min(2) {
            if let Ok(mut layer) = ground_layer(&bpc, &bpa, &bma, l) {
                layer.priority = l as u8;
                layers.push(layer);
            }
        }
        if layers.is_empty() {
            continue;
        }
        let width_px = layers[0].cols as i32 * 8;
        let height_px = layers[0].rows as i32 * 8;
        return Some(CachedGroundMap {
            layers,
            palettes: bpl.palettes,
            width_px,
            height_px,
        });
    }
    None
}

fn load_portraits(rom: &[u8], species: u16) -> Option<Vec<Portrait>> {
    let header = Header::parse(rom).ok()?;
    let fs = Filesystem::parse(rom, &header).ok()?;
    let entry = fs.get("monster.sbin")?;
    let bytes = fs.data(rom, entry.id).ok()?;
    let arc = Archive::parse(bytes).ok()?;
    let kao = arc.get(bytes, &format!("kao{species:03}")).ok()?;
    portrait::parse(kao).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rom_quiz_data_rejects_malformed_rom_without_panicking() {
        let text = GameText::fallback();
        assert!(RomQuizData::from_rom(&[], &text).is_err());
        assert!(RomQuizData::from_rom(&[0xAA; 512], &text).is_err());
    }

    #[test]
    fn load_starter_profile_rejects_malformed_rom_without_panicking() {
        assert!(load_starter_profile(&[], 25).is_err());
        assert!(load_starter_profile(&[0x55; 256], 25).is_err());
    }
}
