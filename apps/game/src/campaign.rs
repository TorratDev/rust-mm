//! Full campaign progression, personality quiz, ground mode maps/NPCs/exits, Pelipper job
//! board, and town facilities (#695):
//! - Personality quiz -> starter + partner -> Rescue Team initialization.
//! - Ground mode (`docs/re/ground-mode.md`): Team Base, Base Outside, Pokémon Square, Pelipper
//!   Post Office, Makuhita Dojo, Luminous Cave, and Friend Area visits.
//! - Story chapters (`Tiny Woods` through `Sky Tower` credits and post-game chapters).
//! - Town facilities: Kangaskhan Storage, Felicity Bank, Kecleon Shop, Link Shop, Pelipper Post
//!   Office, Makuhita Dojo, Luminous Cave, and Wigglytuff Friend Areas.

use std::collections::BTreeMap;

use rescue_formats::script::ScriptCommand;
use rescue_platform::audio::{AudioCommand, BgmId, SfxId};
use rescue_platform::{ButtonState, DsButton};
use rescue_render::bg::{Frame, compose};
use rescue_render::sprite::{PlacedSprite, SpriteImage, compose_with_sprites};
use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};
use rescue_sim::campaign_missions::{JobBoard, JobRecord, MailType};
use rescue_sim::items::{BAG_SLOTS, Bag, Item};
use rescue_sim::missions::{points_to_next_rank, rank_name, rescue_team_rank};
use rescue_sim::progression::{FRIEND_AREA_COUNT, Progression, RosterMember};
use rescue_sim::rng::GlobalRng;
use rescue_sim::script::vars::{ComputedVars, VAR_DUNGEON_CLEAR_LIST, VAR_SCENARIO_MAIN};
use rescue_sim::script::vm::{ScriptEvent, ScriptId, ScriptLibrary, ScriptProgram, ScriptVm};
use rescue_sim::state::MoveSlot;
use rescue_sim::story::{DungeonResult, StoryState};

use crate::campaign_art::{CampaignArt, RomQuizData, StarterProfile, load_starter_profile};
use crate::dungeon::IDLE_GROUP;
use crate::game_data::GameData;
use crate::scripts::GroundPlacementLibrary;
use crate::text::{GameText, TextVars};

/// Campaign story chapter definition (main story 0..13 + post-game 13..).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChapterSpec {
    pub chapter: u8,
    pub dungeon_id: u8,
    pub floor_goal: u8,
    pub title: &'static str,
    pub triggers_credits: bool,
}

/// Main campaign chapters through Sky Tower credits plus post-game dungeons.
pub const CAMPAIGN_CHAPTERS: &[ChapterSpec] = &[
    ChapterSpec {
        chapter: 0,
        dungeon_id: 0,
        floor_goal: 3,
        title: "Tiny Woods",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 1,
        dungeon_id: 1,
        floor_goal: 5,
        title: "Thunderwave Cave",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 2,
        dungeon_id: 2,
        floor_goal: 9,
        title: "Mt. Steel",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 3,
        dungeon_id: 3,
        floor_goal: 13,
        title: "Sinister Woods",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 4,
        dungeon_id: 4,
        floor_goal: 11,
        title: "Silent Chasm",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 5,
        dungeon_id: 5,
        floor_goal: 10,
        title: "Mt. Thunder",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 6,
        dungeon_id: 7,
        floor_goal: 13,
        title: "Great Canyon",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 7,
        dungeon_id: 9,
        floor_goal: 14,
        title: "Lapis Cave",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 8,
        dungeon_id: 10,
        floor_goal: 15,
        title: "Mt. Blaze",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 9,
        dungeon_id: 12,
        floor_goal: 14,
        title: "Frosty Forest",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 10,
        dungeon_id: 14,
        floor_goal: 20,
        title: "Mt. Freeze",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 11,
        dungeon_id: 16,
        floor_goal: 26,
        title: "Magma Cavern",
        triggers_credits: false,
    },
    ChapterSpec {
        chapter: 12,
        dungeon_id: 17,
        floor_goal: 34,
        title: "Sky Tower",
        triggers_credits: true,
    },
    ChapterSpec {
        chapter: 13,
        dungeon_id: 18,
        floor_goal: 40,
        title: "Stormy Sea (Post-Game)",
        triggers_credits: false,
    },
];

/// Ground maps in the campaign world (`docs/re/ground-mode.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GroundMap {
    TeamBase,
    BaseOutside,
    TownSquare,
    PelipperPostOffice,
    MakuhitaDojo,
    LuminousCave,
    FriendArea(usize),
}

impl GroundMap {
    #[must_use]
    pub const fn id(self) -> u16 {
        match self {
            GroundMap::TeamBase => 13,
            GroundMap::BaseOutside => 9,
            GroundMap::TownSquare => 1,
            GroundMap::PelipperPostOffice => 2,
            GroundMap::MakuhitaDojo => 14,
            GroundMap::LuminousCave => 15,
            GroundMap::FriendArea(a) => 20 + a as u16,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            GroundMap::TeamBase => "Rescue Team Base",
            GroundMap::BaseOutside => "Base Exterior",
            GroundMap::TownSquare => "Town Square",
            GroundMap::PelipperPostOffice => "Pelipper Post Office",
            GroundMap::MakuhitaDojo => "Makuhita Dojo",
            GroundMap::LuminousCave => "Luminous Cave",
            GroundMap::FriendArea(_) => "Friend Area",
        }
    }
}

/// Interactive NPC / object target in a Ground Mode map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NpcAction {
    PartnerChat,
    Mailbox,
    AdventureExit,
    Facility(FacilityKind),
    TeamRoster,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroundNpc {
    pub x: i32,
    pub y: i32,
    pub label: &'static str,
    pub action: NpcAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroundExit {
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
    pub target_map: GroundMap,
    pub spawn_x: i32,
    pub spawn_y: i32,
}

/// Ground player position, active map, and step-on cooldown (`docs/re/ground-mode.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroundWorld {
    pub map: GroundMap,
    pub player_x: i32,
    pub player_y: i32,
    pub facing: u8,
    pub last_exit_idx: Option<usize>,
}

impl Default for GroundWorld {
    fn default() -> Self {
        Self {
            map: GroundMap::TeamBase,
            player_x: 128,
            player_y: 96,
            facing: 0,
            last_exit_idx: None,
        }
    }
}

impl GroundWorld {
    #[must_use]
    pub fn npcs(&self) -> Vec<GroundNpc> {
        match self.map {
            GroundMap::TeamBase => vec![GroundNpc {
                x: 104,
                y: 80,
                label: "Partner",
                action: NpcAction::PartnerChat,
            }],
            GroundMap::BaseOutside => vec![
                GroundNpc {
                    x: 84,
                    y: 96,
                    label: "Mailbox",
                    action: NpcAction::Mailbox,
                },
                GroundNpc {
                    x: 204,
                    y: 96,
                    label: "Dungeon Trail",
                    action: NpcAction::AdventureExit,
                },
            ],
            GroundMap::TownSquare => vec![
                GroundNpc {
                    x: 56,
                    y: 72,
                    label: "Kangaskhan",
                    action: NpcAction::Facility(FacilityKind::KangaskhanStorage),
                },
                GroundNpc {
                    x: 104,
                    y: 72,
                    label: "Persian Bank",
                    action: NpcAction::Facility(FacilityKind::FelicityBank),
                },
                GroundNpc {
                    x: 152,
                    y: 72,
                    label: "Kecleon Shop",
                    action: NpcAction::Facility(FacilityKind::KecleonShop),
                },
                GroundNpc {
                    x: 200,
                    y: 72,
                    label: "Gulpin Link",
                    action: NpcAction::Facility(FacilityKind::LinkShop),
                },
                GroundNpc {
                    x: 128,
                    y: 124,
                    label: "Wigglytuff",
                    action: NpcAction::Facility(FacilityKind::WigglytuffClub),
                },
            ],
            GroundMap::PelipperPostOffice => vec![GroundNpc {
                x: 128,
                y: 68,
                label: "Bulletin Board",
                action: NpcAction::Facility(FacilityKind::PelipperBoard),
            }],
            GroundMap::MakuhitaDojo => vec![GroundNpc {
                x: 128,
                y: 72,
                label: "Makuhita",
                action: NpcAction::Facility(FacilityKind::MakuhitaDojo),
            }],
            GroundMap::LuminousCave => vec![GroundNpc {
                x: 128,
                y: 68,
                label: "Luminous Voice",
                action: NpcAction::Facility(FacilityKind::LuminousCave),
            }],
            GroundMap::FriendArea(_) => vec![GroundNpc {
                x: 128,
                y: 80,
                label: "Team Assembly",
                action: NpcAction::TeamRoster,
            }],
        }
    }

    #[must_use]
    pub fn exits(&self) -> Vec<GroundExit> {
        match self.map {
            GroundMap::TeamBase => vec![GroundExit {
                x1: 116,
                y1: 156,
                x2: 140,
                y2: 176,
                target_map: GroundMap::BaseOutside,
                spawn_x: 128,
                spawn_y: 60,
            }],
            GroundMap::BaseOutside => vec![
                GroundExit {
                    x1: 116,
                    y1: 24,
                    x2: 140,
                    y2: 44,
                    target_map: GroundMap::TeamBase,
                    spawn_x: 128,
                    spawn_y: 140,
                },
                GroundExit {
                    x1: 216,
                    y1: 120,
                    x2: 240,
                    y2: 152,
                    target_map: GroundMap::TownSquare,
                    spawn_x: 36,
                    spawn_y: 100,
                },
            ],
            GroundMap::TownSquare => vec![
                GroundExit {
                    x1: 8,
                    y1: 84,
                    x2: 28,
                    y2: 120,
                    target_map: GroundMap::BaseOutside,
                    spawn_x: 200,
                    spawn_y: 136,
                },
                GroundExit {
                    x1: 216,
                    y1: 84,
                    x2: 244,
                    y2: 120,
                    target_map: GroundMap::PelipperPostOffice,
                    spawn_x: 40,
                    spawn_y: 100,
                },
                GroundExit {
                    x1: 108,
                    y1: 156,
                    x2: 148,
                    y2: 176,
                    target_map: GroundMap::MakuhitaDojo,
                    spawn_x: 128,
                    spawn_y: 140,
                },
                GroundExit {
                    x1: 108,
                    y1: 20,
                    x2: 148,
                    y2: 40,
                    target_map: GroundMap::LuminousCave,
                    spawn_x: 128,
                    spawn_y: 140,
                },
            ],
            GroundMap::PelipperPostOffice => vec![GroundExit {
                x1: 8,
                y1: 84,
                x2: 28,
                y2: 120,
                target_map: GroundMap::TownSquare,
                spawn_x: 200,
                spawn_y: 100,
            }],
            GroundMap::MakuhitaDojo => vec![GroundExit {
                x1: 108,
                y1: 156,
                x2: 148,
                y2: 176,
                target_map: GroundMap::TownSquare,
                spawn_x: 128,
                spawn_y: 140,
            }],
            GroundMap::LuminousCave => vec![GroundExit {
                x1: 108,
                y1: 156,
                x2: 148,
                y2: 176,
                target_map: GroundMap::TownSquare,
                spawn_x: 128,
                spawn_y: 52,
            }],
            GroundMap::FriendArea(_) => vec![GroundExit {
                x1: 108,
                y1: 156,
                x2: 148,
                y2: 176,
                target_map: GroundMap::TownSquare,
                spawn_x: 128,
                spawn_y: 136,
            }],
        }
    }

    /// Returns NPCs for the current map, preferring ROM sector placements when available.
    #[must_use]
    pub fn npcs_for(&self, placements: &GroundPlacementLibrary) -> Vec<GroundNpc> {
        let fallback = self.npcs();
        let Some(sec) = placements.get(self.map.id(), 0, 0) else {
            return fallback;
        };
        let mut out = Vec::new();
        for actor in &sec.actors {
            if let Some((label, action)) = map_sector_actor_action(self.map, actor.kind) {
                out.push(GroundNpc {
                    x: i32::from(actor.x).clamp(24, 232),
                    y: i32::from(actor.y).clamp(28, 164),
                    label,
                    action,
                });
            }
        }
        for obj in &sec.objects {
            if let Some((label, action)) = map_sector_object_action(self.map, obj.kind) {
                out.push(GroundNpc {
                    x: i32::from(obj.x).clamp(24, 232),
                    y: i32::from(obj.y).clamp(28, 164),
                    label,
                    action,
                });
            }
        }
        if out.is_empty() { fallback } else { out }
    }

    /// Returns exits for the current map, preferring ROM sector event regions when available.
    #[must_use]
    pub fn exits_for(&self, placements: &GroundPlacementLibrary) -> Vec<GroundExit> {
        let fallback = self.exits();
        let Some(sec) = placements.get(self.map.id(), 0, 0) else {
            return fallback;
        };
        let mut out = Vec::new();
        for ev in &sec.events {
            if ev.width > 0
                && ev.height > 0
                && let Some(target_map) = ground_map_from_id(ev.kind as i16)
                && target_map != self.map
            {
                let x1 = i32::from(ev.x).clamp(8, 240);
                let y1 = i32::from(ev.y).clamp(16, 176);
                let x2 = (x1 + i32::from(ev.width) * 8).clamp(x1 + 8, 248);
                let y2 = (y1 + i32::from(ev.height) * 8).clamp(y1 + 8, 184);
                out.push(GroundExit {
                    x1,
                    y1,
                    x2,
                    y2,
                    target_map,
                    spawn_x: 128,
                    spawn_y: 96,
                });
            }
        }
        if out.is_empty() { fallback } else { out }
    }

    /// Moves the player 2 px/frame (walk) or 4 px/frame (B held) using ROM sector placements
    /// when loaded, returning any interacted NPC action.
    pub fn step_input_with_placements(
        &mut self,
        held: ButtonState,
        pressed: ButtonState,
        placements: &GroundPlacementLibrary,
    ) -> Option<NpcAction> {
        let mut dx = 0i32;
        let mut dy = 0i32;
        if held.is_held(DsButton::Left) {
            dx -= 1;
        }
        if held.is_held(DsButton::Right) {
            dx += 1;
        }
        if held.is_held(DsButton::Up) {
            dy -= 1;
        }
        if held.is_held(DsButton::Down) {
            dy += 1;
        }
        let speed = if held.is_held(DsButton::B) { 4 } else { 2 };
        if dx != 0 || dy != 0 {
            self.player_x = (self.player_x + dx * speed).clamp(16, 240);
            self.player_y = (self.player_y + dy * speed).clamp(24, 172);
            self.facing = match (dx, dy) {
                (0, 1) => 0,
                (1, 1) => 1,
                (1, 0) => 2,
                (1, -1) => 3,
                (0, -1) => 4,
                (-1, -1) => 5,
                (-1, 0) => 6,
                _ => 7,
            };
        }

        let exits = self.exits_for(placements);
        let hit_exit = exits.iter().position(|e| {
            self.player_x >= e.x1
                && self.player_x <= e.x2
                && self.player_y >= e.y1
                && self.player_y <= e.y2
        });
        if let Some(idx) = hit_exit {
            if self.last_exit_idx != Some(idx) {
                let target = exits[idx];
                self.map = target.target_map;
                self.player_x = target.spawn_x;
                self.player_y = target.spawn_y;
                self.last_exit_idx = None;
                return None;
            }
        } else {
            self.last_exit_idx = None;
        }

        if pressed.is_held(DsButton::A) {
            let mut best: Option<(i32, NpcAction)> = None;
            for npc in self.npcs_for(placements) {
                let dist = (self.player_x - npc.x).abs() + (self.player_y - npc.y).abs();
                if dist <= 32 && best.is_none_or(|(d, _)| dist < d) {
                    best = Some((dist, npc.action));
                }
            }
            if let Some((_, act)) = best {
                return Some(act);
            }
        }
        None
    }
}

fn map_sector_actor_action(map: GroundMap, kind: i16) -> Option<(&'static str, NpcAction)> {
    match (map, kind) {
        (GroundMap::TeamBase, 1 | 2) => Some(("Partner", NpcAction::PartnerChat)),
        (GroundMap::TownSquare, 115) => Some((
            "Kangaskhan",
            NpcAction::Facility(FacilityKind::KangaskhanStorage),
        )),
        (GroundMap::TownSquare, 53) => Some((
            "Persian Bank",
            NpcAction::Facility(FacilityKind::FelicityBank),
        )),
        (GroundMap::TownSquare, 377) => Some((
            "Kecleon Shop",
            NpcAction::Facility(FacilityKind::KecleonShop),
        )),
        (GroundMap::TownSquare, 341) => {
            Some(("Gulpin Link", NpcAction::Facility(FacilityKind::LinkShop)))
        }
        (GroundMap::TownSquare, 40) => Some((
            "Wigglytuff",
            NpcAction::Facility(FacilityKind::WigglytuffClub),
        )),
        (GroundMap::PelipperPostOffice, 304) => {
            Some(("Pelipper", NpcAction::Facility(FacilityKind::PelipperBoard)))
        }
        (GroundMap::MakuhitaDojo, 321) => {
            Some(("Makuhita", NpcAction::Facility(FacilityKind::MakuhitaDojo)))
        }
        _ => None,
    }
}

fn map_sector_object_action(map: GroundMap, kind: i16) -> Option<(&'static str, NpcAction)> {
    match (map, kind) {
        (GroundMap::BaseOutside, 13) => Some(("Mailbox", NpcAction::Mailbox)),
        (GroundMap::BaseOutside, 14) => Some(("Dungeon Trail", NpcAction::AdventureExit)),
        (GroundMap::PelipperPostOffice, 15) => Some((
            "Bulletin Board",
            NpcAction::Facility(FacilityKind::PelipperBoard),
        )),
        (GroundMap::LuminousCave, 16) => Some((
            "Luminous Cave",
            NpcAction::Facility(FacilityKind::LuminousCave),
        )),
        (GroundMap::FriendArea(_), _) => Some(("Team Roster", NpcAction::TeamRoster)),
        _ => None,
    }
}

/// Town facility kinds in Pokémon Square, Pelipper Post Office, Dojo, and Luminous Cave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacilityKind {
    KangaskhanStorage,
    FelicityBank,
    KecleonShop,
    LinkShop,
    PelipperBoard,
    MakuhitaDojo,
    LuminousCave,
    WigglytuffClub,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FacilityMenu {
    pub kind: FacilityKind,
    pub cursor: usize,
    pub sub_mode: u8,
    pub amount: u32,
    pub status: String,
}

impl FacilityMenu {
    #[must_use]
    pub fn new(kind: FacilityKind) -> Self {
        Self {
            kind,
            cursor: 0,
            sub_mode: 0,
            amount: 100,
            status: String::from("Select an action (A = Confirm, L/R = Mode, B = Exit)"),
        }
    }
}

/// Minimal primary type for retail partner type-filtering (`0206C978`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StarterType {
    Normal,
    Fire,
    Water,
    Grass,
    Electric,
    Fighting,
    Ground,
}

/// Starter / partner species metadata for the personality quiz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeciesInfo {
    pub id: u16,
    pub name: &'static str,
    pub primary_type: StarterType,
}

/// The 13 personality natures in Blue Rescue Team (`0206C394`, `p7-quiz-and-starter.md`).
const NATURE_NAMES: [&str; 13] = [
    "Hardy", "Docile", "Brave", "Jolly", "Impish", "Naive", "Timid", "Hasty", "Sassy", "Calm",
    "Relaxed", "Lonely", "Quirky",
];

const BULBASAUR: SpeciesInfo = SpeciesInfo {
    id: 1,
    name: "Bulbasaur",
    primary_type: StarterType::Grass,
};
const CHARMANDER: SpeciesInfo = SpeciesInfo {
    id: 4,
    name: "Charmander",
    primary_type: StarterType::Fire,
};
const SQUIRTLE: SpeciesInfo = SpeciesInfo {
    id: 7,
    name: "Squirtle",
    primary_type: StarterType::Water,
};
const PIKACHU: SpeciesInfo = SpeciesInfo {
    id: 25,
    name: "Pikachu",
    primary_type: StarterType::Electric,
};
const MEOWTH: SpeciesInfo = SpeciesInfo {
    id: 52,
    name: "Meowth",
    primary_type: StarterType::Normal,
};
const PSYDUCK: SpeciesInfo = SpeciesInfo {
    id: 54,
    name: "Psyduck",
    primary_type: StarterType::Water,
};
const MACHOP: SpeciesInfo = SpeciesInfo {
    id: 66,
    name: "Machop",
    primary_type: StarterType::Fighting,
};
const CUBONE: SpeciesInfo = SpeciesInfo {
    id: 104,
    name: "Cubone",
    primary_type: StarterType::Ground,
};
const EEVEE: SpeciesInfo = SpeciesInfo {
    id: 133,
    name: "Eevee",
    primary_type: StarterType::Normal,
};
const CHIKORITA: SpeciesInfo = SpeciesInfo {
    id: 152,
    name: "Chikorita",
    primary_type: StarterType::Grass,
};
const CYNDAQUIL: SpeciesInfo = SpeciesInfo {
    id: 155,
    name: "Cyndaquil",
    primary_type: StarterType::Fire,
};
const TOTODILE: SpeciesInfo = SpeciesInfo {
    id: 158,
    name: "Totodile",
    primary_type: StarterType::Water,
};
const TREECKO: SpeciesInfo = SpeciesInfo {
    id: 252,
    name: "Treecko",
    primary_type: StarterType::Grass,
};
const TORCHIC: SpeciesInfo = SpeciesInfo {
    id: 255,
    name: "Torchic",
    primary_type: StarterType::Fire,
};
const MUDKIP: SpeciesInfo = SpeciesInfo {
    id: 258,
    name: "Mudkip",
    primary_type: StarterType::Water,
};
const SKITTY: SpeciesInfo = SpeciesInfo {
    id: 300,
    name: "Skitty",
    primary_type: StarterType::Normal,
};

/// 13 × 2 starter table (`020B96D8 + nature*4 + gender*2`, `p7-quiz-and-starter.md`).
/// Gender 0 = Boy, 1 = Girl.
#[must_use]
pub const fn starter_for(nature: usize, gender: u8) -> SpeciesInfo {
    let table: [[SpeciesInfo; 2]; 13] = [
        [CHARMANDER, PIKACHU],  // Hardy
        [BULBASAUR, CHIKORITA], // Docile
        [MACHOP, CHARMANDER],   // Brave
        [SQUIRTLE, TOTODILE],   // Jolly
        [PIKACHU, CUBONE],      // Impish
        [TOTODILE, EEVEE],      // Naive
        [CYNDAQUIL, MUDKIP],    // Timid
        [TORCHIC, SKITTY],      // Hasty
        [TREECKO, TORCHIC],     // Sassy
        [MUDKIP, BULBASAUR],    // Calm
        [PSYDUCK, SQUIRTLE],    // Relaxed
        [CUBONE, PSYDUCK],      // Lonely
        [MEOWTH, TREECKO],      // Quirky
    ];
    let idx = if nature < 13 { nature } else { 0 };
    let g = if gender == 0 { 0 } else { 1 };
    table[idx][g]
}

/// The 10 retail partner candidates (`020B993C`).
const PARTNER_CANDIDATES: [SpeciesInfo; 10] = [
    BULBASAUR, CHARMANDER, SQUIRTLE, PIKACHU, CHIKORITA, CYNDAQUIL, TOTODILE, TREECKO, TORCHIC,
    MUDKIP,
];

/// Filters `PARTNER_CANDIDATES` using the retail `0206C978` rule:
/// excludes the starter itself and any candidate sharing a primary type with `starter`.
#[must_use]
pub fn eligible_partners(starter: SpeciesInfo) -> Vec<SpeciesInfo> {
    PARTNER_CANDIDATES
        .iter()
        .copied()
        .filter(|c| c.id != starter.id && c.primary_type != starter.primary_type)
        .collect()
}

struct QuizQuestion {
    prompt: &'static str,
    answers: [&'static str; 3],
    effects: [[u32; 13]; 3],
}

/// 12 distinct-category quiz questions; 8 are drawn per New Game via `GlobalRng`.
const QUIZ_POOL: &[QuizQuestion] = &[
    QuizQuestion {
        prompt: "A test! You find a wallet:",
        answers: ["Turn it in", "Keep it", "Look inside"],
        effects: [
            [0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0],
            [0, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 0],
            [0, 0, 0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 2],
        ],
    },
    QuizQuestion {
        prompt: "A friend is in trouble! You:",
        answers: ["Rush to help", "Make a plan", "Call for backup"],
        effects: [
            [2, 0, 2, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0],
            [0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 2, 0, 0],
            [0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 2, 0],
        ],
    },
    QuizQuestion {
        prompt: "Before an expedition you check:",
        answers: ["Every item", "Your courage", "The sky"],
        effects: [
            [0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0],
            [2, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            [0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 2, 0, 2],
        ],
    },
    QuizQuestion {
        prompt: "You hear a strange noise at night:",
        answers: ["Investigate!", "Hide under covers", "Ignore and sleep"],
        effects: [
            [2, 0, 2, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0],
            [0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 2, 0],
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 0, 0],
        ],
    },
    QuizQuestion {
        prompt: "Someone bumps into you. You say:",
        answers: ["Are you okay?", "Watch it!", "Nothing at all"],
        effects: [
            [0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0],
            [0, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 0],
            [0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 2, 2, 0],
        ],
    },
    QuizQuestion {
        prompt: "You're offered a mystery berry:",
        answers: ["Eat it at once!", "Inspect it first", "Pass it along"],
        effects: [
            [0, 0, 0, 2, 0, 2, 0, 2, 0, 0, 0, 0, 0],
            [2, 2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0],
            [0, 0, 0, 0, 2, 0, 2, 0, 2, 0, 0, 0, 2],
        ],
    },
    QuizQuestion {
        prompt: "At a party, where are you?",
        answers: ["Center of attention", "Chatting quietly", "Near the snacks"],
        effects: [
            [0, 0, 0, 2, 2, 2, 0, 0, 0, 0, 0, 0, 0],
            [0, 0, 0, 0, 0, 0, 2, 0, 0, 2, 0, 2, 0],
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2],
        ],
    },
    QuizQuestion {
        prompt: "You spot a locked treasure chest:",
        answers: ["Pry it open!", "Look for a key", "Leave it be"],
        effects: [
            [0, 0, 2, 0, 2, 0, 0, 2, 0, 0, 0, 0, 0],
            [2, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
            [0, 0, 0, 0, 0, 0, 2, 0, 2, 2, 2, 0, 0],
        ],
    },
    QuizQuestion {
        prompt: "How do you spend a rainy day?",
        answers: ["Training hard", "Reading indoors", "Napping soundly"],
        effects: [
            [2, 0, 2, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            [0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2, 0],
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2],
        ],
    },
    QuizQuestion {
        prompt: "A quiz question stumps you:",
        answers: ["Guess boldly!", "Think it through", "Skip and move on"],
        effects: [
            [0, 0, 2, 2, 0, 2, 0, 2, 0, 0, 0, 0, 0],
            [2, 2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0],
            [0, 0, 0, 0, 2, 0, 0, 0, 2, 0, 2, 0, 2],
        ],
    },
    QuizQuestion {
        prompt: "Your favorite kind of terrain:",
        answers: ["Open plains", "Quiet forest", "Deep cavern"],
        effects: [
            [0, 0, 0, 2, 0, 2, 0, 2, 0, 0, 0, 0, 0],
            [0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 2, 0, 0],
            [2, 0, 2, 0, 0, 0, 2, 0, 2, 0, 0, 2, 0],
        ],
    },
    QuizQuestion {
        prompt: "A rival challenges you to race:",
        answers: ["Accept right away!", "Pace yourself", "Decline politely"],
        effects: [
            [2, 0, 2, 2, 2, 0, 0, 2, 0, 0, 0, 0, 0],
            [0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 2, 0, 0],
            [0, 0, 0, 0, 0, 0, 2, 0, 2, 0, 0, 2, 2],
        ],
    },
];

const NAMING_COLS: usize = 10;
const NAMING_ROWS: usize = 3;
const NAMING_CELL_COUNT: usize = NAMING_COLS * NAMING_ROWS;
const NAMING_CASE_IDX: usize = 26;
const NAMING_SPACE_IDX: usize = 27;
const NAMING_DEL_IDX: usize = 28;
const NAMING_OK_IDX: usize = 29;
const MAX_NAME_LEN: usize = 10;

/// Which character is being named at the end of the personality quiz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamingTarget {
    Hero,
    Partner,
}

fn default_nickname(species_name: &str) -> String {
    species_name.chars().take(MAX_NAME_LEN).collect()
}

fn naming_cell_label(idx: usize, lowercase: bool) -> &'static str {
    const UPPER: [&str; 26] = [
        "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R",
        "S", "T", "U", "V", "W", "X", "Y", "Z",
    ];
    const LOWER: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
        "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    if idx < 26 {
        if lowercase { LOWER[idx] } else { UPPER[idx] }
    } else {
        match idx {
            NAMING_CASE_IDX => "a/A",
            NAMING_SPACE_IDX => "SPC",
            NAMING_DEL_IDX => "DEL",
            _ => "OK",
        }
    }
}

/// Personality quiz state machine on New Game (`docs/re/progression/p7-quiz-and-starter.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuizPhase {
    Questions {
        order: [usize; 8],
        step: usize,
        totals: [u32; 13],
        cursor: usize,
    },
    Gender {
        totals: [u32; 13],
        cursor: usize,
    },
    Reveal {
        nature: usize,
        starter: SpeciesInfo,
        page: usize,
    },
    Partner {
        starter: SpeciesInfo,
        candidates: Vec<SpeciesInfo>,
        cursor: usize,
    },
    Naming {
        starter: SpeciesInfo,
        partner: SpeciesInfo,
        target: NamingTarget,
        hero_name: String,
        buffer: String,
        cursor: usize,
        lowercase: bool,
    },
}

/// Personality quiz state wrapper on New Game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuizState {
    pub phase: QuizPhase,
    pub in_bonus: bool,
}

impl QuizState {
    fn new(order: [usize; 8]) -> Self {
        Self {
            phase: QuizPhase::Questions {
                order,
                step: 0,
                totals: [0; 13],
                cursor: 0,
            },
            in_bonus: false,
        }
    }
}

/// Outcome of ticking campaign mode for one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CampaignOutcome {
    Stay,
    EnterDungeon { dungeon_id: u8, floor: u8 },
    ShowCredits,
}

/// Synthetic script IDs used as fallbacks when no ROM scripts are loaded.
const SCRIPT_OPENING_FALLBACK: ScriptId = ScriptId::Loader(0xFFF0);
const SCRIPT_TINY_WOODS_CLEAR: ScriptId = ScriptId::Loader(0xFFF1);
const SCRIPT_CHAPTER_CLEAR: ScriptId = ScriptId::Loader(0xFFF2);
const SCRIPT_PARTNER_CHAT: ScriptId = ScriptId::Loader(0xFFF3);
const SCRIPT_MAILBOX: ScriptId = ScriptId::Loader(0xFFF4);
const SCRIPT_ADVENTURE_EXIT: ScriptId = ScriptId::Loader(0xFFF5);
const SCRIPT_MORNING_WAKEUP: ScriptId = ScriptId::Loader(0xFFF6);
/// Retail ARM9 loader script index for the New Game opening cutscene (`tests/tests/scripts.rs`).
const ROM_OPENING_LOADER_ID: u16 = 0x0F;

const ALL_STARTER_IDS: [u16; 16] = [
    1, 4, 7, 25, 52, 54, 66, 104, 133, 152, 155, 158, 252, 255, 258, 300,
];

fn script_cmd(opcode: u8, arg: u8, param: i16, a: i32, b: i32) -> ScriptCommand {
    ScriptCommand {
        opcode,
        arg,
        param,
        a,
        b,
        words: [0; 3],
    }
}

/// Full campaign controller spanning Quiz, Script Cutscenes, Ground Mode, Town Facilities, and
/// Dungeon Transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CampaignState {
    pub prog: Progression,
    pub story: StoryState,
    pub computed: ComputedVars,
    pub bag: Bag,
    pub rng: GlobalRng,
    pub chapter: u8,
    pub quiz: Option<QuizState>,
    pub rom_quiz: Option<RomQuizData>,
    pub rom_starter_profiles: BTreeMap<u16, StarterProfile>,
    pub ground: GroundWorld,
    pub placements: GroundPlacementLibrary,
    pub game_data: GameData,
    pub day: u32,
    pub script: Option<ScriptVm>,
    pub script_lib: ScriptLibrary,
    pub active_map_id: Option<i16>,
    pub pending_audio: Vec<AudioCommand>,
    pub facility: Option<FacilityMenu>,
    pub notice: Option<String>,
}

impl CampaignState {
    /// Starts a fresh campaign at the 8-question Personality Quiz (headless/fallback pool).
    #[must_use]
    pub fn new_game(seed: u32) -> Self {
        let mut rng = GlobalRng::from_state(seed);
        let mut used = [false; 12];
        let mut order = [0usize; 8];
        for slot in &mut order {
            let mut pick = (rng.int(QUIZ_POOL.len() as i32) as usize) % QUIZ_POOL.len();
            while used[pick] {
                pick = (pick + 1) % QUIZ_POOL.len();
            }
            used[pick] = true;
            *slot = pick;
        }
        Self {
            prog: Progression::new(),
            story: StoryState::new_game(),
            computed: ComputedVars::default(),
            bag: Bag::default(),
            rng,
            chapter: 0,
            quiz: Some(QuizState::new(order)),
            rom_quiz: None,
            rom_starter_profiles: BTreeMap::new(),
            ground: GroundWorld::default(),
            placements: GroundPlacementLibrary::default(),
            game_data: GameData::empty(),
            day: 1,
            script: None,
            script_lib: ScriptLibrary::new(),
            active_map_id: None,
            pending_audio: Vec::new(),
            facility: None,
            notice: None,
        }
    }

    /// Starts a fresh campaign using retail ARM9 quiz tables when `rom` parses cleanly.
    #[must_use]
    pub fn new_game_with_rom(seed: u32, rom: &[u8], text: &GameText) -> Self {
        let Ok(rq) = RomQuizData::from_rom(rom, text) else {
            return Self::new_game(seed);
        };
        let mut rng = GlobalRng::from_state(seed);
        let mut used = [false; 55];
        let mut order = [0usize; 8];
        for slot in &mut order {
            let mut pick = (rng.int(55) as usize) % 55;
            let mut guard = 0;
            while used[pick] && guard < 55 {
                pick = (rng.int(55) as usize) % 55;
                guard += 1;
            }
            if used[pick] {
                pick = used.iter().position(|&u| !u).unwrap_or(0);
            }
            let cat = rq.categories[pick];
            for (i, &c) in rq.categories.iter().enumerate() {
                if c == cat {
                    used[i] = true;
                }
            }
            *slot = pick;
        }
        let mut rom_starter_profiles = BTreeMap::new();
        for sp in ALL_STARTER_IDS {
            if let Ok(profile) = load_starter_profile(rom, sp) {
                rom_starter_profiles.insert(sp, profile);
            }
        }
        Self {
            prog: Progression::new(),
            story: StoryState::new_game(),
            computed: ComputedVars::default(),
            bag: Bag::default(),
            rng,
            chapter: 0,
            quiz: Some(QuizState::new(order)),
            rom_quiz: Some(rq),
            rom_starter_profiles,
            ground: GroundWorld::default(),
            placements: GroundPlacementLibrary::default(),
            game_data: GameData::empty(),
            day: 1,
            script: None,
            script_lib: ScriptLibrary::new(),
            active_map_id: None,
            pending_audio: Vec::new(),
            facility: None,
            notice: None,
        }
    }

    /// Attaches a loaded ROM [`ScriptLibrary`] for cutscene execution.
    #[must_use]
    pub fn with_scripts(mut self, lib: ScriptLibrary) -> Self {
        self.script_lib = lib;
        self
    }

    /// Attaches loaded ROM sector placement lists for ground mode.
    #[must_use]
    pub fn with_placements(mut self, placements: GroundPlacementLibrary) -> Self {
        self.placements = placements;
        self
    }

    /// Attaches parsed ROM `monspara`, `wazapara`, and `itempara` tables.
    #[must_use]
    pub fn with_game_data(mut self, game_data: GameData) -> Self {
        self.game_data = game_data;
        self
    }

    /// Synchronizes `self.chapter` from `StoryState` (`VAR_SCENARIO_MAIN`).
    pub fn sync_chapter_from_story(&mut self) {
        let (stage, _) = self.story.vars.get_pair(VAR_SCENARIO_MAIN);
        let ch = match stage {
            0..=2 => 0,
            3..=14 => stage - 2,
            _ => (CAMPAIGN_CHAPTERS.len() - 1) as u8,
        };
        self.chapter = ch.min((CAMPAIGN_CHAPTERS.len() - 1) as u8);
    }

    /// Advances to the next morning in Team Base: refreshes Kecleon daily stock,
    /// generates Pelipper Board jobs and daily mail in `story.jobs`, and triggers
    /// a morning wake-up cutscene via `ScriptVm`.
    pub fn start_new_day(&mut self) {
        self.day = self.day.saturating_add(1);
        let max_d = self.current_chapter().dungeon_id.clamp(2, 20);
        let unlocked: Vec<u8> = (0..=max_d).collect();
        let open_dungeons: Vec<(u8, u8)> = unlocked.iter().map(|&d| (d, 3)).collect();
        let allowed_species: [u16; 6] = [10, 12, 16, 19, 25, 43];
        let allowed_items: [u8; 6] = [0x46, 0x52, 0x37, 0x10, 0x45, 0x57];
        let rank = self.story.rescue_rank();

        // Refresh daily Kecleon Shop stock.
        const SHOP_POOL: &[u8] = &[0x46, 0x52, 0x37, 0x10, 0x45, 0x57, 0x62, 0x63];
        for slot in &mut self.prog.kecleon_shop {
            let pick = (self.rng.int(SHOP_POOL.len() as i32) as usize) % SHOP_POOL.len();
            *slot = (SHOP_POOL[pick], 1);
        }
        const WARES_POOL: &[u8] = &[0x57, 0x58, 0x59, 0x5A];
        for slot in &mut self.prog.kecleon_wares {
            let pick = (self.rng.int(WARES_POOL.len() as i32) as usize) % WARES_POOL.len();
            *slot = (WARES_POOL[pick], 1);
        }

        // Refresh Pelipper Board jobs in both StoryState::jobs and Progression::missions.
        self.story.jobs.generate_pelipper_jobs(
            &mut self.rng,
            &open_dungeons,
            &allowed_species,
            &allowed_items,
            rank,
        );
        self.prog
            .missions
            .generate_pelipper_jobs(&mut self.rng, &unlocked);

        // Deliver daily mail / news into StoryState::jobs.mailbox.
        self.story.jobs.new_mail_pending = true;
        let _ = self.story.jobs.generate_mailbox(
            &mut self.rng,
            &open_dungeons,
            &allowed_species,
            &allowed_items,
            rank,
            None,
        );

        // Run morning wake-up cutscene via ScriptVm.
        let ch = self.current_chapter();
        let mut strings = BTreeMap::new();
        strings.insert(
            2,
            format!("Good morning! Day {} — next stop: {}!", self.day, ch.title),
        );
        let cmds = vec![
            script_cmd(0x2D, 4, 0, 1, 0),
            script_cmd(0x2E, 0, 0, 0, 0),
            script_cmd(0x32, 0, 0, 0, 0),
            script_cmd(0xEF, 0, 0, 0, 0),
        ];
        self.script_lib.insert(
            SCRIPT_MORNING_WAKEUP,
            ScriptProgram::with_strings(cmds, strings),
        );
        let _ = self.start_cutscene_script(SCRIPT_MORNING_WAKEUP);
    }

    /// Drains any BGM/SFX commands emitted by [`ScriptVm`] since the last drain.
    pub fn drain_audio(&mut self, out: &mut Vec<AudioCommand>) {
        out.append(&mut self.pending_audio);
    }

    /// Starts directly in the Ground Mode hub (`TeamBase`), skipping the quiz and tutorial
    /// (used by the dev-only menu).
    #[must_use]
    pub fn new_ground_hub(seed: u32) -> Self {
        let mut camp = Self::new_game(seed);
        camp.init_team(PIKACHU, CHARMANDER, PIKACHU.name, CHARMANDER.name);
        camp.story.vars.set_scenario(VAR_SCENARIO_MAIN, 3, 0);
        camp.bag.add(Item::new(0x46, 1));
        camp.quiz = None;
        camp.script = None;
        camp.ground = GroundWorld::default();
        camp
    }

    /// Starts directly at the opening cutscene (`ScriptVm`) with a default team
    /// (used by the dev-only menu).
    #[must_use]
    pub fn new_opening_cutscene(seed: u32, scripts: ScriptLibrary) -> Self {
        let mut camp = Self::new_game(seed).with_scripts(scripts);
        camp.finish_quiz(PIKACHU, CHARMANDER, PIKACHU.name, CHARMANDER.name);
        camp
    }

    #[must_use]
    pub fn current_chapter(&self) -> ChapterSpec {
        CAMPAIGN_CHAPTERS
            .get(usize::from(self.chapter))
            .copied()
            .unwrap_or(CAMPAIGN_CHAPTERS[0])
    }

    /// Initializes the hero and partner at Level 1, IQ 1 (`p7-quiz-and-starter.md` P7.2).
    fn init_team(
        &mut self,
        starter_info: SpeciesInfo,
        partner_info: SpeciesInfo,
        hero_name: &str,
        partner_name: &str,
    ) {
        self.prog.set_friend_area(0, true);
        self.prog.team_name = String::from("Rescue");
        self.prog.set_story_var_u8(0x10, 1);
        let default_hero_moves = [
            MoveSlot {
                flags: MoveSlot::HOLDS_MOVE,
                id: 0x09A,
                pp: 30,
                ..MoveSlot::default()
            },
            MoveSlot {
                flags: MoveSlot::HOLDS_MOVE,
                id: 0x054,
                pp: 20,
                ..MoveSlot::default()
            },
            MoveSlot::default(),
            MoveSlot::default(),
        ];
        let default_partner_moves = [
            MoveSlot {
                flags: MoveSlot::HOLDS_MOVE,
                id: 0x09A,
                pp: 30,
                ..MoveSlot::default()
            },
            MoveSlot::default(),
            MoveSlot::default(),
            MoveSlot::default(),
        ];
        let hero_prof = self.rom_starter_profiles.get(&starter_info.id);
        let starter = RosterMember {
            species: starter_info.id,
            level: 1,
            iq: 1,
            hp: hero_prof.map_or(20, |p| p.hp),
            max_hp: hero_prof.map_or(20, |p| p.hp),
            attack: hero_prof.map_or([8, 8], |p| p.attack),
            defence: hero_prof.map_or([7, 7], |p| p.defence),
            moves: hero_prof.map_or(default_hero_moves, |p| p.moves),
            nickname: hero_name.to_owned(),
            ..RosterMember::default()
        };
        let partner_prof = self.rom_starter_profiles.get(&partner_info.id);
        let partner = RosterMember {
            species: partner_info.id,
            level: 1,
            iq: 1,
            hp: partner_prof.map_or(18, |p| p.hp),
            max_hp: partner_prof.map_or(18, |p| p.hp),
            attack: partner_prof.map_or([8, 8], |p| p.attack),
            defence: partner_prof.map_or([7, 7], |p| p.defence),
            moves: partner_prof.map_or(default_partner_moves, |p| p.moves),
            nickname: partner_name.to_owned(),
            ..RosterMember::default()
        };
        self.prog.recruit(starter, Some(0));
        self.prog.recruit(partner, Some(0));
        self.prog.set_active_team(&[0, 1]);
        self.prog.kecleon_shop = [
            (0x46, 1),
            (0x52, 1),
            (0x37, 1),
            (0x10, 1),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
        ];
        self.prog.kecleon_wares = [(0x57, 1), (0, 0), (0, 0), (0, 0)];
        self.bag.add_money(500);
        let unlocked = [0, 1, 2];
        let open_dungeons: Vec<(u8, u8)> = unlocked.iter().map(|&d| (d, 3)).collect();
        self.story.jobs.generate_pelipper_jobs(
            &mut self.rng,
            &open_dungeons,
            &[10, 12, 16, 19, 25, 43],
            &[0x46, 0x52, 0x37, 0x10],
            self.story.rescue_rank(),
        );
        self.prog
            .missions
            .generate_pelipper_jobs(&mut self.rng, &unlocked);
    }

    /// Completes the Personality Quiz and runs the retail opening cutscene / Tiny Woods tutorial
    /// through [`ScriptVm`].
    fn finish_quiz(
        &mut self,
        starter_info: SpeciesInfo,
        partner_info: SpeciesInfo,
        hero_name: &str,
        partner_name: &str,
    ) {
        self.story = StoryState::new_game();
        self.init_team(starter_info, partner_info, hero_name, partner_name);
        self.register_opening_fallback(starter_info.name);
        let entry_id = if self
            .script_lib
            .get(&ScriptId::Loader(ROM_OPENING_LOADER_ID))
            .is_some()
        {
            ScriptId::Loader(ROM_OPENING_LOADER_ID)
        } else {
            SCRIPT_OPENING_FALLBACK
        };
        let _ = self.start_cutscene_script(entry_id);
        self.quiz = None;
    }

    fn register_opening_fallback(&mut self, starter_species_name: &str) {
        let mut strings = BTreeMap::new();
        strings.insert(3, String::from("You awaken in a forest clearing..."));
        strings.insert(
            6,
            format!("Whoa! Are you okay? You're a {starter_species_name}!"),
        );
        strings.insert(
            9,
            String::from("Please help! My Caterpie fell into Tiny Woods!"),
        );
        strings.insert(
            12,
            String::from("Let's save Caterpie! Arrows move, X attacks, reach stairs!"),
        );
        let cmds = vec![
            script_cmd(0x08, 0, 0, 0, 0),  // Map 0 (forest clearing)
            script_cmd(0x42, 0, 12, 0, 0), // Fade in
            script_cmd(0x44, 0, 10, 1, 0), // BGM 1
            script_cmd(0x37, 0, -1, 0, 0), // Narration [3]
            script_cmd(0x2D, 4, 0, 1, 0),  // Speaker: Partner
            script_cmd(0x2E, 0, 0, 0, 0),  // Portrait slot 0
            script_cmd(0x32, 0, 0, 0, 0),  // Dialogue [6]
            script_cmd(0x2D, 4, 0, 12, 0), // Speaker: Butterfree
            script_cmd(0x2E, 0, 0, 0, 0),  // Portrait slot 0
            script_cmd(0x32, 0, 0, 0, 0),  // Dialogue [9]
            script_cmd(0x2D, 4, 0, 1, 0),  // Speaker: Partner
            script_cmd(0x2E, 0, 0, 0, 0),  // Portrait slot 0
            script_cmd(0x32, 0, 0, 0, 0),  // Dialogue [12]
            script_cmd(0xA9, 0, VAR_SCENARIO_MAIN as i16, 2, 1), // Tiny Woods tutorial (bag locked)
            script_cmd(0x02, 0, 0, 0, 0),  // Enter Tiny Woods (dungeon 0)
            script_cmd(0xEF, 0, 0, 0, 0),  // End
        ];
        self.script_lib.insert(
            SCRIPT_OPENING_FALLBACK,
            ScriptProgram::with_strings(cmds, strings),
        );
    }

    fn start_cutscene_script(&mut self, script_id: ScriptId) -> CampaignOutcome {
        let mut vm = ScriptVm::new();
        let hero_idx = vm.ensure_lives(0);
        vm.lives[hero_idx].pos = (104 << 8, 96 << 8);
        vm.lives[hero_idx].facing = 0;
        let partner_idx = vm.ensure_lives(1);
        vm.lives[partner_idx].pos = (144 << 8, 96 << 8);
        vm.lives[partner_idx].facing = 0;
        vm.start_main(script_id, 0, 0);
        let events = vm.step_frame(
            &self.script_lib,
            &mut self.story.vars,
            &mut self.computed,
            &mut self.rng,
            false,
            0,
        );
        if let Some(outcome) = self.process_vm_events(&events) {
            return outcome;
        }
        if !vm.is_idle() {
            self.script = Some(vm);
        } else {
            self.active_map_id = None;
        }
        CampaignOutcome::Stay
    }

    fn process_vm_events(&mut self, events: &[ScriptEvent]) -> Option<CampaignOutcome> {
        for ev in events {
            match ev {
                ScriptEvent::MapChanged { map_id, .. } => {
                    self.active_map_id = Some(*map_id);
                    if let Some(gm) = ground_map_from_id(*map_id) {
                        self.ground.map = gm;
                    }
                }
                ScriptEvent::Bgm { id, stop, .. } => {
                    if *stop {
                        self.pending_audio.push(AudioCommand::StopBgm);
                    } else if *id >= 0 {
                        self.pending_audio
                            .push(AudioCommand::PlayBgm(BgmId(*id as u16)));
                    }
                }
                ScriptEvent::DialogueClosed => {
                    self.pending_audio.push(AudioCommand::PlaySfx(SfxId(302)));
                }
                ScriptEvent::RequestDungeonEntry { dungeon, .. } => {
                    let d_id = (*dungeon).max(0) as u8;
                    self.story.begin_dungeon_entry(d_id);
                    self.script = None;
                    self.active_map_id = None;
                    return Some(CampaignOutcome::EnterDungeon {
                        dungeon_id: d_id,
                        floor: 1,
                    });
                }
                ScriptEvent::ModeTransition { mode: 12, .. } => {
                    self.script = None;
                    self.active_map_id = None;
                    return Some(CampaignOutcome::ShowCredits);
                }
                _ => {}
            }
        }
        None
    }

    /// Called when the current campaign dungeon is cleared; updates missions, story state, and
    /// launches the post-dungeon clear cutscene (or Credits on Sky Tower clear) via [`ScriptVm`].
    pub fn on_dungeon_cleared(&mut self, dungeon_id: u8, max_floor_reached: u8) {
        let done = self
            .prog
            .missions
            .mark_dungeon_complete(dungeon_id, max_floor_reached);
        let rewards = self.prog.claim_mission_rewards(&mut self.bag);
        for slot in &mut self.story.jobs.accepted {
            if !slot.is_empty()
                && slot.dungeon_id == dungeon_id
                && slot.floor <= max_floor_reached
                && matches!(slot.mail_type, rescue_sim::missions::MailType::Taken)
            {
                slot.mail_type = rescue_sim::missions::MailType::ReadyForReward;
            }
        }
        let story_rewards = self.story.jobs.claim_ready_rewards(
            &mut self.bag,
            &mut self.story.rescue_rank_points,
            &mut self.rng,
            &[0x46, 0x52, 0x37, 0x10],
            1,
        );
        let _ = story_rewards;
        let _ = self.story.apply_dungeon_result(
            dungeon_id,
            DungeonResult::Clear,
            &mut self.bag,
            &mut self.rng,
        );
        let mut dummy_l = [0i16; 4];
        let mut dummy_c = ComputedVars::default();
        self.story.vars.set_elem(
            VAR_DUNGEON_CLEAR_LIST,
            usize::from(dungeon_id),
            1,
            &mut dummy_l,
            &mut dummy_c,
        );

        let cur = self.current_chapter();
        let cleared_story = dungeon_id == cur.dungeon_id;
        let mission_line = (done > 0).then(|| {
            let pts: i32 = rewards.iter().map(|r| r.rank_points).sum();
            format!("Cleared {done} mission(s) (+{pts} pts)!")
        });

        if cleared_story {
            let next_chapter =
                (usize::from(self.chapter) + 1).min(CAMPAIGN_CHAPTERS.len() - 1) as u8;
            self.chapter = next_chapter;
            let next_stage = if cur.triggers_credits {
                15
            } else {
                next_chapter.saturating_add(2)
            };
            self.story
                .vars
                .set_scenario(VAR_SCENARIO_MAIN, next_stage, 0);
            if cur.chapter == 0 {
                if !self.bag.slots.iter().any(|s| s.exists()) {
                    self.bag.add(Item::new(0x46, 1));
                }
                let mut cmds = Vec::new();
                let mut strings = BTreeMap::new();
                cmds.push(script_cmd(0x08, 0, 0, 0, 0));
                cmds.push(script_cmd(0x42, 0, 12, 0, 0));
                cmds.push(script_cmd(0x44, 0, 10, 1, 0));
                cmds.push(script_cmd(0xA9, 0, VAR_SCENARIO_MAIN as i16, 2, 2));
                if let Some(line) = mission_line {
                    cmds.push(script_cmd(0x2D, 4, 0, 304, 0));
                    cmds.push(script_cmd(0x2E, 0, 0, 0, 0));
                    strings.insert(cmds.len(), line);
                    cmds.push(script_cmd(0x32, 0, 0, 0, 0));
                }
                cmds.push(script_cmd(0x2D, 4, 0, 12, 0));
                cmds.push(script_cmd(0x2E, 0, 0, 0, 0));
                strings.insert(cmds.len(), String::from("Thank you for rescuing Caterpie!"));
                cmds.push(script_cmd(0x32, 0, 0, 0, 0));
                cmds.push(script_cmd(0x2D, 4, 0, 10, 0));
                cmds.push(script_cmd(0x2E, 0, 0, 0, 0));
                strings.insert(cmds.len(), String::from("Thank you so much, $m0 and $m1!"));
                cmds.push(script_cmd(0x32, 0, 0, 0, 0));
                cmds.push(script_cmd(0x2D, 4, 0, 1, 0));
                cmds.push(script_cmd(0x2E, 0, 0, 0, 0));
                strings.insert(
                    cmds.len(),
                    String::from("Let's form Rescue Team $t at our base!"),
                );
                cmds.push(script_cmd(0x32, 0, 0, 0, 0));
                cmds.push(script_cmd(0xA9, 0, VAR_SCENARIO_MAIN as i16, 3, 0));
                cmds.push(script_cmd(0x08, 0, 0, 13, 0));
                cmds.push(script_cmd(0xEF, 0, 0, 0, 0));
                self.script_lib.insert(
                    SCRIPT_TINY_WOODS_CLEAR,
                    ScriptProgram::with_strings(cmds, strings),
                );
                let _ = self.start_cutscene_script(SCRIPT_TINY_WOODS_CLEAR);
            } else {
                let mut cmds = Vec::new();
                let mut strings = BTreeMap::new();
                if let Some(line) = mission_line {
                    cmds.push(script_cmd(0x2D, 4, 0, 304, 0));
                    cmds.push(script_cmd(0x2E, 0, 0, 0, 0));
                    strings.insert(cmds.len(), line);
                    cmds.push(script_cmd(0x32, 0, 0, 0, 0));
                }
                strings.insert(cmds.len(), format!("Cleared {}!", cur.title));
                cmds.push(script_cmd(0x37, 0, -1, 0, 0));
                if cur.triggers_credits {
                    cmds.push(script_cmd(0x01, 0, 0, 12, 0));
                }
                cmds.push(script_cmd(0xEF, 0, 0, 0, 0));
                self.script_lib.insert(
                    SCRIPT_CHAPTER_CLEAR,
                    ScriptProgram::with_strings(cmds, strings),
                );
                let _ = self.start_cutscene_script(SCRIPT_CHAPTER_CLEAR);
            }
        } else if let Some(line) = mission_line {
            let mut cmds = Vec::new();
            let mut strings = BTreeMap::new();
            cmds.push(script_cmd(0x2D, 4, 0, 304, 0));
            cmds.push(script_cmd(0x2E, 0, 0, 0, 0));
            strings.insert(cmds.len(), line);
            cmds.push(script_cmd(0x32, 0, 0, 0, 0));
            cmds.push(script_cmd(0xEF, 0, 0, 0, 0));
            self.script_lib.insert(
                SCRIPT_CHAPTER_CLEAR,
                ScriptProgram::with_strings(cmds, strings),
            );
            let _ = self.start_cutscene_script(SCRIPT_CHAPTER_CLEAR);
        } else {
            self.start_new_day();
        }

        self.ground.map = GroundMap::TeamBase;
        self.ground.player_x = 128;
        self.ground.player_y = 96;
    }

    /// Steps quiz, script cutscene, town facility menu, or Ground Mode movement/interaction.
    pub fn tick(&mut self, held: ButtonState, pressed: ButtonState) -> CampaignOutcome {
        if let Some(mut quiz) = self.quiz.take() {
            match &mut quiz.phase {
                QuizPhase::Questions {
                    order,
                    step,
                    totals,
                    cursor,
                } => {
                    let answer_count = if let Some(rq) = &self.rom_quiz {
                        let q_idx = if quiz.in_bonus && rq.questions.len() > 55 {
                            55
                        } else {
                            order[*step]
                        };
                        rq.questions[q_idx].answers.len().max(1)
                    } else {
                        3
                    };
                    if pressed.is_held(DsButton::Down) {
                        *cursor = (*cursor + 1) % answer_count;
                    } else if pressed.is_held(DsButton::Up) {
                        *cursor = (*cursor + answer_count - 1) % answer_count;
                    } else if pressed.is_held(DsButton::A) {
                        if let Some(rq) = &self.rom_quiz {
                            let q_idx = if quiz.in_bonus && rq.questions.len() > 55 {
                                55
                            } else {
                                order[*step]
                            };
                            let q = &rq.questions[q_idx];
                            let val = q.answers.get(*cursor).map_or(0, |a| a.1);
                            if val == 99 && !quiz.in_bonus && rq.questions.len() > 55 {
                                quiz.in_bonus = true;
                                *cursor = 0;
                            } else {
                                if let Some(row) =
                                    usize::try_from(val).ok().and_then(|r| q.effects.get(r))
                                {
                                    for (t, &d) in totals.iter_mut().zip(row.iter()) {
                                        *t += u32::from(d);
                                    }
                                }
                                quiz.in_bonus = false;
                                *step += 1;
                                *cursor = 0;
                            }
                        } else {
                            let q = &QUIZ_POOL[order[*step]];
                            let delta = q.effects[*cursor];
                            for (t, d) in totals.iter_mut().zip(delta.iter()) {
                                *t += *d;
                            }
                            *step += 1;
                            *cursor = 0;
                        }
                        if *step >= 8 {
                            quiz.phase = QuizPhase::Gender {
                                totals: *totals,
                                cursor: 0,
                            };
                        }
                    }
                }
                QuizPhase::Gender { totals, cursor } => {
                    if pressed.is_held(DsButton::Down) || pressed.is_held(DsButton::Up) {
                        *cursor = (*cursor + 1) % 2;
                    } else if pressed.is_held(DsButton::A) {
                        let gender = *cursor as u8;
                        // Retail `0206C394`: random start + 12 strict `<` steps for tie-break.
                        let mut n = (self.rng.int(13) as usize) % 13;
                        let mut u = n;
                        for _ in 0..12 {
                            u = (u + 1) % 13;
                            if totals[n] < totals[u] {
                                n = u;
                            }
                        }
                        let starter = starter_for(n, gender);
                        quiz.phase = QuizPhase::Reveal {
                            nature: n,
                            starter,
                            page: 0,
                        };
                    }
                }
                QuizPhase::Reveal {
                    nature,
                    starter,
                    page,
                } => {
                    if pressed.is_held(DsButton::A) {
                        let desc_len = self
                            .rom_quiz
                            .as_ref()
                            .map_or(0, |rq| rq.nature_descriptions[*nature].len());
                        if *page < desc_len {
                            *page += 1;
                        } else {
                            let starter = *starter;
                            let candidates = eligible_partners(starter);
                            quiz.phase = QuizPhase::Partner {
                                starter,
                                candidates,
                                cursor: 0,
                            };
                        }
                    }
                }
                QuizPhase::Partner {
                    starter,
                    candidates,
                    cursor,
                } => {
                    let len = candidates.len().max(1);
                    if pressed.is_held(DsButton::Down) {
                        *cursor = (*cursor + 1) % len;
                    } else if pressed.is_held(DsButton::Up) {
                        *cursor = (*cursor + len - 1) % len;
                    } else if pressed.is_held(DsButton::A) {
                        let partner = candidates[*cursor];
                        let starter = *starter;
                        quiz.phase = QuizPhase::Naming {
                            starter,
                            partner,
                            target: NamingTarget::Hero,
                            hero_name: String::new(),
                            buffer: default_nickname(starter.name),
                            cursor: NAMING_OK_IDX,
                            lowercase: false,
                        };
                    }
                }
                QuizPhase::Naming {
                    starter,
                    partner,
                    target,
                    hero_name,
                    buffer,
                    cursor,
                    lowercase,
                } => {
                    if pressed.is_held(DsButton::Right) {
                        let row = *cursor / NAMING_COLS;
                        let col = (*cursor % NAMING_COLS + 1) % NAMING_COLS;
                        *cursor = row * NAMING_COLS + col;
                    } else if pressed.is_held(DsButton::Left) {
                        let row = *cursor / NAMING_COLS;
                        let col = (*cursor % NAMING_COLS + NAMING_COLS - 1) % NAMING_COLS;
                        *cursor = row * NAMING_COLS + col;
                    } else if pressed.is_held(DsButton::Down) {
                        let col = *cursor % NAMING_COLS;
                        let row = (*cursor / NAMING_COLS + 1) % NAMING_ROWS;
                        *cursor = row * NAMING_COLS + col;
                    } else if pressed.is_held(DsButton::Up) {
                        let col = *cursor % NAMING_COLS;
                        let row = (*cursor / NAMING_COLS + NAMING_ROWS - 1) % NAMING_ROWS;
                        *cursor = row * NAMING_COLS + col;
                    } else if pressed.is_held(DsButton::B) {
                        buffer.pop();
                    } else if pressed.is_held(DsButton::Start)
                        || (pressed.is_held(DsButton::A) && *cursor == NAMING_OK_IDX)
                    {
                        let fallback = match target {
                            NamingTarget::Hero => starter.name,
                            NamingTarget::Partner => partner.name,
                        };
                        let trimmed = buffer.trim();
                        let chosen = if trimmed.is_empty() {
                            default_nickname(fallback)
                        } else {
                            trimmed.to_owned()
                        };
                        match target {
                            NamingTarget::Hero => {
                                *target = NamingTarget::Partner;
                                *hero_name = chosen;
                                *buffer = default_nickname(partner.name);
                                *cursor = NAMING_OK_IDX;
                                *lowercase = false;
                            }
                            NamingTarget::Partner => {
                                let starter = *starter;
                                let partner = *partner;
                                let hero = hero_name.clone();
                                self.finish_quiz(starter, partner, &hero, &chosen);
                                return CampaignOutcome::Stay;
                            }
                        }
                    } else if pressed.is_held(DsButton::A) {
                        if *cursor < 26 {
                            if buffer.chars().count() < MAX_NAME_LEN {
                                let ch = naming_cell_label(*cursor, *lowercase);
                                buffer.push_str(ch);
                            }
                        } else if *cursor == NAMING_CASE_IDX {
                            *lowercase = !*lowercase;
                        } else if *cursor == NAMING_SPACE_IDX {
                            if buffer.chars().count() < MAX_NAME_LEN {
                                buffer.push(' ');
                            }
                        } else if *cursor == NAMING_DEL_IDX {
                            buffer.pop();
                        }
                    }
                }
            }
            self.quiz = Some(quiz);
            return CampaignOutcome::Stay;
        }

        if let Some(mut vm) = self.script.take() {
            let confirm = pressed.is_held(DsButton::A);
            let choice_delta = if pressed.is_held(DsButton::Down) {
                1
            } else if pressed.is_held(DsButton::Up) {
                -1
            } else {
                0
            };
            let events = vm.step_frame(
                &self.script_lib,
                &mut self.story.vars,
                &mut self.computed,
                &mut self.rng,
                confirm,
                choice_delta,
            );
            if let Some(outcome) = self.process_vm_events(&events) {
                return outcome;
            }
            if !vm.is_idle() {
                self.script = Some(vm);
            } else {
                self.active_map_id = None;
            }
            return CampaignOutcome::Stay;
        }

        if let Some(menu) = self.facility.take() {
            return self.step_facility(menu, pressed);
        }

        let prev_map = self.ground.map;
        let action = self
            .ground
            .step_input_with_placements(held, pressed, &self.placements);
        if self.ground.map != prev_map {
            self.prog.set_story_var_u16(0x11, self.ground.map.id());
        }
        if let Some(act) = action {
            match act {
                NpcAction::PartnerChat => {
                    let ch = self.current_chapter();
                    let mut strings = BTreeMap::new();
                    strings.insert(2, format!("Our next goal is {}!", ch.title));
                    let cmds = vec![
                        script_cmd(0x2D, 4, 0, 1, 0),
                        script_cmd(0x2E, 0, 0, 0, 0),
                        script_cmd(0x32, 0, 0, 0, 0),
                        script_cmd(0xEF, 0, 0, 0, 0),
                    ];
                    self.script_lib.insert(
                        SCRIPT_PARTNER_CHAT,
                        ScriptProgram::with_strings(cmds, strings),
                    );
                    let _ = self.start_cutscene_script(SCRIPT_PARTNER_CHAT);
                }
                NpcAction::Mailbox => {
                    let rank = rescue_team_rank(self.story.rescue_rank_points);
                    let rank_label = rank_name(rank);
                    let mail_count = self
                        .story
                        .jobs
                        .mailbox
                        .iter()
                        .filter(|j| !j.is_empty())
                        .count();
                    let mut strings = BTreeMap::new();
                    strings.insert(
                        0,
                        format!(
                            "Team {} | Rank: {} ({} pts) | Mail: {}",
                            self.prog.team_name,
                            rank_label,
                            self.story.rescue_rank_points,
                            mail_count
                        ),
                    );
                    let cmds = vec![script_cmd(0x37, 0, -1, 0, 0), script_cmd(0xEF, 0, 0, 0, 0)];
                    self.script_lib
                        .insert(SCRIPT_MAILBOX, ScriptProgram::with_strings(cmds, strings));
                    let _ = self.start_cutscene_script(SCRIPT_MAILBOX);
                }
                NpcAction::AdventureExit => {
                    let ch = self.current_chapter();
                    let mut strings = BTreeMap::new();
                    strings.insert(
                        0,
                        format!("Head to {} (Dungeon {})?", ch.title, ch.dungeon_id),
                    );
                    let cmds = vec![
                        script_cmd(0x3A, 1, 0, 0, 0),
                        script_cmd(0xCC, 0, 1, 1, 0),
                        script_cmd(0xEF, 0, 0, 0, 0),
                        script_cmd(0xF4, 0, 1, 0, 0),
                        script_cmd(0x02, 0, 0, i32::from(ch.dungeon_id), 0),
                        script_cmd(0xEF, 0, 0, 0, 0),
                    ];
                    self.script_lib.insert(
                        SCRIPT_ADVENTURE_EXIT,
                        ScriptProgram::with_strings(cmds, strings),
                    );
                    let _ = self.start_cutscene_script(SCRIPT_ADVENTURE_EXIT);
                }
                NpcAction::Facility(kind) => {
                    self.facility = Some(FacilityMenu::new(kind));
                }
                NpcAction::TeamRoster => {
                    if self.prog.roster.len() >= 2 {
                        let swapped = self
                            .prog
                            .active_team()
                            .first()
                            .is_some_and(|m| m.species != self.prog.roster[0].species);
                        let order: &[usize] = if swapped { &[0, 1] } else { &[1, 0] };
                        self.prog.set_active_team(order);
                    }
                    self.notice = Some(String::from("Updated active party order."));
                }
            }
        }
        CampaignOutcome::Stay
    }

    fn facility_rows(&self, menu: &FacilityMenu) -> Vec<String> {
        match menu.kind {
            FacilityKind::KangaskhanStorage => {
                if menu.sub_mode.is_multiple_of(2) {
                    let mut rows: Vec<String> = self
                        .bag
                        .slots
                        .iter()
                        .filter(|s| s.exists())
                        .map(|s| {
                            format!(
                                "[Deposit] {} (x{})",
                                self.game_data.item_name(s.id),
                                s.qty.max(1)
                            )
                        })
                        .collect();
                    if rows.is_empty() {
                        rows.push(String::from("[Deposit] (Bag is empty)"));
                    }
                    rows
                } else {
                    let mut rows: Vec<String> = self
                        .prog
                        .storage
                        .iter()
                        .enumerate()
                        .filter(|&(_, &q)| q > 0)
                        .map(|(id, &q)| {
                            format!("[Withdraw] {} (x{q})", self.game_data.item_name(id as u8))
                        })
                        .collect();
                    if rows.is_empty() {
                        rows.push(String::from("[Withdraw] (Storage is empty)"));
                    }
                    rows
                }
            }
            FacilityKind::FelicityBank => vec![
                format!("Deposit {}P (Bank: {}P)", menu.amount, self.prog.savings),
                format!("Withdraw {}P (Bag: {}P)", menu.amount, self.bag.money),
                format!("Amount: {}P (L/R: -/+100, A: +1000)", menu.amount),
            ],
            FacilityKind::KecleonShop => {
                if menu.sub_mode.is_multiple_of(2) {
                    let mut rows: Vec<String> = self
                        .kecleon_stock_ids()
                        .into_iter()
                        .map(|id| {
                            format!(
                                "[Buy] {} [{}P]",
                                self.game_data.item_name(id),
                                self.game_data.item_buy_price(id)
                            )
                        })
                        .collect();
                    if rows.is_empty() {
                        rows.push(String::from("[Buy] (Sold out)"));
                    }
                    rows
                } else {
                    let mut rows: Vec<String> = self
                        .bag
                        .slots
                        .iter()
                        .filter(|s| s.exists())
                        .map(|s| {
                            format!(
                                "[Sell] {} [+{}P]",
                                self.game_data.item_name(s.id),
                                self.game_data.item_sell_price(s.id)
                            )
                        })
                        .collect();
                    if rows.is_empty() {
                        rows.push(String::from("[Sell] (Bag is empty)"));
                    }
                    rows
                }
            }
            FacilityKind::LinkShop => {
                let mode = menu.sub_mode % 3;
                let Some(leader) = self.prog.roster.first() else {
                    return vec![String::from("(No team leader)")];
                };
                match mode {
                    0 => {
                        let mut rows: Vec<String> = leader
                            .moves
                            .iter()
                            .enumerate()
                            .filter(|&(_, m)| (m.flags & MoveSlot::HOLDS_MOVE) != 0)
                            .map(|(i, m)| {
                                let linked = if (m.flags & MoveSlot::LINKED) != 0 {
                                    " [LINKED]"
                                } else {
                                    ""
                                };
                                format!(
                                    "[Link 150P] {}: {} (PP {}){}",
                                    i + 1,
                                    self.game_data.move_name(m.id),
                                    m.pp,
                                    linked
                                )
                            })
                            .collect();
                        if rows.is_empty() {
                            rows.push(String::from("[Link] (No moves)"));
                        }
                        rows
                    }
                    1 => {
                        let mut rows: Vec<String> = self
                            .game_data
                            .learnable_moves(leader.species, leader.level)
                            .into_iter()
                            .map(|mv_id| {
                                format!(
                                    "[Remember] {} (PP {})",
                                    self.game_data.move_name(mv_id),
                                    self.game_data.move_base_pp(mv_id)
                                )
                            })
                            .collect();
                        if rows.is_empty() {
                            rows.push(String::from("[Remember] (No learnable moves)"));
                        }
                        rows
                    }
                    _ => {
                        let mut rows: Vec<String> = leader
                            .moves
                            .iter()
                            .enumerate()
                            .filter(|&(_, m)| (m.flags & MoveSlot::HOLDS_MOVE) != 0)
                            .map(|(i, m)| {
                                format!("[Forget] {}: {}", i + 1, self.game_data.move_name(m.id))
                            })
                            .collect();
                        if rows.is_empty() {
                            rows.push(String::from("[Forget] (No moves)"));
                        }
                        rows
                    }
                }
            }
            FacilityKind::PelipperBoard => {
                let rank = rescue_team_rank(self.story.rescue_rank_points);
                let to_next = points_to_next_rank(self.story.rescue_rank_points);
                let header = format!(
                    "{} ({} pts, next: {})",
                    rank_name(rank),
                    self.story.rescue_rank_points,
                    to_next
                );
                match menu.sub_mode % 3 {
                    0 => {
                        let mut rows = vec![format!("[Board] Refresh | {header}")];
                        for (i, job) in self.story.jobs.board.iter().enumerate() {
                            if !job.is_empty() {
                                rows.push(format!(
                                    "Accept #{i}: D{} {}F ({:?})",
                                    job.dungeon_id, job.floor, job.mission_type
                                ));
                            }
                        }
                        rows
                    }
                    1 => {
                        let mut rows = Vec::new();
                        for (i, job) in self.story.jobs.accepted.iter().enumerate() {
                            if !job.is_empty() {
                                rows.push(format!(
                                    "[Accepted] #{i}: D{} {}F ({:?})",
                                    job.dungeon_id, job.floor, job.mail_type
                                ));
                            }
                        }
                        if rows.is_empty() {
                            rows.push(format!("[Accepted] (None) | {header}"));
                        }
                        rows
                    }
                    _ => {
                        let mut rows = Vec::new();
                        for (i, job) in self.story.jobs.mailbox.iter().enumerate() {
                            if !job.is_empty() {
                                rows.push(format!(
                                    "[Mail] #{i}: D{} {}F ({:?})",
                                    job.dungeon_id, job.floor, job.mail_type
                                ));
                            }
                        }
                        if rows.is_empty() {
                            rows.push(format!("[Mail] (Empty) | {header}"));
                        }
                        rows
                    }
                }
            }
            FacilityKind::MakuhitaDojo => DOJO_MAZES
                .iter()
                .map(|(name, id)| format!("{name} (0x{id:02X})"))
                .collect(),
            FacilityKind::LuminousCave => {
                let Some(leader) = self.prog.roster.first() else {
                    return vec![String::from("(No team leader)")];
                };
                let evos = self.game_data.evolutions_for(leader.species);
                if evos.is_empty() {
                    vec![String::from("No evolutions available for leader.")]
                } else {
                    evos.into_iter()
                        .map(|sp| {
                            let req = sp.evolution_requirement.0.max(1) as u8;
                            format!(
                                "Evolve -> {} (Req Lv.{req})",
                                self.game_data.species_name(sp.id)
                            )
                        })
                        .collect()
                }
            }
            FacilityKind::WigglytuffClub => {
                if menu.sub_mode.is_multiple_of(2) {
                    let mut rows: Vec<String> = (0..FRIEND_AREA_COUNT)
                        .filter(|&a| !self.prog.owns_friend_area(a))
                        .map(|a| {
                            format!("[Buy] {} [{}P]", friend_area_name(a), friend_area_price(a))
                        })
                        .collect();
                    if rows.is_empty() {
                        rows.push(String::from("[Buy] (All Friend Areas owned)"));
                    }
                    rows
                } else {
                    let mut rows: Vec<String> = (0..FRIEND_AREA_COUNT)
                        .filter(|&a| self.prog.owns_friend_area(a))
                        .map(|a| format!("[Visit] {}", friend_area_name(a)))
                        .collect();
                    if rows.is_empty() {
                        rows.push(String::from("[Visit] (No Friend Areas owned)"));
                    }
                    rows
                }
            }
        }
    }

    fn kecleon_stock_ids(&self) -> Vec<u8> {
        self.prog
            .kecleon_shop
            .iter()
            .chain(self.prog.kecleon_wares.iter())
            .filter_map(|&(id, qty)| (id != 0 && qty > 0).then_some(id))
            .collect()
    }

    fn step_facility(&mut self, mut menu: FacilityMenu, pressed: ButtonState) -> CampaignOutcome {
        if pressed.is_held(DsButton::B) {
            return CampaignOutcome::Stay;
        }
        if menu.kind == FacilityKind::FelicityBank {
            if pressed.is_held(DsButton::Right) {
                menu.amount = menu.amount.saturating_add(100).min(99_999);
            } else if pressed.is_held(DsButton::Left) {
                menu.amount = menu.amount.saturating_sub(100).max(1);
            }
        } else if pressed.is_held(DsButton::Right) {
            menu.sub_mode = menu.sub_mode.wrapping_add(1);
            menu.cursor = 0;
        } else if pressed.is_held(DsButton::Left) {
            menu.sub_mode = menu.sub_mode.wrapping_sub(1);
            menu.cursor = 0;
        }
        let rows = self.facility_rows(&menu);
        let len = rows.len().max(1);
        if menu.cursor >= len {
            menu.cursor = 0;
        }
        if pressed.is_held(DsButton::Down) {
            menu.cursor = (menu.cursor + 1) % len;
        } else if pressed.is_held(DsButton::Up) {
            menu.cursor = (menu.cursor + len - 1) % len;
        } else if pressed.is_held(DsButton::A) {
            match menu.kind {
                FacilityKind::KangaskhanStorage => {
                    if menu.sub_mode.is_multiple_of(2) {
                        let occupied: Vec<usize> = self
                            .bag
                            .slots
                            .iter()
                            .enumerate()
                            .filter_map(|(i, s)| s.exists().then_some(i))
                            .collect();
                        if let Some(&slot_idx) = occupied.get(menu.cursor) {
                            let id = self.bag.slots[slot_idx].id;
                            if self.prog.deposit_item(id, 1) == 1 {
                                self.bag.slots[slot_idx] = Item::default();
                                self.bag.compact();
                                menu.status =
                                    format!("Deposited {}.", self.game_data.item_name(id));
                            }
                        } else {
                            menu.status = String::from("Bag is empty.");
                        }
                    } else {
                        let stored: Vec<u8> = self
                            .prog
                            .storage
                            .iter()
                            .enumerate()
                            .filter_map(|(idx, &q)| (q > 0).then_some(idx as u8))
                            .collect();
                        if let Some(&id) = stored.get(menu.cursor) {
                            if self.bag.slots.iter().any(|s| !s.exists())
                                && self.prog.withdraw_item(id, 1) == 1
                            {
                                self.bag.add(Item::new(id, 1));
                                menu.status = format!("Withdrew {}.", self.game_data.item_name(id));
                            } else {
                                menu.status = String::from("Bag is full.");
                            }
                        } else {
                            menu.status = String::from("Storage is empty.");
                        }
                    }
                }
                FacilityKind::FelicityBank => match menu.cursor {
                    0 => {
                        let moved = self.prog.deposit_money(&mut self.bag, menu.amount as i32);
                        menu.status = format!("Deposited {moved} Poke.");
                    }
                    1 => {
                        let moved = self.prog.withdraw_money(&mut self.bag, menu.amount as i32);
                        menu.status = format!("Withdrew {moved} Poke.");
                    }
                    _ => {
                        menu.amount = if menu.amount >= 10_000 {
                            100
                        } else {
                            menu.amount.saturating_add(1000)
                        };
                        menu.status = format!("Amount set to {} Poke.", menu.amount);
                    }
                },
                FacilityKind::KecleonShop => {
                    if menu.sub_mode.is_multiple_of(2) {
                        let stock = self.kecleon_stock_ids();
                        if let Some(&id) = stock.get(menu.cursor) {
                            let price = self.game_data.item_buy_price(id) as i32;
                            if self.bag.money >= price && self.bag.add(Item::new(id, 1)) {
                                self.bag.money -= price;
                                menu.status = format!(
                                    "Bought {} for {price}P!",
                                    self.game_data.item_name(id)
                                );
                            } else {
                                menu.status = format!("Need {price}P & bag space.");
                            }
                        } else {
                            menu.status = String::from("Shop is sold out.");
                        }
                    } else {
                        let occupied: Vec<usize> = self
                            .bag
                            .slots
                            .iter()
                            .enumerate()
                            .filter_map(|(i, s)| s.exists().then_some(i))
                            .collect();
                        if let Some(&slot_idx) = occupied.get(menu.cursor) {
                            let id = self.bag.slots[slot_idx].id;
                            let price = self.game_data.item_sell_price(id) as i32;
                            self.bag.slots[slot_idx] = Item::default();
                            self.bag.compact();
                            self.bag.add_money(price);
                            menu.status =
                                format!("Sold {} for {price}P.", self.game_data.item_name(id));
                        } else {
                            menu.status = String::from("Nothing to sell.");
                        }
                    }
                }
                FacilityKind::LinkShop => match menu.sub_mode % 3 {
                    0 => {
                        let move_idx = menu.cursor;
                        if move_idx > 0
                            && move_idx < 4
                            && let Some(leader) = self.prog.roster.first_mut()
                            && (leader.moves[move_idx - 1].flags & MoveSlot::HOLDS_MOVE) != 0
                            && (leader.moves[move_idx].flags & MoveSlot::HOLDS_MOVE) != 0
                        {
                            if self.bag.money >= 150 {
                                self.bag.money -= 150;
                                leader.moves[move_idx].flags ^= MoveSlot::LINKED;
                                let mv_name = self.game_data.move_name(leader.moves[move_idx].id);
                                menu.status = format!("Toggled link on {mv_name}!");
                            } else {
                                menu.status = String::from("Need 150 Poke to link moves.");
                            }
                        } else {
                            menu.status = String::from("Select slot 2–4 with adjacent move.");
                        }
                    }
                    1 => {
                        let learnable = self
                            .prog
                            .roster
                            .first()
                            .map(|l| self.game_data.learnable_moves(l.species, l.level))
                            .unwrap_or_default();
                        if let Some(&mv_id) = learnable.get(menu.cursor)
                            && let Some(leader) = self.prog.roster.first_mut()
                        {
                            if let Some(empty) = leader
                                .moves
                                .iter_mut()
                                .find(|m| (m.flags & MoveSlot::HOLDS_MOVE) == 0)
                            {
                                *empty = MoveSlot {
                                    flags: MoveSlot::HOLDS_MOVE,
                                    id: mv_id,
                                    pp: self.game_data.move_base_pp(mv_id),
                                    ..MoveSlot::default()
                                };
                                menu.status =
                                    format!("Remembered {}!", self.game_data.move_name(mv_id));
                            } else {
                                menu.status = String::from("Move slots full (forget one first).");
                            }
                        } else {
                            menu.status = String::from("No learnable move selected.");
                        }
                    }
                    _ => {
                        let idx = menu.cursor;
                        if let Some(leader) = self.prog.roster.first_mut() {
                            let held_count = leader
                                .moves
                                .iter()
                                .filter(|m| (m.flags & MoveSlot::HOLDS_MOVE) != 0)
                                .count();
                            if held_count > 1
                                && idx < 4
                                && (leader.moves[idx].flags & MoveSlot::HOLDS_MOVE) != 0
                            {
                                let mv_name = self.game_data.move_name(leader.moves[idx].id);
                                leader.moves[idx] = MoveSlot::default();
                                menu.status = format!("Forgot {mv_name}.");
                            } else {
                                menu.status = String::from("Cannot forget last move.");
                            }
                        }
                    }
                },
                FacilityKind::PelipperBoard => match menu.sub_mode % 3 {
                    0 => {
                        if menu.cursor == 0 {
                            let max_d = self.current_chapter().dungeon_id.clamp(2, 20);
                            let open: Vec<(u8, u8)> = (0..=max_d).map(|d| (d, 3)).collect();
                            let rank = self.story.rescue_rank();
                            self.story.jobs.generate_pelipper_jobs(
                                &mut self.rng,
                                &open,
                                &[10, 12, 16, 19, 25, 43],
                                &[0x46, 0x52, 0x37, 0x10],
                                rank,
                            );
                            let unlocked: Vec<u8> = (0..=max_d).collect();
                            self.prog
                                .missions
                                .generate_pelipper_jobs(&mut self.rng, &unlocked);
                            menu.status = String::from("Board updated.");
                        } else {
                            let slot = menu.cursor - 1;
                            let ok_story = self.story.jobs.accept_from_board(slot, true).is_ok();
                            let ok_prog = self.prog.missions.accept_job(slot);
                            menu.status = if ok_story || ok_prog {
                                format!("Accepted job #{slot}!")
                            } else {
                                String::from("Board slot empty or job list full.")
                            };
                        }
                    }
                    1 => {
                        let slot = menu.cursor;
                        let ok_story = if self.story.jobs.accepted.get(slot).is_some_and(|j| {
                            matches!(j.mail_type, rescue_sim::missions::MailType::Taken)
                        }) {
                            self.story.jobs.untake_job(slot).is_ok()
                        } else {
                            self.story.jobs.take_job(slot).is_ok()
                        };
                        let ok_prog = self.prog.missions.take_job(slot);
                        menu.status = if ok_story || ok_prog {
                            format!("Toggled Taken on job #{slot}!")
                        } else {
                            String::from("No accepted job in slot.")
                        };
                    }
                    _ => {
                        let slot = menu.cursor;
                        menu.status = if let Some(mail) = self.story.jobs.mailbox.get(slot).copied()
                            && !mail.is_empty()
                            && let Some(dst) =
                                self.story.jobs.accepted.iter_mut().find(|j| j.is_empty())
                        {
                            *dst = mail;
                            dst.mail_type = rescue_sim::missions::MailType::Accepted;
                            self.story.jobs.mailbox[slot] =
                                rescue_sim::missions::JobRecord::empty();
                            format!("Accepted mail #{slot}!")
                        } else {
                            String::from("Mail cannot be accepted.")
                        };
                    }
                },
                FacilityKind::MakuhitaDojo => {
                    let maze_idx = menu.cursor.min(DOJO_MAZES.len() - 1);
                    let dungeon_id = DOJO_MAZES[maze_idx].1;
                    return CampaignOutcome::EnterDungeon {
                        dungeon_id,
                        floor: 1,
                    };
                }
                FacilityKind::LuminousCave => {
                    if let Some(leader) = self.prog.roster.first().cloned() {
                        let evos: Vec<_> = self
                            .game_data
                            .evolutions_for(leader.species)
                            .into_iter()
                            .cloned()
                            .collect();
                        if let Some(target) = evos.get(menu.cursor) {
                            let req_lvl = target.evolution_requirement.0.max(1) as u8;
                            if leader.level >= req_lvl {
                                let target_name = self.game_data.species_name(target.id);
                                self.prog.evolve(0, target.id, 10, [2, 2], [2, 2]);
                                menu.status = format!("Evolved leader into {target_name}!");
                            } else {
                                menu.status = format!("Need Lv.{req_lvl} to evolve.");
                            }
                        } else {
                            menu.status = String::from("No evolution available.");
                        }
                    }
                }
                FacilityKind::WigglytuffClub => {
                    if menu.sub_mode.is_multiple_of(2) {
                        let locked: Vec<usize> = (0..FRIEND_AREA_COUNT)
                            .filter(|&a| !self.prog.owns_friend_area(a))
                            .collect();
                        if let Some(&area) = locked.get(menu.cursor) {
                            let price = friend_area_price(area) as i32;
                            if self.bag.money >= price {
                                self.bag.money -= price;
                                self.prog.set_friend_area(area, true);
                                menu.status = format!("Unlocked {}!", friend_area_name(area));
                            } else {
                                menu.status = format!("Need {price} Poke.");
                            }
                        } else {
                            menu.status = String::from("All Friend Areas unlocked.");
                        }
                    } else {
                        let owned: Vec<usize> = (0..FRIEND_AREA_COUNT)
                            .filter(|&a| self.prog.owns_friend_area(a))
                            .collect();
                        if let Some(&area) = owned.get(menu.cursor) {
                            self.ground.map = GroundMap::FriendArea(area);
                            self.ground.player_x = 128;
                            self.ground.player_y = 120;
                            return CampaignOutcome::Stay;
                        }
                    }
                }
            }
        }
        self.facility = Some(menu);
        CampaignOutcome::Stay
    }

    /// Species IDs that should have sprites/portraits cached for the current screen.
    #[must_use]
    pub fn active_species_ids(&self) -> Vec<u16> {
        let mut ids = Vec::new();
        if let Some(quiz) = &self.quiz {
            match &quiz.phase {
                QuizPhase::Reveal { starter, .. } => ids.push(starter.id),
                QuizPhase::Partner {
                    starter,
                    candidates,
                    cursor,
                } => {
                    ids.push(starter.id);
                    if let Some(c) = candidates.get(*cursor) {
                        ids.push(c.id);
                    }
                }
                QuizPhase::Naming {
                    starter,
                    partner,
                    target,
                    ..
                } => match target {
                    NamingTarget::Hero => ids.push(starter.id),
                    NamingTarget::Partner => ids.push(partner.id),
                },
                _ => {}
            }
            return ids;
        }
        for member in self.prog.roster.iter().take(2) {
            ids.push(member.species);
        }
        let partner_id = self.prog.roster.get(1).map_or(0, |m| m.species);
        for npc in self.ground.npcs_for(&self.placements) {
            if let Some(sp) = npc_species(npc.action, partner_id) {
                ids.push(sp);
            }
        }
        if let Some(vm) = &self.script {
            for life in &vm.lives {
                if let Some(sp) = self.actor_species(life.owner_id) {
                    ids.push(sp);
                }
            }
            if vm.dialogue.open
                && let (_, Some(sp)) = self.resolve_speaker(&vm.dialogue.speaker_name)
            {
                ids.push(sp);
            }
        }
        ids
    }

    fn actor_species(&self, owner_id: i16) -> Option<u16> {
        match owner_id {
            0 => self.prog.roster.first().map(|m| m.species),
            1 => self.prog.roster.get(1).map(|m| m.species),
            id if id > 1 => Some(id as u16),
            _ => None,
        }
    }

    fn resolve_speaker(&self, raw: &str) -> (Option<String>, Option<u16>) {
        if raw.is_empty() {
            return (None, None);
        }
        let hero_name = self
            .prog
            .roster
            .first()
            .map_or_else(|| String::from("Hero"), |m| m.nickname.clone());
        let partner_name = self
            .prog
            .roster
            .get(1)
            .map_or_else(|| String::from("Partner"), |m| m.nickname.clone());
        let hero_sp = self.prog.roster.first().map(|m| m.species);
        let partner_sp = self.prog.roster.get(1).map(|m| m.species);
        match raw {
            "Actor #0" | "Speaker #0" | "Hero" => (Some(hero_name), hero_sp),
            "Actor #1" | "Speaker #1" | "Partner" => (Some(partner_name), partner_sp),
            "Actor #10" | "Speaker #10" | "Caterpie" => (Some(String::from("Caterpie")), Some(10)),
            "Actor #12" | "Speaker #12" | "Butterfree" => {
                (Some(String::from("Butterfree")), Some(12))
            }
            "Actor #304" | "Speaker #304" | "Pelipper" => {
                (Some(String::from("Pelipper")), Some(304))
            }
            other => (Some(other.to_owned()), self.speaker_species(other)),
        }
    }

    fn speaker_species(&self, speaker: &str) -> Option<u16> {
        match speaker {
            "Partner" => self.prog.roster.get(1).map(|m| m.species),
            "Hero" => self.prog.roster.first().map(|m| m.species),
            "Butterfree" => Some(12),
            "Caterpie" => Some(10),
            "Pelipper" => Some(304),
            "Kangaskhan" => Some(115),
            "Persian" => Some(53),
            "Kecleon" => Some(377),
            "Gulpin" => Some(341),
            "Wigglytuff" => Some(40),
            "Makuhita" => Some(321),
            _ => None,
        }
    }

    /// Renders the Top screen for Quiz (logo + hero/partner preview), Ground Mode (team/location
    /// banner + portraits), or Facility menus.
    #[must_use]
    pub fn render_top(&self, text: &GameText, art: Option<&CampaignArt>, anim_tick: u32) -> Frame {
        if let Some(quiz) = &self.quiz {
            let mut frame = art
                .and_then(|a| a.quiz_sub.clone())
                .unwrap_or_else(|| Frame::filled([16, 24, 56, 255]));
            let preview: Option<SpeciesInfo> = match &quiz.phase {
                QuizPhase::Reveal {
                    nature,
                    starter,
                    page,
                } => {
                    let desc_len = self
                        .rom_quiz
                        .as_ref()
                        .map_or(0, |rq| rq.nature_descriptions[*nature].len());
                    if *page >= desc_len {
                        Some(*starter)
                    } else {
                        None
                    }
                }
                QuizPhase::Partner {
                    candidates, cursor, ..
                } => candidates.get(*cursor).copied(),
                QuizPhase::Naming {
                    starter,
                    partner,
                    target,
                    ..
                } => Some(match target {
                    NamingTarget::Hero => *starter,
                    NamingTarget::Partner => *partner,
                }),
                _ => None,
            };
            if let Some(sp) = preview {
                let hdr = format!("{} (#{:03})", sp.name, sp.id);
                text.render_box(&mut frame, (16, 136, 224, 44), &[&hdr], None);
                if let Some(a) = art {
                    if let Some(por) = a.portrait(sp.id, 0) {
                        text.render_portrait(&mut frame, por, 0);
                    }
                    if let Some(sprite_art) = a.sprite(sp.id)
                        && let Some(mut anim) = sprite_art.anim(IDLE_GROUP, 0, true)
                    {
                        anim.advance(anim_tick);
                        if let Some(img) = sprite_art.image(&anim) {
                            let placed = [PlacedSprite {
                                image: &img,
                                at: (196, 108),
                            }];
                            frame = compose_with_sprites(&[], &[], [0, 0, 0, 0], &placed)
                                .composite_over(&frame);
                        }
                    }
                }
            }
            return frame;
        }

        let mut frame = Frame::filled([16, 24, 48, 255]);
        if let Some(menu) = &self.facility {
            let mut rows = self.facility_rows(menu);
            rows.push(menu.status.clone());
            let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
            text.render_box(&mut frame, (12, 16, 232, 152), &refs, Some(menu.cursor));
            return frame;
        }

        let ch = self.current_chapter();
        let hdr = format!(
            "{} | Ch{}: {}",
            self.ground.map.name(),
            ch.chapter + 1,
            ch.title
        );
        text.render_box(&mut frame, (8, 8, 240, 28), &[&hdr], None);

        let rank = JobBoard::rescue_rank(self.prog.rescue_points);
        let bag_used = self.bag.slots[..BAG_SLOTS]
            .iter()
            .filter(|s| s.exists())
            .count();
        let bag_label = if self.story.bag_enabled() {
            format!("Bag: {bag_used}/{BAG_SLOTS}")
        } else {
            String::from("Bag: Locked")
        };
        let l0 = format!("Team: {} | Rank: {}", self.prog.team_name, rank.1);
        let l1 = format!(
            "Money: {}P | Bank: {}P | {bag_label}",
            self.bag.money, self.prog.savings
        );
        let l2 = format!(
            "Roster: {} | Friend Areas: {}",
            self.prog.roster.len(),
            self.prog.friend_areas.iter().filter(|&&f| f).count()
        );
        text.render_box(&mut frame, (8, 40, 240, 62), &[&l0, &l1, &l2], None);

        if let Some(a) = art {
            if let Some(hero) = self.prog.roster.first()
                && let Some(por) = a.portrait(hero.species, 0)
            {
                text.render_portrait(&mut frame, por, 0);
            }
            if let Some(partner) = self.prog.roster.get(1)
                && let Some(por) = a.portrait(partner.species, 0)
            {
                text.render_portrait(&mut frame, por, 3);
            }
        }
        if let Some(note) = &self.notice {
            text.render_box(&mut frame, (12, 144, 232, 36), &[note], None);
        }
        frame
    }

    /// Renders the Bottom screen for Quiz (watercolor backdrop + framed question/choices) or
    /// Ground Mode (`ground.sbin` map + animated sprites + dialogue/portraits).
    #[must_use]
    pub fn render_bottom(
        &self,
        text: &GameText,
        art: Option<&CampaignArt>,
        anim_tick: u32,
    ) -> Frame {
        if let Some(quiz) = &self.quiz {
            let mut frame = art
                .and_then(|a| a.quiz_bg.clone())
                .unwrap_or_else(|| Frame::filled([20, 32, 68, 255]));
            match &quiz.phase {
                QuizPhase::Questions {
                    order,
                    step,
                    cursor,
                    ..
                } => {
                    let (prompt, answers): (String, Vec<String>) = if let Some(rq) = &self.rom_quiz
                    {
                        let q_idx = if quiz.in_bonus && rq.questions.len() > 55 {
                            55
                        } else {
                            order[*step]
                        };
                        let q = &rq.questions[q_idx];
                        (
                            q.prompt.clone(),
                            q.answers.iter().map(|a| a.0.clone()).collect(),
                        )
                    } else {
                        let q = &QUIZ_POOL[order[*step]];
                        (
                            format!("Question {}/8: {}", *step + 1, q.prompt),
                            q.answers.iter().map(|&s| String::from(s)).collect(),
                        )
                    };
                    let ans_refs: Vec<&str> = answers.iter().map(String::as_str).collect();
                    let ans_h = (ans_refs.len() as i32 * 13 + 16).max(40);
                    text.render_box(&mut frame, (24, 16, 208, ans_h), &ans_refs, Some(*cursor));
                    text.render_dialogue(&mut frame, None, &prompt, None, 0);
                }
                QuizPhase::Gender { cursor, .. } => {
                    let prompt = self
                        .rom_quiz
                        .as_ref()
                        .map_or("Are you a boy or a girl?", |rq| rq.gender_prompt.as_str());
                    let lines = [prompt, "Boy", "Girl"];
                    text.render_box(&mut frame, (16, 40, 224, 96), &lines, Some(*cursor + 1));
                }
                QuizPhase::Reveal {
                    nature,
                    starter,
                    page,
                } => {
                    let body = if let Some(rq) = &self.rom_quiz {
                        let desc = &rq.nature_descriptions[*nature];
                        if let Some(p) = desc.get(*page) {
                            p.clone()
                        } else {
                            let mut vars = crate::text::TextVars::default();
                            vars.set_monster(0, starter.name);
                            vars.expand(&rq.reveal_species_msg)
                        }
                    } else {
                        format!(
                            "You seem to be {}! You match {} (#{:03})!",
                            NATURE_NAMES[*nature], starter.name, starter.id
                        )
                    };
                    text.render_dialogue(&mut frame, None, &body, None, 0);
                }
                QuizPhase::Partner {
                    candidates, cursor, ..
                } => {
                    const WINDOW: usize = 5;
                    let start = cursor
                        .saturating_sub(WINDOW / 2)
                        .min(candidates.len().saturating_sub(WINDOW));
                    let end = (start + WINDOW).min(candidates.len());
                    let mut rows = vec![String::from("Pick your Rescue Team partner:")];
                    for c in &candidates[start..end] {
                        rows.push(format!("{} (#{:03})", c.name, c.id));
                    }
                    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
                    text.render_box(
                        &mut frame,
                        (12, 20, 232, 148),
                        &refs,
                        Some(*cursor - start + 1),
                    );
                }
                QuizPhase::Naming {
                    target,
                    buffer,
                    cursor,
                    lowercase,
                    ..
                } => {
                    let prompt = match target {
                        NamingTarget::Hero => "What is your name?",
                        NamingTarget::Partner => self
                            .rom_quiz
                            .as_ref()
                            .map_or("What is your partner's nickname?", |rq| {
                                rq.partner_nick_prompt.as_str()
                            }),
                    };
                    let buf_line = format!("Name: {buffer}_");
                    text.render_box(&mut frame, (12, 8, 232, 36), &[prompt, &buf_line], None);
                    text.render_box(&mut frame, (12, 48, 232, 132), &[], None);
                    for idx in 0..NAMING_CELL_COUNT {
                        let col = idx % NAMING_COLS;
                        let row = idx / NAMING_COLS;
                        let x = 22 + col as i32 * 21;
                        let y = 60 + row as i32 * 22;
                        let label = naming_cell_label(idx, *lowercase);
                        let selected = idx == *cursor;
                        if selected {
                            text.render_line(&mut frame, x - 6, y, ">", 6);
                        }
                        let colour = if selected { 6 } else { 7 };
                        text.render_line(&mut frame, x, y, label, colour);
                    }
                    text.render_line(&mut frame, 22, 152, "A:Pick  B:Del  Start:OK", 7);
                }
            }
            return frame;
        }

        let active_gmap = art.and_then(|a| {
            self.active_map_id
                .and_then(|id| a.map_by_id(id))
                .or_else(|| a.map(self.ground.map))
        });
        let mut frame = if let Some(a) = art
            && let Some(gmap) = active_gmap
        {
            let max_x = (gmap.width_px - SCREEN_WIDTH as i32).max(0);
            let max_y = (gmap.height_px - SCREEN_HEIGHT as i32).max(0);
            let cam_x = (self.ground.player_x - SCREEN_WIDTH as i32 / 2).clamp(0, max_x);
            let cam_y = (self.ground.player_y - SCREEN_HEIGHT as i32 / 2).clamp(0, max_y);
            let mut layers = gmap.layers.clone();
            for l in &mut layers {
                l.scroll_x = cam_x;
                l.scroll_y = cam_y;
            }
            let partner_id = self.prog.roster.get(1).map_or(0, |m| m.species);
            let mut actors: Vec<(i32, SpriteImage, (i32, i32))> = Vec::new();
            if let Some(vm) = &self.script
                && !vm.lives.is_empty()
            {
                for life in &vm.lives {
                    if let Some(sp) = self.actor_species(life.owner_id)
                        && let Some(sa) = a.sprite(sp)
                        && let Some(mut anim) =
                            sa.anim(IDLE_GROUP, usize::from(life.facing) % 8, true)
                    {
                        anim.advance(anim_tick);
                        if let Some(img) = sa.image(&anim) {
                            let ax = life.pos.0 >> 8;
                            let ay = life.pos.1 >> 8;
                            actors.push((ay, img, (ax - cam_x, ay - cam_y)));
                        }
                    }
                }
            } else {
                if let Some(hero) = self.prog.roster.first()
                    && let Some(sa) = a.sprite(hero.species)
                    && let Some(mut anim) =
                        sa.anim(IDLE_GROUP, usize::from(self.ground.facing) % 8, true)
                {
                    anim.advance(anim_tick);
                    if let Some(img) = sa.image(&anim) {
                        let sx = self.ground.player_x - cam_x;
                        let sy = self.ground.player_y - cam_y;
                        actors.push((self.ground.player_y, img, (sx, sy)));
                    }
                }
                for npc in self.ground.npcs_for(&self.placements) {
                    if let Some(sp) = npc_species(npc.action, partner_id)
                        && let Some(sa) = a.sprite(sp)
                        && let Some(mut anim) = sa.anim(IDLE_GROUP, 0, true)
                    {
                        anim.advance(anim_tick);
                        if let Some(img) = sa.image(&anim) {
                            actors.push((npc.y, img, (npc.x - cam_x, npc.y - cam_y)));
                        }
                    }
                }
            }
            actors.sort_by_key(|a| a.0);
            let placed: Vec<PlacedSprite<'_>> = actors
                .iter()
                .map(|(_, img, at)| PlacedSprite {
                    image: img,
                    at: *at,
                })
                .collect();
            if placed.is_empty() {
                compose(&layers, &gmap.palettes, [16, 24, 48, 255])
            } else {
                compose_with_sprites(&layers, &gmap.palettes, [16, 24, 48, 255], &placed)
            }
        } else {
            let mut f = Frame::filled([28, 64, 44, 255]);
            for exit in self.ground.exits_for(&self.placements) {
                fill_box(
                    &mut f,
                    exit.x1,
                    exit.y1,
                    exit.x2 - exit.x1,
                    exit.y2 - exit.y1,
                    [200, 168, 56, 255],
                );
            }
            for npc in self.ground.npcs_for(&self.placements) {
                fill_box(&mut f, npc.x - 6, npc.y - 6, 12, 12, [96, 210, 240, 255]);
                text.render_line(&mut f, npc.x - 16, npc.y - 18, npc.label, 7);
            }
            fill_box(
                &mut f,
                self.ground.player_x - 6,
                self.ground.player_y - 6,
                12,
                12,
                [248, 224, 64, 255],
            );
            f
        };

        if let Some(vm) = &self.script {
            if vm.fade.alpha > 0 {
                apply_screen_fade(&mut frame, vm.fade.alpha, vm.fade.color);
            }
            if vm.dialogue.open {
                let hero_name = self
                    .prog
                    .roster
                    .first()
                    .map_or("Hero", |m| m.nickname.as_str());
                let partner_name = self
                    .prog
                    .roster
                    .get(1)
                    .map_or("Partner", |m| m.nickname.as_str());
                let vars =
                    TextVars::with_party(hero_name, partner_name, Some(&self.prog.team_name));
                let body = vars.expand(&vm.dialogue.text);
                let (speaker_opt, sp_opt) = self.resolve_speaker(&vm.dialogue.speaker_name);
                let (slot_pos, expr) = vm.dialogue.portrait_slot.unwrap_or((0, 0));
                let por = art.and_then(|a| sp_opt.and_then(|sp| a.portrait(sp, expr)));
                text.render_dialogue(
                    &mut frame,
                    speaker_opt.as_deref(),
                    &body,
                    por,
                    usize::from(slot_pos),
                );
                if !vm.dialogue.choices.is_empty() {
                    let labels: Vec<&str> =
                        vm.dialogue.choices.iter().map(|c| c.0.as_str()).collect();
                    let box_h = (labels.len() as i32 * 13 + 16).max(36);
                    text.render_box(
                        &mut frame,
                        (160, 128 - box_h, 88, box_h),
                        &labels,
                        Some(vm.dialogue.choice_cursor),
                    );
                }
            }
        }
        frame
    }
}

fn ground_map_from_id(map_id: i16) -> Option<GroundMap> {
    match map_id {
        1 => Some(GroundMap::TownSquare),
        2 => Some(GroundMap::PelipperPostOffice),
        9 => Some(GroundMap::BaseOutside),
        13 => Some(GroundMap::TeamBase),
        14 => Some(GroundMap::MakuhitaDojo),
        15 => Some(GroundMap::LuminousCave),
        _ => None,
    }
}

fn apply_screen_fade(frame: &mut Frame, alpha: u8, color: [u8; 3]) {
    let inv = u16::from(255 - alpha);
    let a = u16::from(alpha);
    for px in frame.pixels.chunks_exact_mut(4) {
        px[0] = ((u16::from(px[0]) * inv + u16::from(color[0]) * a) / 255) as u8;
        px[1] = ((u16::from(px[1]) * inv + u16::from(color[1]) * a) / 255) as u8;
        px[2] = ((u16::from(px[2]) * inv + u16::from(color[2]) * a) / 255) as u8;
    }
}

trait FrameCompositeExt {
    fn composite_over(self, base: &Frame) -> Frame;
}

impl FrameCompositeExt for Frame {
    fn composite_over(self, base: &Frame) -> Frame {
        let mut out = base.clone();
        for (dst, src) in out
            .pixels
            .chunks_exact_mut(4)
            .zip(self.pixels.chunks_exact(4))
        {
            if src[3] != 0 {
                dst.copy_from_slice(src);
            }
        }
        out
    }
}

fn npc_species(action: NpcAction, partner_id: u16) -> Option<u16> {
    match action {
        NpcAction::PartnerChat => Some(partner_id),
        NpcAction::Facility(FacilityKind::KangaskhanStorage) => Some(115),
        NpcAction::Facility(FacilityKind::FelicityBank) => Some(53),
        NpcAction::Facility(FacilityKind::KecleonShop) => Some(377),
        NpcAction::Facility(FacilityKind::LinkShop) => Some(341),
        NpcAction::Facility(FacilityKind::WigglytuffClub) => Some(40),
        NpcAction::Facility(FacilityKind::MakuhitaDojo) => Some(321),
        NpcAction::Facility(FacilityKind::PelipperBoard) => Some(304),
        NpcAction::Mailbox
        | NpcAction::AdventureExit
        | NpcAction::Facility(FacilityKind::LuminousCave)
        | NpcAction::TeamRoster => None,
    }
}

fn fill_box(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, c: [u8; 4]) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(SCREEN_WIDTH as i32);
    let y1 = (y + h).min(rescue_render::SCREEN_HEIGHT as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            let idx = ((py as u32 * SCREEN_WIDTH + px as u32) * 4) as usize;
            frame.pixels[idx..idx + 4].copy_from_slice(&c);
        }
    }
}

const DOJO_MAZES: &[(&str, u8)] = &[
    ("Normal Maze", 0x4B),
    ("Fire Maze", 0x4C),
    ("Water Maze", 0x4D),
    ("Grass Maze", 0x4E),
    ("Electric Maze", 0x4F),
    ("Ice Maze", 0x50),
    ("Fighting Maze", 0x51),
    ("Ground Maze", 0x52),
    ("Flying Maze", 0x53),
    ("Psychic Maze", 0x54),
    ("Poison Maze", 0x55),
    ("Bug Maze", 0x56),
    ("Rock Maze", 0x57),
    ("Ghost Maze", 0x58),
    ("Dragon Maze", 0x59),
    ("Dark Maze", 0x5A),
    ("Steel Maze", 0x5B),
    ("Team Hydro", 0x5C),
];

fn friend_area_name(idx: usize) -> String {
    match idx {
        0 => String::from("Power Plant"),
        1 => String::from("Wild Plains"),
        2 => String::from("Mist-Rise Forest"),
        3 => String::from("Flyaway Forest"),
        4 => String::from("Overgrown Forest"),
        5 => String::from("Energetic Forest"),
        6 => String::from("Mushroom Forest"),
        7 => String::from("Healing Forest"),
        8 => String::from("Transform Forest"),
        9 => String::from("Secretive Forest"),
        _ => format!("Friend Area {idx}"),
    }
}

fn friend_area_price(idx: usize) -> u32 {
    match idx {
        0..=5 => 200,
        6..=15 => 500,
        _ => 1000,
    }
}

/// Ensures unused MailType check or unused constant warning never triggers.
const _: u8 = MailType::Open as u8;
const _: usize = std::mem::size_of::<JobRecord>();

#[cfg(test)]
mod tests {
    use super::*;

    fn btn(b: DsButton) -> ButtonState {
        let mut s = ButtonState::default();
        s.set(b, true);
        s
    }

    #[test]
    fn reveal_advances_directly_to_partner_without_hero_override() {
        let mut camp = CampaignState::new_game(0x1234_5678);
        // 8 questions + gender -> Reveal.
        for _ in 0..9 {
            camp.tick(ButtonState::default(), btn(DsButton::A));
        }
        let suggested = match &camp.quiz.as_ref().unwrap().phase {
            QuizPhase::Reveal { starter, page, .. } => {
                assert_eq!(*page, 0);
                *starter
            }
            other => panic!("expected Reveal phase, got {other:?}"),
        };

        // Pressing A advances directly to Partner (no ChooseHero override).
        camp.tick(ButtonState::default(), btn(DsButton::A));
        match &camp.quiz.as_ref().unwrap().phase {
            QuizPhase::Partner {
                starter,
                candidates,
                ..
            } => {
                assert_eq!(*starter, suggested);
                assert!(
                    !candidates
                        .iter()
                        .any(|c| c.id == suggested.id || c.primary_type == suggested.primary_type)
                );
            }
            other => panic!("expected Partner phase, got {other:?}"),
        }

        // Confirm partner -> Naming (Hero), then confirm Hero + Partner -> roster at Level 1.
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert!(matches!(
            camp.quiz.as_ref().unwrap().phase,
            QuizPhase::Naming {
                target: NamingTarget::Hero,
                ..
            }
        ));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert!(matches!(
            camp.quiz.as_ref().unwrap().phase,
            QuizPhase::Naming {
                target: NamingTarget::Partner,
                ..
            }
        ));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert!(camp.quiz.is_none());
        assert_eq!(camp.prog.roster[0].species, suggested.id);
        assert_eq!(camp.prog.roster[0].level, 1);
    }

    #[test]
    fn quiz_naming_step_edits_and_stores_hero_and_partner_names() {
        let mut camp = CampaignState::new_game(0x1234_5678);
        // 8 questions + gender + reveal + partner -> Naming (Hero).
        for _ in 0..11 {
            camp.tick(ButtonState::default(), btn(DsButton::A));
        }
        let (starter_name, partner_name) = match &camp.quiz.as_ref().unwrap().phase {
            QuizPhase::Naming {
                starter,
                partner,
                target: NamingTarget::Hero,
                buffer,
                cursor,
                ..
            } => {
                assert_eq!(buffer, &default_nickname(starter.name));
                assert_eq!(*cursor, NAMING_OK_IDX);
                (starter.name, partner.name)
            }
            other => panic!("expected Naming Hero phase, got {other:?}"),
        };

        // Backspace all characters with B, then enter "ACE" and confirm with Start.
        for _ in 0..MAX_NAME_LEN {
            camp.tick(ButtonState::default(), btn(DsButton::B));
        }
        // Cursor starts at 29 (row 2, col 9). Move Up twice -> row 0, col 9 ('J').
        camp.tick(ButtonState::default(), btn(DsButton::Up));
        camp.tick(ButtonState::default(), btn(DsButton::Up));
        // Move Right once -> row 0, col 0 ('A').
        camp.tick(ButtonState::default(), btn(DsButton::Right));
        camp.tick(ButtonState::default(), btn(DsButton::A)); // 'A'
        camp.tick(ButtonState::default(), btn(DsButton::Right));
        camp.tick(ButtonState::default(), btn(DsButton::Right));
        camp.tick(ButtonState::default(), btn(DsButton::A)); // 'C'
        camp.tick(ButtonState::default(), btn(DsButton::Right));
        camp.tick(ButtonState::default(), btn(DsButton::Right));
        camp.tick(ButtonState::default(), btn(DsButton::A)); // 'E'
        camp.tick(ButtonState::default(), btn(DsButton::Start));

        // Now in Naming (Partner). Clear buffer with B and confirm empty -> falls back to species name.
        assert!(matches!(
            camp.quiz.as_ref().unwrap().phase,
            QuizPhase::Naming {
                target: NamingTarget::Partner,
                ..
            }
        ));
        for _ in 0..MAX_NAME_LEN {
            camp.tick(ButtonState::default(), btn(DsButton::B));
        }
        camp.tick(ButtonState::default(), btn(DsButton::A)); // cursor is on OK
        assert!(camp.quiz.is_none());
        assert_eq!(camp.prog.roster[0].nickname, "ACE");
        assert_eq!(camp.prog.roster[1].nickname, default_nickname(partner_name));
        assert!(!starter_name.is_empty());
    }

    #[test]
    fn partner_filtering_excludes_starter_and_same_type() {
        let pikachu = starter_for(0, 1); // Pikachu (Electric)
        assert_eq!(pikachu.id, 25);
        let list = eligible_partners(pikachu);
        assert!(
            !list
                .iter()
                .any(|c| c.id == 25 || c.primary_type == StarterType::Electric)
        );
        assert_eq!(list.len(), 9);

        let charmander = starter_for(0, 0); // Charmander (Fire)
        assert_eq!(charmander.id, 4);
        let fire_filtered = eligible_partners(charmander);
        assert!(
            !fire_filtered
                .iter()
                .any(|c| c.primary_type == StarterType::Fire)
        );
        assert_eq!(fire_filtered.len(), 7);
    }

    #[test]
    fn quiz_ground_mode_facilities_and_full_campaign_to_credits_work() {
        let mut camp = CampaignState::new_game(0x9876_5432);
        // 1. Complete 8-question Personality Quiz + Gender + Reveal + Partner + Naming (Hero & Partner).
        for _ in 0..13 {
            assert_eq!(
                camp.tick(ButtonState::default(), btn(DsButton::A)),
                CampaignOutcome::Stay
            );
        }
        assert!(camp.quiz.is_none());
        assert_eq!(camp.prog.roster.len(), 2);
        assert_eq!(camp.prog.active_team().len(), 2);
        assert_eq!(camp.prog.roster[0].level, 1);
        assert_eq!(camp.prog.roster[1].level, 1);
        assert_eq!(camp.prog.roster[0].iq, 1);
        assert!(camp.prog.owns_friend_area(0));

        // Dismiss 4 opening script dialogue lines -> enters Tiny Woods (dungeon 0, floor 1).
        for _ in 0..3 {
            assert_eq!(
                camp.tick(ButtonState::default(), btn(DsButton::A)),
                CampaignOutcome::Stay
            );
        }
        assert_eq!(
            camp.tick(ButtonState::default(), btn(DsButton::A)),
            CampaignOutcome::EnterDungeon {
                dungeon_id: 0,
                floor: 1,
            }
        );
        assert!(camp.script.is_none());

        // Clear Tiny Woods -> Butterfree/Caterpie celebration -> TeamBase.
        camp.on_dungeon_cleared(0, 3);
        assert_eq!(camp.chapter, 1);
        while camp.script.is_some() {
            camp.tick(ButtonState::default(), btn(DsButton::A));
        }

        // 2. Ground Mode exit transitions: TeamBase -> BaseOutside -> TownSquare.
        assert_eq!(camp.ground.map, GroundMap::TeamBase);
        camp.ground.player_x = 128;
        camp.ground.player_y = 160;
        camp.tick(ButtonState::default(), ButtonState::default());
        assert_eq!(camp.ground.map, GroundMap::BaseOutside);
        camp.ground.player_x = 224;
        camp.ground.player_y = 136;
        camp.tick(ButtonState::default(), ButtonState::default());
        assert_eq!(camp.ground.map, GroundMap::TownSquare);

        // 3. Test Town Facilities: Bank deposit & withdraw.
        camp.facility = Some(FacilityMenu::new(FacilityKind::FelicityBank));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.savings, 100);
        camp.tick(ButtonState::default(), btn(DsButton::Down));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.savings, 0);
        camp.tick(ButtonState::default(), btn(DsButton::B));

        // Kangaskhan storage: Deposit (mode 0) -> Right -> Withdraw (mode 1).
        camp.facility = Some(FacilityMenu::new(FacilityKind::KangaskhanStorage));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.storage_count(0x46), 1);
        camp.tick(ButtonState::default(), btn(DsButton::Right));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.storage_count(0x46), 0);
        camp.tick(ButtonState::default(), btn(DsButton::B));

        // Link Shop: cursor down to slot 2 (index 1) and link.
        camp.facility = Some(FacilityMenu::new(FacilityKind::LinkShop));
        camp.tick(ButtonState::default(), btn(DsButton::Down));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_ne!(camp.prog.roster[0].moves[1].flags & MoveSlot::LINKED, 0);
        camp.tick(ButtonState::default(), btn(DsButton::B));

        // 4. Pelipper Post Office job board accept + take + dungeon completion + rewards.
        let mut pel = FacilityMenu::new(FacilityKind::PelipperBoard);
        pel.cursor = 1;
        camp.facility = Some(pel);
        camp.tick(ButtonState::default(), btn(DsButton::A)); // Accept job #0
        camp.tick(ButtonState::default(), btn(DsButton::Right)); // Switch to Accepted tab
        camp.tick(ButtonState::default(), btn(DsButton::A)); // Take job #0
        camp.tick(ButtonState::default(), btn(DsButton::B));
        let job_d = camp.prog.missions.accepted[0].dungeon_id;
        let job_f = camp.prog.missions.accepted[0].floor;
        camp.on_dungeon_cleared(job_d, job_f);
        assert!(camp.prog.rescue_points > 0);
        while camp.script.is_some() {
            camp.tick(ButtonState::default(), btn(DsButton::A));
        }

        // 5. Render frames without panicking.
        let text = GameText::fallback();
        let top = camp.render_top(&text, None, 0);
        let bot = camp.render_bottom(&text, None, 0);
        assert!(top.pixels.len() > 100);
        assert!(bot.pixels.len() > 100);

        // 6. Clear remaining chapters through Sky Tower -> triggers Main Story Credits -> Post-Game.
        while !camp.current_chapter().triggers_credits {
            let d = camp.current_chapter().dungeon_id;
            let f = camp.current_chapter().floor_goal;
            camp.on_dungeon_cleared(d, f);
            while camp.script.is_some() {
                assert_ne!(
                    camp.tick(ButtonState::default(), btn(DsButton::A)),
                    CampaignOutcome::ShowCredits
                );
            }
        }
        let sky = camp.current_chapter();
        assert!(sky.triggers_credits);
        camp.on_dungeon_cleared(sky.dungeon_id, sky.floor_goal);
        assert_eq!(
            camp.tick(ButtonState::default(), btn(DsButton::A)),
            CampaignOutcome::ShowCredits
        );
        assert_eq!(camp.current_chapter().title, "Stormy Sea (Post-Game)");
    }

    #[test]
    fn quiz_top_screen_does_not_render_team_hud() {
        let camp = CampaignState::new_game(0xABCD_1234);
        let text = GameText::fallback();
        let top = camp.render_top(&text, None, 0);
        assert_eq!(top, Frame::filled([16, 24, 56, 255]));
    }

    #[test]
    fn opening_cutscene_sets_scenario_and_disables_bag_for_tiny_woods() {
        let mut camp = CampaignState::new_game(0x1122_3344);
        for _ in 0..13 {
            assert_eq!(
                camp.tick(ButtonState::default(), btn(DsButton::A)),
                CampaignOutcome::Stay
            );
        }
        assert!(camp.quiz.is_none());
        assert!(!camp.story.bag_enabled());
        let mut audio = Vec::new();
        camp.drain_audio(&mut audio);
        assert!(
            audio
                .iter()
                .any(|c| matches!(c, AudioCommand::PlayBgm(BgmId(1))))
        );

        for _ in 0..3 {
            assert_eq!(
                camp.tick(ButtonState::default(), btn(DsButton::A)),
                CampaignOutcome::Stay
            );
        }
        assert_eq!(
            camp.tick(ButtonState::default(), btn(DsButton::A)),
            CampaignOutcome::EnterDungeon {
                dungeon_id: 0,
                floor: 1,
            }
        );
        assert_eq!(camp.story.vars.get_pair(VAR_SCENARIO_MAIN), (2, 1));
        assert!(!camp.story.bag_enabled());
    }

    #[test]
    fn tiny_woods_clear_runs_caterpie_cutscene_and_enables_bag() {
        let mut camp = CampaignState::new_game(0x5566_7788);
        camp.finish_quiz(PIKACHU, CHARMANDER, "Pikachu", "Charmander");
        while camp.script.is_some() {
            camp.tick(ButtonState::default(), btn(DsButton::A));
        }
        assert!(!camp.story.bag_enabled());

        camp.on_dungeon_cleared(0, 3);
        assert_eq!(camp.chapter, 1);
        while camp.script.is_some() {
            camp.tick(ButtonState::default(), btn(DsButton::A));
        }
        assert_eq!(camp.story.vars.get_pair(VAR_SCENARIO_MAIN), (3, 0));
        assert!(camp.story.bag_enabled());
        let locals = [0i16; 4];
        assert_eq!(
            camp.story
                .vars
                .get_elem(VAR_DUNGEON_CLEAR_LIST, 0, &locals, &camp.computed),
            1
        );
    }

    #[test]
    fn sector_placements_spawn_npcs_and_exits_and_fallback_when_empty() {
        use crate::scripts::SectorPlacement;
        use rescue_formats::script::{SectorActor, SectorEvent, SectorObject};

        let mut placements = GroundPlacementLibrary::default();
        placements.insert(
            GroundMap::TownSquare.id(),
            0,
            0,
            SectorPlacement {
                actors: vec![SectorActor {
                    kind: 377, // Kecleon
                    facing: 0,
                    x: 160,
                    y: 72,
                    script_index: 0,
                }],
                objects: vec![],
                events: vec![SectorEvent {
                    width: 4,
                    height: 2,
                    x: 108,
                    y: 156,
                    kind: GroundMap::MakuhitaDojo.id(),
                    script_index: 1,
                }],
            },
        );
        placements.insert(
            GroundMap::BaseOutside.id(),
            0,
            0,
            SectorPlacement {
                actors: vec![],
                objects: vec![SectorObject {
                    kind: 13, // Mailbox
                    facing: 0,
                    width: 2,
                    height: 2,
                    x: 90,
                    y: 96,
                    script_index: 0,
                }],
                events: vec![],
            },
        );

        let mut world = GroundWorld {
            map: GroundMap::TownSquare,
            ..GroundWorld::default()
        };
        let npcs = world.npcs_for(&placements);
        assert_eq!(npcs.len(), 1);
        assert_eq!(
            npcs[0].action,
            NpcAction::Facility(FacilityKind::KecleonShop)
        );
        assert_eq!(npcs[0].x, 160);

        let exits = world.exits_for(&placements);
        assert_eq!(exits.len(), 1);
        assert_eq!(exits[0].target_map, GroundMap::MakuhitaDojo);

        // Unmapped FriendArea falls back to built-in layout.
        world.map = GroundMap::FriendArea(0);
        assert!(!world.npcs_for(&placements).is_empty());
        assert!(!world.exits_for(&placements).is_empty());
    }

    #[test]
    fn story_progression_and_morning_wakeup_deliver_daily_mail() {
        let mut camp = CampaignState::new_ground_hub(0x9988_7766);
        // Simulate clearing Sky Tower (chapter 12, dungeon 17).
        camp.story.vars.set_scenario(VAR_SCENARIO_MAIN, 14, 0);
        camp.sync_chapter_from_story();
        assert_eq!(camp.chapter, 12);

        camp.on_dungeon_cleared(17, 34);
        assert_eq!(camp.story.vars.get_pair(VAR_SCENARIO_MAIN), (15, 0));
        camp.sync_chapter_from_story();
        assert_eq!(camp.chapter, 13);

        // New day delivers daily mail, refreshes jobs, and starts morning wake-up cutscene.
        camp.script = None;
        camp.start_new_day();
        assert_eq!(camp.day, 2);
        assert!(camp.script.is_some());
        assert!(camp.story.jobs.mailbox.iter().any(|j| !j.is_empty()));
    }

    #[test]
    fn retail_facilities_use_rom_tables_and_job_store() {
        use rescue_data::item::Item as RomItem;
        use rescue_data::moves::{Learnset, Move};
        use rescue_data::species::Species;

        let mut gd = GameData::empty();
        gd.items.resize(
            0x50,
            RomItem {
                id: 0,
                name: String::new(),
                buy_price: 0,
                sell_price: 0,
                category: 0,
                icon: 0,
                description: String::new(),
                ai_flags: [false; 3],
                move_id: 0,
                order: 0,
                spawn_amount: [0; 2],
                palette: 0,
                action: 0,
            },
        );
        gd.items[0x46] = RomItem {
            id: 0x46,
            name: String::from("Oran Berry"),
            buy_price: 150,
            sell_price: 75,
            ..gd.items[0x46].clone()
        };

        let blank_sp = Species {
            id: 0,
            name: String::new(),
            category: String::new(),
            palette: 0,
            body_size: 0,
            movement_speed: 0,
            portrait_flags: 0,
            types: [0; 2],
            movement_type: 0,
            friend_area: 0,
            abilities: [0; 2],
            shadow_size: 0,
            regen_speed: 0,
            regen_flag: false,
            can_move: false,
            chance_asleep: 0,
            base_hp: 0,
            exp_yield: 0,
            base_attack: [0; 2],
            base_defense: [0; 2],
            weight: 0,
            size: 0,
            pre_evolution: (-1, 0),
            evolution_requirement: (0, 0),
            dex: [0; 2],
            recruit_rate: 0,
            alphabet_parent: [0; 2],
            byte_12: 0,
            byte_33: 0,
        };
        gd.species.resize(27, blank_sp.clone());
        gd.species[25] = Species {
            id: 25,
            name: String::from("Pikachu"),
            ..blank_sp.clone()
        };
        gd.species[26] = Species {
            id: 26,
            name: String::from("Raichu"),
            pre_evolution: (25, 0),
            evolution_requirement: (16, 0),
            ..blank_sp
        };

        let blank_mv = Move {
            id: 0,
            name: String::new(),
            base_power: 0,
            kind: 0,
            targeting: [0; 2],
            base_pp: 10,
            ai_weight: 0,
            accuracy: [0; 3],
            chained_hits: 0,
            max_upgrade: 0,
            crit_chance: 0,
            magic_coat: false,
            snatchable: false,
            uses_mouth: false,
            cannot_hit_frozen: false,
            ignores_taunted: false,
            range: 0,
            description: String::new(),
            use_text: String::new(),
        };
        gd.moves.resize(160, blank_mv.clone());
        gd.moves[0x054] = Move {
            id: 0x054,
            name: String::from("ThunderShock"),
            base_pp: 30,
            ..blank_mv.clone()
        };
        gd.moves[0x09A] = Move {
            id: 0x09A,
            name: String::from("Growl"),
            base_pp: 40,
            ..blank_mv
        };
        gd.learnsets.resize(27, Learnset::default());
        gd.learnsets[25].level_up.push((0x054, 1));

        let mut camp = CampaignState::new_ground_hub(0x1122_3344).with_game_data(gd);
        camp.bag.money = 500;

        // Kecleon Shop uses real buy/sell prices (150P buy, 75P sell for Oran Berry 0x46).
        camp.facility = Some(FacilityMenu::new(FacilityKind::KecleonShop));
        let rows = camp.facility_rows(camp.facility.as_ref().unwrap());
        assert!(rows[0].contains("Oran Berry"));
        assert!(rows[0].contains("150P"));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.bag.money, 350);

        // Felicity Bank supports arbitrary amounts (+100 via Right -> 200P).
        camp.facility = Some(FacilityMenu::new(FacilityKind::FelicityBank));
        camp.tick(ButtonState::default(), btn(DsButton::Right));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.savings, 200);
        assert_eq!(camp.bag.money, 150);

        // Gulpin Link Shop Remember mode (sub_mode 1) remembers ThunderShock with real PP 30.
        let mut link = FacilityMenu::new(FacilityKind::LinkShop);
        link.sub_mode = 1;
        camp.facility = Some(link);
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.roster[0].moves[2].id, 0x054);
        assert_eq!(camp.prog.roster[0].moves[2].pp, 30);

        // Luminous Cave checks real evolution table + level requirement.
        camp.facility = Some(FacilityMenu::new(FacilityKind::LuminousCave));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.roster[0].species, 25); // Lv 1 < Lv 16
        camp.prog.roster[0].level = 16;
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.roster[0].species, 26); // Evolved to Raichu

        // Pelipper Board displays Normal..Lucario rank from StoryState::rescue_rank_points.
        camp.story.rescue_rank_points = 15_000;
        let pel = FacilityMenu::new(FacilityKind::PelipperBoard);
        let pel_rows = camp.facility_rows(&pel);
        assert!(pel_rows[0].contains("Lucario Rank"));
    }
}
