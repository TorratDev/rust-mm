//! The dungeon scene's floor view (#70, #400, #334, #347). The sim owns the run: its floors,
//! the leader and the turns (`rescue_sim::state::GameState`, built by `app`). This module draws
//! one floor of it: the ROM's tiles in the tileset, the leader's sprite at a given pose
//! (`Dungeon::draw`), scrolled so the leader's drawn position is centred, and the minimap on the
//! lower screen. The first floor of a run is generated here (`first_floor`); the later floors
//! come from the sim. Without a ROM the floor is drawn as solid colours per terrain
//! (placeholder), with no sprite and no minimap.
//!
//! The game reads, from the dump: `system.sbin` (`itempara`, for the item count `mapparam`
//! needs; `monspara`, for the leader's palette and speed), `dungeon.sbin` (`mapparam`, `zmappat`
//! for the minimap, and tileset `b14*` through `rescue_formats`), and `monster.sbin` (`ax`, the
//! leader's sprite, and `palet`). Not yet: palette animation (the tileset's `canm` is not
//! applied) and the autotile variants' retail draws (#400 P3).

use rescue_data::dungeon::{MonsterSpawn, parse_mapparam};
use rescue_data::item::parse_items;
use rescue_data::species::parse_species;
use rescue_formats::archive::Archive;
use rescue_formats::graphics::{Depth, Palette, rgbx_palette, rgbx_palettes16, tile_sheet};
use rescue_formats::sprite::Sprite;
use rescue_formats::tileset::Tileset;
use rescue_nds::binary::{overlay_data, read_overlay_tables};
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;
use rescue_render::anim::AnimPlayer;
use rescue_render::autotile::{GRID_H, GRID_W, autotile};
use rescue_render::bg::{BgLayer, Frame, compose, floor_layer, solid_cells_layer};
use rescue_render::camera::{CELL, Camera, entity_pixel, follow};
use rescue_render::lower::{LowerTiles, Status, draw_log_box, draw_panel, draw_status};
use rescue_render::minimap::{
    CANVAS_COLS, COLS, Cell, Monster as MinimapMonster, MonsterInfo, MonsterMark,
    Object as MinimapObject, Patterns, ROWS, Settings, render,
};
use rescue_render::sprite::{
    PlacedSprite, SpriteImage, compose_with_sprites, render_sprite, sprite_origin,
};
use rescue_render::text::Canvas;
use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};
use rescue_sim::command::Direction;
use rescue_sim::floor::{ANCHOR_ROOM, FIXED_TILE_ENTRY_SIZE, Floor, HEIGHT, NO_ROOM, WIDTH};
use rescue_sim::floor_gen::{
    FloorProperties, GenState, PortedSteps, generate_floor, properties_for,
};
use rescue_sim::items::{FloorItem, ItemTables};
use rescue_sim::rng::{DungeonRng, GlobalRng};
use rescue_sim::state::{FloorRecord, Monster, floor_records};
use rescue_sim::throw::ThrowParams;
use rescue_sim::visibility::{REVEALED_BIT, corridor_range};

use crate::items::{self, ItemArt};

/// The floor's RNG state at `GenerateFloor`'s entry for a new game: the natural seed of the
/// sim's first-floor oracle rows (`ORACLE_FLOORS`, layout 1).
pub const SEED: u32 = 0xB280_4D01;

/// The options' defaults: dungeon 0, floor 1 is the first floor of a new game.
pub const DEFAULT_DUNGEON: u8 = 0;
pub const DEFAULT_FLOOR: u8 = 1;
/// shortcut: the leader's species is not modelled (no personality quiz), so every game draws
/// this one. Pikachu (25) is the species the ROM sprite test draws, so its sprite is known to
/// decode. Upgrade when the quiz picks the leader.
pub const DEFAULT_SPECIES: u16 = 25;

/// Byte of the floor record that names the tileset (`+0x02`).
const TILESET_BYTE: usize = 0x02;

/// Seed of the global RNG for the autotile variant draws. shortcut: the console seeds it from
/// its MAC address, and the retail variants depend on frame timing, so they are not
/// reproducible (#400 P3); zero bytes stand in for the seed.
const VARIANT_SEED: [u8; 6] = [0; 6];

/// The leader's pose groups, both verified in Blue (docs/formats/sprites.md): group 7 is the
/// idle pose, group 0 the walk. Direction 0 faces the viewer (south).
pub const IDLE_GROUP: usize = 7;
pub const WALK_GROUP: usize = 0;

/// `zmappat` offset of the 16 RGBX colours of BG palette 14, the minimap's palette
/// (docs/re/ui-screens.md, BG palette 14).
const MINIMAP_PALETTE_AT: usize = 0xCC10;

/// The layout option `t` the minimap rule reads. 1 is the value of the dng1 capture
/// (docs/re/ui-screens.md, Minimap); the options screen that sets it is not ported.
const LAYOUT: u8 = 1;

/// Top-left of the minimap canvas on the lower screen: BG0 column 1, row 1.
const MINIMAP_AT: (usize, usize) = (8, 8);

/// Palette of the placeholder graphics: index 0 is transparent (not drawn).
const PALETTE: [[u8; 4]; 4] = [
    [0, 0, 0, 0],
    [40, 40, 60, 255],    // wall
    [120, 90, 60, 255],   // secondary terrain
    [200, 190, 160, 255], // floor
];
const BACKDROP: [u8; 4] = [16, 16, 24, 255];

/// Tile-code table `021AC208`: 220 entries of 16 bytes (`PortedSteps::fixed_table`).
const FIXED_TABLE_ADDR: u32 = 0x021A_C208;
const FIXED_TABLE_ENTRIES: usize = 220;

/// Loads `fixedmap` from `dungeon.sbin` and the 220-entry fixed-room tile table (`0x021AC208`)
/// from the ARM9 overlay that contains it. Returns `Err` (never panics) on malformed input.
pub fn load_fixed_room_data(rom: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let header = Header::parse(rom).map_err(|e| e.to_string())?;
    let fs = Filesystem::parse(rom, &header).map_err(|e| e.to_string())?;
    let dun_id = fs
        .get("dungeon.sbin")
        .ok_or("dungeon.sbin is not in the ROM")?
        .id;
    let dun = fs.data(rom, dun_id).map_err(|e| e.to_string())?;
    let arc = Archive::parse(dun).map_err(|e| e.to_string())?;
    let fixed_map = arc
        .get(dun, "fixedmap")
        .map_err(|e| e.to_string())?
        .to_vec();

    let (arm9_overlays, _) = read_overlay_tables(rom, &header).map_err(|e| e.to_string())?;
    let table_len = FIXED_TABLE_ENTRIES * FIXED_TILE_ENTRY_SIZE;
    for ov in &arm9_overlays {
        let end = ov.ram_addr.saturating_add(ov.ram_size);
        if (ov.ram_addr..end).contains(&FIXED_TABLE_ADDR) {
            let data = overlay_data(rom, &fs, ov).map_err(|e| e.to_string())?;
            let at = usize::try_from(FIXED_TABLE_ADDR - ov.ram_addr)
                .map_err(|_| "fixed table offset overflow".to_string())?;
            let table = data
                .get(at..at + table_len)
                .ok_or_else(|| "fixed table out of overlay bounds".to_string())?
                .to_vec();
            return Ok((fixed_map, table));
        }
    }
    Err(format!("no ARM9 overlay holds {FIXED_TABLE_ADDR:#x}"))
}

/// What the scene takes from the ROM for one floor, and for the run's dungeon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorData {
    props: FloorProperties,
    /// The dungeon's floor records, placeholder first (`floor_records`).
    records: Vec<FloorRecord>,
    /// Fixed room number for this floor (`record[0x12]`), `0` if procedural.
    fixed_room: i16,
    /// `fixedmap` blob from `dungeon.sbin`, empty if unavailable.
    fixed_map: Vec<u8>,
    /// 220-entry fixed-room tile table from overlay, empty if unavailable.
    fixed_table: Vec<u8>,
    /// The floor's monster spawn list (`mapparam`'s list of the floor), for the wild monsters.
    wild: Vec<MonsterSpawn>,
    tileset_no: u8,
    tileset: Tileset,
    patterns: Patterns,
    minimap_palette: Palette,
    /// The leader species' movement speed (`monster_md` `+0xC`), for the sim's speed stage.
    leader_speed: i32,
    /// `Species::chance_asleep` by species ID, for the sim's spawn sleep roll.
    sleep_chances: Vec<u8>,
    /// The leader's sprite and its palette, drawn at any pose by `leader_image`.
    sprite: Sprite,
    species_palette: u8,
    palettes: Vec<Palette>,
    /// The item names, descriptions and floor icons.
    item_art: ItemArt,
    /// The sim's item tables for the floor.
    item_tables: ItemTables,
    /// The sim's throw numbers.
    throw_params: ThrowParams,
    /// ROM lower-screen chrome tiles (`font`, `fontpal`, `panelnn`) for HUD, panel, and log box.
    pub lower_tiles: Option<LowerTiles>,
}

impl FloorData {
    /// Reads floor `floor` of dungeon `dungeon` from the dump `rom`, with the leader drawn as
    /// species `species`: its properties through `mapparam`, its tileset number from the
    /// record's byte `+0x02`, that tileset, the dungeon's records, the minimap patterns and
    /// palette, the leader's movement speed and sprite. `Err` if the dump lacks a file, a record
    /// or a part, or a part does not parse.
    pub fn from_rom(rom: &[u8], dungeon: u8, floor: u8, species: u16) -> Result<Self, String> {
        let header = Header::parse(rom).map_err(|e| e.to_string())?;
        let fs = Filesystem::parse(rom, &header).map_err(|e| e.to_string())?;
        let file = |name: &str| -> Result<&[u8], String> {
            let id = fs
                .get(name)
                .ok_or_else(|| format!("{name} is not in the ROM"))?
                .id;
            fs.data(rom, id).map_err(|e| e.to_string())
        };

        let sys = file("system.sbin")?;
        let sys_arc = Archive::parse(sys).map_err(|e| e.to_string())?;
        let itempara = sys_arc.get(sys, "itempara").map_err(|e| e.to_string())?;
        let items = parse_items(itempara).map_err(|e| e.to_string())?;
        let monspara = sys_arc.get(sys, "monspara").map_err(|e| e.to_string())?;
        let species_table = parse_species(monspara).map_err(|e| e.to_string())?;
        let entry = species_table
            .get(usize::from(species))
            .ok_or_else(|| format!("species {species} is not in the ROM"))?;

        let dun = file("dungeon.sbin")?;
        let arc = Archive::parse(dun).map_err(|e| e.to_string())?;
        let mapparam = arc.get(dun, "mapparam").map_err(|e| e.to_string())?;
        let map = parse_mapparam(mapparam, items.len()).map_err(|e| e.to_string())?;
        let props = properties_for(&map, dungeon, floor).map_err(|e| e.to_string())?;
        let records = floor_records(&map, dungeon).ok_or("the dungeon has no floor list")?;
        let wild = map
            .dungeons
            .get(usize::from(dungeon))
            .and_then(|floors| floors.get(usize::from(floor)))
            .and_then(|entry| map.monster_spawns.get(usize::from(entry.monsters)))
            .cloned()
            .ok_or("the floor has no monster spawn list")?;
        let floor_entry = map
            .dungeons
            .get(usize::from(dungeon))
            .and_then(|floors| floors.get(usize::from(floor)))
            .ok_or("the floor has no entry")?;
        let item_tables = items::item_tables(&items, &map, floor_entry);
        let throw_params = items::throw_params(&species_table);
        let record = map
            .dungeons
            .get(usize::from(dungeon))
            .and_then(|floors| floors.get(usize::from(floor)))
            .and_then(|entry| map.floor_properties.get(usize::from(entry.properties)))
            .ok_or("the floor has no record")?;
        let tileset_no = record[TILESET_BYTE];
        let tileset = Tileset::load(&arc, dun, tileset_no).map_err(|e| e.to_string())?;
        let zmappat = arc.get(dun, "zmappat").map_err(|e| e.to_string())?;
        let patterns = Patterns::decode(zmappat).map_err(|e| e.to_string())?;
        let minimap_palette = rgbx_palette(
            zmappat
                .get(MINIMAP_PALETTE_AT..)
                .ok_or("zmappat has no minimap palette")?,
            16,
        )
        .map_err(|e| e.to_string())?;

        let mon = file("monster.sbin")?;
        let marc = Archive::parse(mon).map_err(|e| e.to_string())?;
        let palettes = rgbx_palettes16(marc.get(mon, "palet").map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let sprite = Sprite::parse(
            marc.get(mon, &format!("ax{species:03}"))
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        if sprite.groups.get(IDLE_GROUP).is_none() {
            return Err(String::from("the leader sprite has no idle pose"));
        }

        let itempat = arc.get(dun, "itempat").map_err(|e| e.to_string())?.to_vec();
        let item_art = ItemArt::new(items, itempat);
        let lower_tiles = sys_arc.get(sys, "font").ok().and_then(|font| {
            let fontpal = sys_arc.get(sys, "fontpal").ok()?;
            let panelnn = sys_arc.get(sys, "panelnn").ok()?;
            LowerTiles::new(font, fontpal, panelnn).ok()
        });
        let fixed_room = i16::from(record[0x12]);
        let (fixed_map, fixed_table) = load_fixed_room_data(rom).unwrap_or_default();

        Ok(FloorData {
            props,
            records,
            fixed_room,
            fixed_map,
            fixed_table,
            wild,
            tileset_no,
            tileset,
            patterns,
            minimap_palette,
            leader_speed: entry.movement_speed,
            sleep_chances: species_table.iter().map(|s| s.chance_asleep).collect(),
            sprite,
            species_palette: entry.palette,
            palettes,
            item_art,
            item_tables,
            throw_params,
            lower_tiles,
        })
    }

    /// The dungeon's floor records (see [`FloorData::from_rom`]).
    pub fn records(&self) -> &[FloorRecord] {
        &self.records
    }

    /// Raw `fixedmap` binary blob from `dungeon.sbin` (empty if unavailable).
    pub fn fixed_map(&self) -> &[u8] {
        &self.fixed_map
    }

    /// Raw fixed-room tile table (empty if unavailable).
    pub fn fixed_table(&self) -> &[u8] {
        &self.fixed_table
    }

    /// Whether this floor uses a fixed room (`fixed_room != 0`), such as a story boss arena.
    #[must_use]
    pub fn is_boss_floor(&self) -> bool {
        self.fixed_room != 0
    }

    /// The floor's monster spawn list: the wild monsters of the floor are made from it.
    pub fn wild_spawns(&self) -> &[MonsterSpawn] {
        &self.wild
    }

    /// The species' sleep chances by species ID (`Species::chance_asleep`).
    pub fn sleep_chances(&self) -> &[u8] {
        &self.sleep_chances
    }

    /// The item names, descriptions and icons.
    pub fn item_art(&self) -> &ItemArt {
        &self.item_art
    }

    /// The sim's item tables for the floor.
    pub fn item_tables(&self) -> &ItemTables {
        &self.item_tables
    }

    /// The sim's throw numbers.
    pub fn throw_params(&self) -> &ThrowParams {
        &self.throw_params
    }

    /// The floor sprite of item `id` (money included, item `0x69`).
    pub fn item_image(&self, id: u8) -> Option<SpriteImage> {
        self.item_art.image(id, &self.palettes)
    }

    /// The leader species' movement speed.
    pub fn leader_speed(&self) -> i32 {
        self.leader_speed
    }

    /// An animation of the leader's `group` facing `dir`, looping. `None` if the sprite has no
    /// such pose.
    pub fn leader_anim(&self, group: usize, dir: Direction) -> Option<AnimPlayer> {
        AnimPlayer::new(&self.sprite, group, dir as usize, true)
    }

    /// A one-shot animation of the leader's `group` facing `dir`. `None` if there is no such
    /// pose.
    pub fn leader_strike(&self, group: usize, dir: Direction) -> Option<AnimPlayer> {
        AnimPlayer::new(&self.sprite, group, dir as usize, false)
    }

    /// The leader's sprite on the frame `anim` is on.
    pub fn leader_image(&self, anim: &AnimPlayer) -> Option<SpriteImage> {
        render_sprite(
            &self.sprite,
            anim.frame(),
            self.species_palette,
            &self.palettes,
        )
        .ok()
    }
}

/// A wild monster's sprite and its palettes, read from `monster.sbin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonsterArt {
    pub sprite: Sprite,
    palette: u8,
    palettes: Vec<Palette>,
}

impl MonsterArt {
    /// Reads species `species`' sprite and palette from the dump `rom`.
    pub fn from_rom(rom: &[u8], species: u16) -> Result<Self, String> {
        let header = Header::parse(rom).map_err(|e| e.to_string())?;
        let fs = Filesystem::parse(rom, &header).map_err(|e| e.to_string())?;
        let file = |name: &str| -> Result<&[u8], String> {
            let id = fs
                .get(name)
                .ok_or_else(|| format!("{name} is not in the ROM"))?
                .id;
            fs.data(rom, id).map_err(|e| e.to_string())
        };
        let sys = file("system.sbin")?;
        let arc = Archive::parse(sys).map_err(|e| e.to_string())?;
        let monspara = arc.get(sys, "monspara").map_err(|e| e.to_string())?;
        let table = parse_species(monspara).map_err(|e| e.to_string())?;
        let entry = table
            .get(usize::from(species))
            .ok_or_else(|| format!("species {species} is not in the ROM"))?;
        let mon = file("monster.sbin")?;
        let marc = Archive::parse(mon).map_err(|e| e.to_string())?;
        let palettes = rgbx_palettes16(marc.get(mon, "palet").map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let sprite = Sprite::parse(
            marc.get(mon, &format!("ax{species:03}"))
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(MonsterArt {
            sprite,
            palette: entry.palette,
            palettes,
        })
    }

    /// An animation of `group` facing `direction` (0 to 7), looping or once.
    pub fn anim(&self, group: usize, direction: usize, looping: bool) -> Option<AnimPlayer> {
        AnimPlayer::new(&self.sprite, group, direction, looping)
    }

    /// The sprite on the frame `anim` is on.
    pub fn image(&self, anim: &AnimPlayer) -> Option<SpriteImage> {
        render_sprite(&self.sprite, anim.frame(), self.palette, &self.palettes).ok()
    }
}

/// A monster drawn on the floor: its tile, the animation step's offset and its sprite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Figure {
    pub cell: (i32, i32),
    pub offset: (i32, i32),
    pub image: SpriteImage,
    /// The status marker over the sprite, if the monster has a status.
    pub mark: Option<MonsterMark>,
}

/// Side of the status marker in pixels, and its offset from the entity origin (above the head).
const MARK_SIZE: i32 = 5;
const MARK_AT: (i32, i32) = (-2, -38);

/// The marker's colour. shortcut: the minimap's diamond patterns are not drawn on sprites; a
/// square in the mark's colour stands in until the retail status icon is read.
fn mark_colour(mark: MonsterMark) -> [u8; 4] {
    match mark {
        MonsterMark::Red => [248, 48, 48, 255],
        MonsterMark::Yellow => [248, 216, 40, 255],
        MonsterMark::Leader => [248, 248, 248, 255],
    }
}

fn stamp(frame: &mut Frame, origin: (i32, i32), mark: MonsterMark) {
    let colour = mark_colour(mark);
    for y in origin.1 + MARK_AT.1..origin.1 + MARK_AT.1 + MARK_SIZE {
        for x in origin.0 + MARK_AT.0..origin.0 + MARK_AT.0 + MARK_SIZE {
            if (0..SCREEN_WIDTH as i32).contains(&x) && (0..SCREEN_HEIGHT as i32).contains(&y) {
                let at = (y as usize * SCREEN_WIDTH as usize + x as usize) * 4;
                frame.pixels[at..at + 4].copy_from_slice(&colour);
            }
        }
    }
}

/// The two screens of one floor. The top is redrawn by [`Dungeon::draw`]; the lower is fixed.
/// `layer` and `minimap` are `None` for the placeholder, whose 8-pixel cells do not scroll and
/// have no minimap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dungeon {
    /// The top screen: the floor with the leader's sprite, as last drawn.
    pub frame: Frame,
    /// The lower screen: the minimap (and lower chrome when `has_lower_chrome` is true).
    pub minimap: Option<Frame>,
    /// The ROM floor's layer; `draw` scrolls it.
    layer: Option<BgLayer>,
    /// Whether `minimap` already includes the ROM touch panel and translucent log box.
    has_lower_chrome: bool,
}

/// Properties of the placeholder floor, used when the ROM's are not loaded.
fn placeholder_props() -> FloorProperties {
    FloorProperties::default()
}

/// The leader's cell from `stairs_a`, the position the generator leaves at -1 when unset.
fn leader_cell((x, y): (i16, i16)) -> Option<(i16, i16)> {
    let (xu, yu) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
    (xu < WIDTH && yu < HEIGHT).then_some((x, y))
}

/// Returns `(species_id, pre_boss_dialogue, post_boss_dialogue)` for story boss floors.
#[must_use]
pub fn story_boss_info(dungeon_id: u8, floor: u8) -> Option<(u16, &'static str, &'static str)> {
    match (dungeon_id, floor) {
        (2, 9) => Some((
            227,
            "Skarmory: Foolish rescue team! You dare enter Mt. Steel's peak?!",
            "Skarmory retreated, and Diglett was rescued safely!",
        )),
        (3, 13) => Some((
            94,
            "Team Meanies: Out of our way! This forest's treasure is ours!",
            "Team Meanies fled! Metapod and the forest are safe.",
        )),
        (5, 3) | (6, 3) => Some((
            145,
            "Zapdos: The thunderclouds rage! Show me your strength!",
            "Zapdos acknowledged your courage and released Shiftry!",
        )),
        (10, 3) | (11, 3) => Some((
            146,
            "Moltres: Flames of Mt. Blaze, test these trespassers!",
            "Moltres calmed its flames and opened the path ahead!",
        )),
        (12, 5) | (13, 5) => Some((
            144,
            "Articuno: Frozen winds shall halt your journey here!",
            "Articuno relented and let your team pass through Frosty Forest!",
        )),
        (16, 3) => Some((
            383,
            "Groudon: The earth trembles beneath Magma Cavern!",
            "Groudon's fury subsided, rescuing Alakazam's team!",
        )),
        (17, 9) | (17, 34) => Some((
            384,
            "Rayquaza: Who dares intrude upon Sky Tower's summit?!",
            "Rayquaza shattered the falling star and saved the world!",
        )),
        (18, 40) => Some((
            382,
            "Kyogre: The abyssal sea claims all challengers!",
            "Kyogre yielded to your team's strength!",
        )),
        _ => None,
    }
}

/// The first floor of a run, generated from `seed` with the ROM's properties (or the
/// placeholder's), and the leader's cell: the generator's stairs A. The sim takes the floor
/// from here (`GameState::in_dungeon`). `None` if generation fails or the cell is unset.
pub fn first_floor(seed: u32, data: Option<&FloorData>) -> Option<(Floor, (i16, i16))> {
    let props = data.map_or_else(placeholder_props, |d| d.props);
    let mut floor = Floor::new();
    let mut rng = DungeonRng::from_state(seed);
    let mut g = GenState::default();
    let mut steps = PortedSteps::default();
    if let Some(d) = data
        && d.fixed_room != 0
        && !d.fixed_map.is_empty()
        && !d.fixed_table.is_empty()
    {
        g.fixed_room = d.fixed_room;
        steps.fixed_map = d.fixed_map.clone();
        steps.fixed_table = d.fixed_table.clone();
        steps.tileset = d.tileset_no;
    }
    generate_floor(
        &props, false, &mut floor, &mut rng, &mut g, &mut steps, false,
    )
    .ok()?;
    let leader = leader_cell(steps.fixed_out.player_spawn.unwrap_or(g.stairs_a))?;
    Some((floor, leader))
}

/// The minimap canvas of `floor` on a backdrop frame, with every cell revealed.
// shortcut: all cells are known (`known_all`), since visibility is not ported (#407); no
// monsters, items or traps are drawn, and the stairs bit is not set on the grid. Upgrade with
// #407 for the reveal and when the sim exposes the stairs in the grid for the bit.
fn minimap_frame(floor: &Floor, patterns: &Patterns, palette: &Palette) -> Option<Frame> {
    let mut grid = Vec::with_capacity(COLS * ROWS);
    for y in 0..ROWS {
        for x in 0..COLS {
            let terrain = floor.tile(x as i32, y as i32)?.terrain;
            grid.push(Cell {
                terrain,
                flags: 1,
                monster: None,
                object: None,
            });
        }
    }
    let settings = Settings {
        layout: LAYOUT,
        dungeon_special: false,
        show_monsters: false,
        leader_white: false,
        no_entities: false,
        known_all: true,
        items_visible: false,
        traps_visible: false,
        marked: false,
        stairs_unknown: false,
        blank: false,
        enabled: true,
    };
    let canvas = render(patterns, &grid, &settings).canvas;
    let image = tile_sheet(&canvas, Depth::Bpp4, CANVAS_COLS).ok()?;
    let mut frame = Frame::filled(BACKDROP);
    for y in 0..image.height {
        for x in 0..image.width {
            let Some((_, c)) = image.pixels[y * image.width + x] else {
                continue;
            };
            if c == 0 {
                continue; // index 0 is transparent on a BG
            }
            let colour = palette.get(usize::from(c))?;
            let at = ((MINIMAP_AT.1 + y) * SCREEN_WIDTH as usize + MINIMAP_AT.0 + x) * 4;
            frame.pixels[at..at + 4].copy_from_slice(colour);
        }
    }
    Some(frame)
}

impl Dungeon {
    /// The view of `floor`, the sim's floor of the run: the ROM's tiles and minimap with `data`,
    /// or the placeholder without it. The top screen is blank until the first `draw`. `None` if
    /// drawing fails.
    pub fn new(floor: &Floor, data: Option<&FloorData>) -> Option<Dungeon> {
        let mut terrain = Vec::with_capacity(GRID_W * GRID_H);
        for y in 0..GRID_H {
            for x in 0..GRID_W {
                terrain.push(floor.tile(x as i32, y as i32)?.terrain);
            }
        }
        match data {
            Some(d) => {
                let cex = d.tileset.autotile.as_deref()?;
                let mut variants = GlobalRng::from_seed_bytes(VARIANT_SEED);
                // Retail variant draws depend on frame timing, so these are not reproducible
                // (#400 P3); the global RNG only stands in for them.
                let cells = autotile(&terrain, u16::from(d.tileset_no), cex, &[], false, || {
                    variants.int(4).cast_unsigned()
                })
                .ok()?;
                let mut layer = floor_layer(&d.tileset, &cells).ok()?;
                // BG3 at priority 3, as in the retail dungeon: sprites at priority 3 are drawn
                // over it (docs/re/ui-screens.md, section 1).
                layer.priority = 3;
                let minimap = minimap_frame(floor, &d.patterns, &d.minimap_palette)?;
                Some(Dungeon {
                    frame: Frame::filled(BACKDROP),
                    minimap: Some(minimap),
                    layer: Some(layer),
                    has_lower_chrome: false,
                })
            }
            None => {
                // One solid 8-pixel cell per terrain: wall 1, floor 3, secondary 2.
                let cells: Vec<u8> = terrain
                    .iter()
                    .map(|t| match t & 3 {
                        0 => 1,
                        1 => 3,
                        _ => 2,
                    })
                    .collect();
                let layer = solid_cells_layer(&cells, WIDTH, HEIGHT)?;
                Some(Dungeon {
                    frame: compose(&[layer], &[PALETTE.to_vec()], BACKDROP),
                    minimap: None,
                    layer: None,
                    has_lower_chrome: false,
                })
            }
        }
    }

    /// Draws the top screen with the leader's sprite `anim` at tile `cell`, `sub` pixels off
    /// the tile's centre (a walk's offset, `walk::Walk::pose`). The floor scrolls so that point
    /// is at the leader's place on screen. `leader_mark` and each figure's mark are drawn over the
    /// sprites. Does nothing for the placeholder.
    pub fn draw(
        &mut self,
        data: &FloorData,
        (anim, image): (&AnimPlayer, Option<SpriteImage>),
        cell: (i32, i32),
        sub: (i32, i32),
        figures: &[Figure],
        leader_mark: Option<MonsterMark>,
    ) {
        let Some(layer) = self.layer.as_mut() else {
            return;
        };
        let camera = follow(cell, sub);
        // The layer wraps, so a scroll past its edge shows the far side of the floor.
        (layer.scroll_x, layer.scroll_y) = camera.scroll;
        let at = sprite_origin(camera.sprite_origin, anim.step());
        // The leader is first in OAM order, then the monsters.
        let mut sprites: Vec<PlacedSprite<'_>> = image
            .iter()
            .map(|image| PlacedSprite { image, at })
            .collect();
        for f in figures {
            let tile = camera.to_screen(entity_pixel(f.cell, (0, 0)));
            sprites.push(PlacedSprite {
                image: &f.image,
                at: (tile.0 + f.offset.0, tile.1 + f.offset.1),
            });
        }
        self.frame = compose_with_sprites(
            std::slice::from_ref(&*layer),
            &data.tileset.palettes,
            BACKDROP,
            &sprites,
        );
        if let Some(mark) = leader_mark {
            stamp(&mut self.frame, camera.sprite_origin, mark);
        }
        for f in figures {
            if let Some(mark) = f.mark {
                let tile = camera.to_screen(entity_pixel(f.cell, (0, 0)));
                stamp(
                    &mut self.frame,
                    (tile.0 + f.offset.0, tile.1 + f.offset.1),
                    mark,
                );
            }
        }
    }

    /// Applies fog-of-war shading over `self.frame` around the leader at `cell` + `sub` offset.
    pub fn apply_fog(&mut self, floor: &Floor, cell: (i32, i32), sub: (i32, i32), darkness: u8) {
        apply_fog_of_war(&mut self.frame, floor, &follow(cell, sub), cell, darkness);
    }

    /// Whether `self.minimap` already includes the ROM touch panel and translucent log box.
    #[must_use]
    pub fn has_lower_chrome(&self) -> bool {
        self.has_lower_chrome
    }

    /// Draws the authentic top-screen status bar (`B1F Lv N HP cur/max [bar]`) onto `self.frame`.
    pub fn draw_status_hud(&mut self, data: &FloorData, status: &Status) {
        if let Some(tiles) = &data.lower_tiles {
            draw_status(&mut self.frame, tiles, status);
        }
    }

    /// Re-renders the lower-screen minimap with live team, enemy, item, and stairs markers,
    /// plus the ROM touch panel and translucent message log box when `lower_tiles` is loaded.
    #[allow(clippy::too_many_arguments)]
    pub fn update_minimap(
        &mut self,
        floor: &Floor,
        data: &FloorData,
        team: &[Monster],
        wild: &[Monster],
        items: &[Option<FloorItem>],
        stairs: Option<(i16, i16)>,
        log_canvas: Option<&Canvas>,
    ) {
        let Some(mut frame) = render_live_minimap(
            floor,
            &data.patterns,
            &data.minimap_palette,
            team,
            wild,
            items,
            stairs,
        ) else {
            return;
        };
        if let Some(tiles) = &data.lower_tiles {
            draw_panel(&mut frame, tiles);
            if let Some(canvas) = log_canvas {
                draw_log_box(&mut frame, tiles, canvas);
            }
            self.has_lower_chrome = true;
        } else {
            self.has_lower_chrome = false;
        }
        self.minimap = Some(frame);
    }
}

/// Renders the minimap onto a fresh backdrop frame with live team, wild, item, and stairs markers.
fn render_live_minimap(
    floor: &Floor,
    patterns: &Patterns,
    palette: &Palette,
    team: &[Monster],
    wild: &[Monster],
    items: &[Option<FloorItem>],
    stairs: Option<(i16, i16)>,
) -> Option<Frame> {
    let mut grid = Vec::with_capacity(COLS * ROWS);
    for y in 0..ROWS {
        for x in 0..COLS {
            let mut terrain = floor.tile(x as i32, y as i32)?.terrain;
            if stairs == Some((x as i16, y as i16)) {
                terrain |= 0x200;
            }
            grid.push(Cell {
                terrain,
                flags: 1,
                monster: None,
                object: None,
            });
        }
    }
    for (idx, m) in team.iter().enumerate() {
        if !m.visible {
            continue;
        }
        let (mx, my) = (m.pos.0 as usize, m.pos.1 as usize);
        if mx < COLS && my < ROWS {
            grid[my * COLS + mx].monster = Some(MinimapMonster {
                kind: 1,
                visible: true,
                info: MonsterInfo {
                    species: 0,
                    status: 0,
                    hostile: 0,
                    leader: u8::from(idx == 0 || m.info.is_team_leader),
                },
            });
        }
    }
    for m in wild {
        if !m.visible {
            continue;
        }
        let (mx, my) = (m.pos.0 as usize, m.pos.1 as usize);
        if mx < COLS && my < ROWS {
            grid[my * COLS + mx].monster = Some(MinimapMonster {
                kind: 1,
                visible: true,
                info: MonsterInfo {
                    species: 0,
                    status: 0,
                    hostile: 1,
                    leader: 0,
                },
            });
        }
    }
    for item in items.iter().flatten() {
        let (ix, iy) = (item.pos.0 as usize, item.pos.1 as usize);
        if ix < COLS && iy < ROWS {
            grid[iy * COLS + ix].object = Some(MinimapObject {
                kind: 3,
                trap_id: 0,
                flag20: true,
            });
        }
    }
    let settings = Settings {
        layout: LAYOUT,
        dungeon_special: false,
        show_monsters: true,
        leader_white: true,
        no_entities: false,
        known_all: true,
        items_visible: true,
        traps_visible: false,
        marked: false,
        stairs_unknown: true,
        blank: false,
        enabled: true,
    };
    let canvas = render(patterns, &grid, &settings).canvas;
    let image = tile_sheet(&canvas, Depth::Bpp4, CANVAS_COLS).ok()?;
    let mut frame = Frame::filled(BACKDROP);
    for y in 0..image.height {
        for x in 0..image.width {
            let Some((_, c)) = image.pixels[y * image.width + x] else {
                continue;
            };
            if c == 0 {
                continue;
            }
            let colour = palette.get(usize::from(c))?;
            let at = ((MINIMAP_AT.1 + y) * SCREEN_WIDTH as usize + MINIMAP_AT.0 + x) * 4;
            frame.pixels[at..at + 4].copy_from_slice(colour);
        }
    }
    Some(frame)
}

/// Shades tiles outside the leader's current sight radius or room when `darkness > 0`
/// (`docs/re/visibility.md`). Discovered tiles outside current sight are dimmed; undiscovered
/// tiles are blacked out.
pub fn apply_fog_of_war(
    frame: &mut Frame,
    floor: &Floor,
    camera: &Camera,
    leader_cell: (i32, i32),
    darkness: u8,
) {
    if darkness == 0 {
        return;
    }
    let radius = corridor_range(darkness);
    let leader_room = floor
        .tile(leader_cell.0, leader_cell.1)
        .map_or(NO_ROOM, |t| t.room);
    let in_room = leader_room != NO_ROOM && leader_room != ANCHOR_ROOM;

    for py in 0..SCREEN_HEIGHT {
        let wy = camera.scroll.1 + py as i32;
        let ty = wy.div_euclid(CELL);
        for px in 0..SCREEN_WIDTH {
            let wx = camera.scroll.0 + px as i32;
            let tx = wx.div_euclid(CELL);

            let near_leader =
                (tx - leader_cell.0).abs() <= radius && (ty - leader_cell.1).abs() <= radius;
            let same_room_or_border = in_room
                && (-1..=1).any(|dy| {
                    (-1..=1).any(|dx| {
                        floor
                            .tile(tx + dx, ty + dy)
                            .is_some_and(|t| t.room == leader_room)
                    })
                });
            if near_leader || same_room_or_border {
                continue;
            }

            let revealed = floor
                .tile(tx, ty)
                .is_some_and(|t| (t.spawn_or_visibility & REVEALED_BIT) != 0);
            let idx = ((py * SCREEN_WIDTH + px) * 4) as usize;
            if revealed {
                frame.pixels[idx] /= 3;
                frame.pixels[idx + 1] /= 3;
                frame.pixels[idx + 2] /= 3;
            } else {
                frame.pixels[idx..idx + 4].copy_from_slice(&[8, 8, 16, 255]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};

    #[test]
    fn the_seed_builds_the_same_floor_every_time() {
        let a = first_floor(SEED, None).expect("the fixed seed generates");
        let b = first_floor(SEED, None).expect("the fixed seed generates");
        assert_eq!(a, b);
    }

    #[test]
    fn the_frame_draws_each_visible_cell_in_its_terrain_colour() {
        let (floor, _) = first_floor(SEED, None).expect("the fixed seed generates");
        let d = Dungeon::new(&floor, None).expect("the placeholder draws");
        let mut floor_cells = 0;
        for cy in 0..SCREEN_HEIGHT / 8 {
            for cx in 0..SCREEN_WIDTH / 8 {
                let terrain = floor
                    .tile(cx as i32, cy as i32)
                    .expect("in the map")
                    .terrain;
                let expect = PALETTE[match terrain & 3 {
                    0 => 1,
                    1 => 3,
                    _ => 2,
                }];
                floor_cells += usize::from(expect == PALETTE[3]);
                let got = d.frame.get(cx * 8 + 4, cy * 8 + 4);
                assert_eq!(got, expect, "cell ({cx}, {cy})");
            }
        }
        assert!(floor_cells > 0, "the visible part has open ground");
    }

    #[test]
    fn an_unset_leader_is_an_error_and_the_placeholder_has_no_minimap() {
        assert_eq!(leader_cell((-1, -1)), None);
        assert_eq!(leader_cell((-1, 5)), None);
        assert_eq!(leader_cell((WIDTH as i16, 0)), None);
        assert_eq!(leader_cell((20, 25)), Some((20, 25)));
        let (floor, _) = first_floor(SEED, None).expect("generates");
        let placeholder = Dungeon::new(&floor, None).expect("draws");
        assert!(placeholder.layer.is_none());
        assert!(
            placeholder.minimap.is_none(),
            "no minimap without the ROM's patterns"
        );
    }
}

#[cfg(test)]
mod rom_tests {
    use super::*;
    use rescue_render::camera::LEADER_SCREEN;
    use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};
    use rescue_sim::floor::layout_fnv1a;

    /// The natural floor drawn with the leader idle on `cell`.
    fn idle_at(data: &FloorData, cell: (i16, i16)) -> (Dungeon, AnimPlayer) {
        let (floor, _) = first_floor(SEED, Some(data)).expect("the natural floor builds");
        let mut view = Dungeon::new(&floor, Some(data)).expect("the natural floor draws");
        let anim = data
            .leader_anim(IDLE_GROUP, Direction::Down)
            .expect("the idle pose");
        view.draw(
            data,
            (&anim, data.leader_image(&anim)),
            (i32::from(cell.0), i32::from(cell.1)),
            (0, 0),
            &[],
            None,
        );
        (view, anim)
    }

    rescue_tests::rom_test! {
        /// The first floor from the ROM: layout 1 on the natural seed and on the boot seed
        /// `0x1234_5678`, with the layout hashes of `ORACLE_FLOORS` (`floor.rs`, the layout 1
        /// rows of those seeds). The leader is the natural run's stairs A, (20, 25), and the
        /// camera centres it (#400 P4).
        fn first_floor_matches_the_oracle_and_centres_the_leader(rom) {
            let data = FloorData::from_rom(&rom.read(), DEFAULT_DUNGEON, DEFAULT_FLOOR, DEFAULT_SPECIES)
                .expect("the first floor loads");
            assert_eq!(data.tileset_no, 14, "tileset of the first floor");
            assert_eq!(data.props.layout, 1, "layout of the first floor");

            let (natural, leader) = first_floor(SEED, Some(&data)).expect("the natural floor builds");
            assert_eq!(layout_fnv1a(&natural), 0xf56d_01ac_d18e_338a, "natural seed");
            let (boot, _) = first_floor(0x1234_5678, Some(&data)).expect("the boot-seed floor builds");
            assert_eq!(layout_fnv1a(&boot), 0xeb41_617f_5f54_1eec, "seed 0x12345678");

            assert_eq!(leader, (20, 25), "stairs A of the natural floor");
            let (view, _) = idle_at(&data, leader);
            let layer = view.layer.as_ref().expect("the ROM floor has a layer");
            assert_eq!((layer.scroll_x, layer.scroll_y), (364, 508));
        }
    }

    rescue_tests::rom_test! {
        /// A walk's pixel offset moves the scroll by the same amount (#347 P2): the camera
        /// follows the drawn sprite.
        fn the_camera_follows_the_drawn_sprite(rom) {
            let data = FloorData::from_rom(&rom.read(), DEFAULT_DUNGEON, DEFAULT_FLOOR, DEFAULT_SPECIES)
                .expect("the first floor loads");
            let (mut view, anim) = idle_at(&data, (20, 25));
            let rest = view.layer.as_ref().map(|l| (l.scroll_x, l.scroll_y));
            view.draw(&data, (&anim, data.leader_image(&anim)), (20, 25), (5, -3), &[], None);
            let moved = view.layer.as_ref().map(|l| (l.scroll_x, l.scroll_y));
            assert_eq!(moved, rest.map(|(x, y)| (x + 5, y - 3)));
        }
    }

    rescue_tests::rom_test! {
        /// The natural-seed frame has no backdrop or black pixel: the floor is drawn in its
        /// tile colours. Black dots came from the PX control-index 1/5 bug (#403 P1). The
        /// leader's own pixels are left out: its palette has black (its sprite is checked in
        /// `leader_sprite_and_minimap_are_drawn`).
        fn natural_frame_has_no_backdrop_or_black_pixel(rom) {
            let data = FloorData::from_rom(&rom.read(), DEFAULT_DUNGEON, DEFAULT_FLOOR, DEFAULT_SPECIES)
                .expect("the first floor loads");
            let (natural, anim) = idle_at(&data, (20, 25));
            let sprite = data.leader_image(&anim).expect("the idle frame");
            let at = sprite_origin(LEADER_SCREEN, anim.step());
            for y in 0..SCREEN_HEIGHT {
                for x in 0..SCREEN_WIDTH {
                    let (lx, ly) = (x as i32 - at.0 - sprite.left, y as i32 - at.1 - sprite.top);
                    let on_leader = (0..sprite.width as i32).contains(&lx)
                        && (0..sprite.height as i32).contains(&ly)
                        && sprite.pixels[ly as usize * sprite.width + lx as usize].is_some();
                    if on_leader {
                        continue;
                    }
                    let p = natural.frame.get(x, y);
                    assert!(p != BACKDROP && p != [0, 0, 0, 255], "pixel ({x}, {y}) is {p:?}");
                }
            }
        }
    }

    #[test]
    fn fog_of_war_keeps_leader_bright_and_dims_distant_tiles() {
        let (mut floor, _) = first_floor(SEED, None).expect("floor generates");
        let leader = (10, 10);
        if let Some(t) = floor.tile_mut(10, 10) {
            t.room = NO_ROOM;
            t.spawn_or_visibility |= REVEALED_BIT;
        }
        let camera = follow(leader, (0, 0));
        let mut frame = Frame::filled([200, 180, 160, 255]);
        apply_fog_of_war(&mut frame, &floor, &camera, leader, 1);
        // Leader's screen position stays bright.
        assert_eq!(frame.get(128, 108), [200, 180, 160, 255]);
        // Far corner (5 tiles left/up from leader) is blackened when unrevealed.
        assert_eq!(frame.get(0, 0), [8, 8, 16, 255]);
    }

    rescue_tests::rom_test! {
        /// One frame from the ROM (#334): the leader's sprite is on the top screen at its
        /// place, each opaque pixel in its own colour where the floor's layer does not cover
        /// it, and the lower screen has the minimap drawn on the backdrop.
        fn leader_sprite_and_minimap_are_drawn(rom) {
            let data = FloorData::from_rom(&rom.read(), DEFAULT_DUNGEON, DEFAULT_FLOOR, DEFAULT_SPECIES)
                .expect("the first floor loads");
            let (d, anim) = idle_at(&data, (20, 25));
            let sprite = data.leader_image(&anim).expect("the idle frame");
            let at = sprite_origin(LEADER_SCREEN, anim.step());
            let mut opaque = 0;
            for y in 0..sprite.height {
                for x in 0..sprite.width {
                    let Some((colour, _)) = sprite.pixels[y * sprite.width + x] else {
                        continue;
                    };
                    let px = at.0 + sprite.left + x as i32;
                    let py = at.1 + sprite.top + y as i32;
                    if !(0..256).contains(&px) || !(0..192).contains(&py) {
                        continue;
                    }
                    opaque += 1;
                    assert_eq!(d.frame.get(px as u32, py as u32), colour, "sprite pixel ({px}, {py})");
                }
            }
            assert!(opaque > 0, "the leader sprite has pixels on screen");

            let lower = d.minimap.expect("the ROM floor has a minimap");
            let drawn = lower.pixels.chunks_exact(4).filter(|p| *p != BACKDROP).count();
            assert!(drawn > 0, "the minimap is drawn on the lower screen");
        }
    }

    #[test]
    fn live_minimap_renders_leader_wild_item_and_stairs_markers() {
        let floor = Floor::new();
        let mut words = Vec::with_capacity(768);
        for p in 0..768usize {
            let nibble = (p & 15) as u32;
            let fill = nibble * 0x1111_1111;
            let mut w = [0u32; 16];
            for r in 0..8 {
                w[r * 2] = 0;
                w[r * 2 + 1] = fill;
            }
            words.push(w);
        }
        let patterns = Patterns::from_words(words);
        let palette: Palette = (0..16)
            .map(|i| [i as u8 * 16, i as u8 * 10, 40, 255])
            .collect();
        let leader = crate::app::leader_monster((4, 4), 25);
        let mut wild = crate::app::leader_monster((6, 4), 16);
        wild.info.is_team_leader = false;
        let item = FloorItem {
            pos: (8, 4),
            item: rescue_sim::items::Item::new(1, 1),
        };
        let frame_a = render_live_minimap(
            &floor,
            &patterns,
            &palette,
            std::slice::from_ref(&leader),
            std::slice::from_ref(&wild),
            &[Some(item)],
            Some((10, 4)),
        )
        .expect("minimap frame");
        let mut moved_leader = leader;
        moved_leader.pos = (5, 5);
        let frame_b = render_live_minimap(
            &floor,
            &patterns,
            &palette,
            &[moved_leader],
            &[wild],
            &[Some(item)],
            Some((10, 4)),
        )
        .expect("minimap frame");
        assert_ne!(
            frame_a, frame_b,
            "minimap should reflect updated leader position"
        );
    }

    #[test]
    fn load_fixed_room_data_rejects_malformed_rom_without_panicking() {
        assert!(load_fixed_room_data(&[]).is_err());
        assert!(load_fixed_room_data(&[0xBB; 512]).is_err());
    }

    #[test]
    fn story_boss_info_identifies_story_boss_floors() {
        let (sp, pre, post) = story_boss_info(17, 34).expect("Sky Tower summit");
        assert_eq!(sp, 384);
        assert!(pre.contains("Rayquaza"));
        assert!(post.contains("Rayquaza"));
        assert!(story_boss_info(0, 1).is_none());
    }
}
