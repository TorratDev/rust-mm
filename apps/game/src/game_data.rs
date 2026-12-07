//! Retail ROM data tables (`monspara`, `wazapara`, `itempara`) for facilities and dungeon UI
//! (#725, #726).

use rescue_data::item::{Item as RomItem, parse_items};
use rescue_data::moves::{Learnset, Move, parse_moves};
use rescue_data::species::{Species, parse_species};
use rescue_formats::archive::Archive;
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;

/// Parsed ROM species, move, learnset, and item tables from `system.sbin`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameData {
    pub species: Vec<Species>,
    pub moves: Vec<Move>,
    pub learnsets: Vec<Learnset>,
    pub items: Vec<RomItem>,
}

impl GameData {
    /// Empty fallback tables for headless mode without a ROM.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Loads `monspara`, `wazapara`, and `itempara` from `system.sbin` inside `rom`.
    pub fn from_rom(rom: &[u8], lang: &str) -> Result<Self, String> {
        let header = Header::parse(rom).map_err(|e| e.to_string())?;
        let fs = Filesystem::parse(rom, &header).map_err(|e| e.to_string())?;
        let id = fs.get("system.sbin").ok_or("no system.sbin")?.id;
        let sys = fs.data(rom, id).map_err(|e| e.to_string())?;
        let arc = Archive::parse(sys).map_err(|e| e.to_string())?;
        let file = |name: &str| arc.get(sys, name).map_err(|e| e.to_string());

        let species = parse_species(file("monspara")?).map_err(|e| e.to_string())?;
        let move_data = parse_moves(file("wazapara")?).map_err(|e| e.to_string())?;

        let item_file = match lang {
            "g" => "itemparg",
            "f" => "itemparf",
            "i" => "itempari",
            "s" => "itempars",
            _ => "itempara",
        };
        let item_bytes = file(item_file).or_else(|_| file("itempara"))?;
        let items = parse_items(item_bytes).map_err(|e| e.to_string())?;

        Ok(Self {
            species,
            moves: move_data.moves,
            learnsets: move_data.learnsets,
            items,
        })
    }

    /// Clean display name for species `id`, falling back to `Monster <id>`.
    #[must_use]
    pub fn species_name(&self, id: u16) -> String {
        self.species
            .get(usize::from(id))
            .map(|s| clean_name(&s.name))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Monster {id}"))
    }

    /// Clean display name for move `id`, falling back to `Move #XXX`.
    #[must_use]
    pub fn move_name(&self, id: u16) -> String {
        self.moves
            .get(usize::from(id))
            .map(|m| clean_name(&m.name))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Move #{id:03X}"))
    }

    /// Base PP for move `id` from `wazapara`, or `15` when unavailable.
    #[must_use]
    pub fn move_base_pp(&self, id: u16) -> u8 {
        self.moves
            .get(usize::from(id))
            .map(|m| m.base_pp)
            .filter(|&pp| pp > 0)
            .unwrap_or(15)
    }

    /// Clean display name for item `id`, falling back to `Item <id>`.
    #[must_use]
    pub fn item_name(&self, id: u8) -> String {
        self.items
            .get(usize::from(id))
            .map(|i| clean_name(&i.name))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Item {id}"))
    }

    /// Buy price for item `id` from `itempara`, falling back to `100` when unavailable.
    #[must_use]
    pub fn item_buy_price(&self, id: u8) -> u32 {
        self.items
            .get(usize::from(id))
            .map(|i| i.buy_price)
            .filter(|&p| p > 0)
            .unwrap_or(100)
    }

    /// Sell price for item `id` from `itempara`, falling back to `50` when unavailable.
    #[must_use]
    pub fn item_sell_price(&self, id: u8) -> u32 {
        self.items
            .get(usize::from(id))
            .map(|i| i.sell_price)
            .filter(|&p| p > 0)
            .unwrap_or(50)
    }

    /// All species that evolve directly from `species_id` (`pre_evolution.0 == species_id`).
    #[must_use]
    pub fn evolutions_for(&self, species_id: u16) -> Vec<&Species> {
        self.species
            .iter()
            .filter(|s| {
                s.id != 0
                    && s.pre_evolution.0 >= 0
                    && u16::try_from(s.pre_evolution.0).ok() == Some(species_id)
            })
            .collect()
    }

    /// Level-up moves learnable by `species_id` up to `level` (deduplicated, in learn order).
    #[must_use]
    pub fn learnable_moves(&self, species_id: u16, level: u8) -> Vec<u16> {
        let Some(ls) = self.learnsets.get(usize::from(species_id)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for &(mv, req_lvl) in &ls.level_up {
            if mv != 0 && req_lvl <= level && !out.contains(&mv) {
                out.push(mv);
            }
        }
        out
    }
}

fn clean_name(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).collect()
}
