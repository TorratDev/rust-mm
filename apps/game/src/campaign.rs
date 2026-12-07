//! Full campaign progression, personality quiz, ground mode maps/NPCs/exits, Pelipper job
//! board, and town facilities (#695):
//! - Personality quiz -> starter + partner -> Rescue Team initialization.
//! - Ground mode (`docs/re/ground-mode.md`): Team Base, Base Outside, Pokémon Square, Pelipper
//!   Post Office, Makuhita Dojo, Luminous Cave, and Friend Area visits.
//! - Story chapters (`Tiny Woods` through `Sky Tower` credits and post-game chapters).
//! - Town facilities: Kangaskhan Storage, Felicity Bank, Kecleon Shop, Link Shop, Pelipper Post
//!   Office, Makuhita Dojo, Luminous Cave, and Wigglytuff Friend Areas.

use rescue_platform::{ButtonState, DsButton};
use rescue_render::bg::{Frame, compose};
use rescue_render::sprite::{PlacedSprite, SpriteImage, compose_with_sprites};
use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};
use rescue_sim::campaign_missions::{JobBoard, JobRecord, MailType};
use rescue_sim::campaign_script::{ScriptOp, ScriptVm, ScriptWait};
use rescue_sim::items::{BAG_SLOTS, Bag, Item};
use rescue_sim::progression::{FRIEND_AREA_COUNT, Progression, RosterMember};
use rescue_sim::rng::GlobalRng;
use rescue_sim::state::MoveSlot;

use crate::campaign_art::{CampaignArt, RomQuizData};
use crate::dungeon::IDLE_GROUP;
use crate::text::GameText;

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

    /// Moves the player 2 px/frame (walk) or 4 px/frame (B held) and returns triggered exit or
    /// interacted NPC if A was pressed.
    pub fn step_input(&mut self, held: ButtonState, pressed: ButtonState) -> Option<NpcAction> {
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

        let exits = self.exits();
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
            for npc in self.npcs() {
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
    pub status: String,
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

/// Full campaign controller spanning Quiz, Script Cutscenes, Ground Mode, Town Facilities, and
/// Dungeon Transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CampaignState {
    pub prog: Progression,
    pub bag: Bag,
    pub rng: GlobalRng,
    pub chapter: u8,
    pub quiz: Option<QuizState>,
    pub rom_quiz: Option<RomQuizData>,
    pub ground: GroundWorld,
    pub script: Option<ScriptVm>,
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
            bag: Bag::default(),
            rng,
            chapter: 0,
            quiz: Some(QuizState::new(order)),
            rom_quiz: None,
            ground: GroundWorld::default(),
            script: None,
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
        Self {
            prog: Progression::new(),
            bag: Bag::default(),
            rng,
            chapter: 0,
            quiz: Some(QuizState::new(order)),
            rom_quiz: Some(rq),
            ground: GroundWorld::default(),
            script: None,
            facility: None,
            notice: None,
        }
    }

    /// Starts directly in the Ground Mode hub (`TeamBase`), skipping the quiz and tutorial
    /// (used by the dev-only menu).
    #[must_use]
    pub fn new_ground_hub(seed: u32) -> Self {
        let mut camp = Self::new_game(seed);
        camp.init_team(PIKACHU, CHARMANDER, PIKACHU.name, CHARMANDER.name);
        camp.quiz = None;
        camp.script = None;
        camp.ground = GroundWorld::default();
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
        let starter = RosterMember {
            species: starter_info.id,
            level: 1,
            iq: 1,
            hp: 20,
            max_hp: 20,
            attack: [8, 8],
            defence: [7, 7],
            moves: [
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
            ],
            nickname: hero_name.to_owned(),
            ..RosterMember::default()
        };
        let partner = RosterMember {
            species: partner_info.id,
            level: 1,
            iq: 1,
            hp: 18,
            max_hp: 18,
            attack: [8, 8],
            defence: [7, 7],
            moves: [
                MoveSlot {
                    flags: MoveSlot::HOLDS_MOVE,
                    id: 0x09A,
                    pp: 30,
                    ..MoveSlot::default()
                },
                MoveSlot::default(),
                MoveSlot::default(),
                MoveSlot::default(),
            ],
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
        self.bag.add(Item::new(0x46, 1));
        self.bag.add_money(500);
        let unlocked = [0, 1, 2];
        self.prog
            .missions
            .generate_pelipper_jobs(&mut self.rng, &unlocked);
    }

    /// Completes the Personality Quiz and runs the Tiny Woods opening tutorial script.
    fn finish_quiz(
        &mut self,
        starter_info: SpeciesInfo,
        partner_info: SpeciesInfo,
        hero_name: &str,
        partner_name: &str,
    ) {
        self.init_team(starter_info, partner_info, hero_name, partner_name);
        let mut vm = ScriptVm::new(vec![
            ScriptOp::ShowText {
                speaker: String::from("Narrator"),
                text: String::from("You awaken in a forest clearing..."),
            },
            ScriptOp::ShowText {
                speaker: String::from("Partner"),
                text: format!("Whoa! Are you okay? You're a {}!", starter_info.name),
            },
            ScriptOp::ShowText {
                speaker: String::from("Butterfree"),
                text: String::from("Please help! My Caterpie fell into Tiny Woods!"),
            },
            ScriptOp::ShowText {
                speaker: String::from("Partner"),
                text: String::from("Let's save Caterpie! Arrows move, X attacks, reach stairs!"),
            },
            ScriptOp::EnterDungeon {
                dungeon_id: 0,
                floor: 1,
            },
            ScriptOp::End,
        ]);
        let _ = vm.step(&mut self.prog);
        self.script = Some(vm);
        self.quiz = None;
    }

    /// Called when the current campaign dungeon is cleared; updates missions, chapter story, and
    /// launches the post-dungeon clear script (or Credits on Sky Tower clear).
    pub fn on_dungeon_cleared(&mut self, dungeon_id: u8, max_floor_reached: u8) {
        let done = self
            .prog
            .missions
            .mark_dungeon_complete(dungeon_id, max_floor_reached);
        let rewards = self.prog.claim_mission_rewards(&mut self.bag);

        let cur = self.current_chapter();
        let cleared_story = dungeon_id == cur.dungeon_id;
        let mut ops = Vec::new();
        if done > 0 {
            let pts: i32 = rewards.iter().map(|r| r.rank_points).sum();
            ops.push(ScriptOp::ShowText {
                speaker: String::from("Pelipper"),
                text: format!("Cleared {done} mission(s) (+{pts} pts)!"),
            });
        }
        if cleared_story {
            let next_chapter =
                (usize::from(self.chapter) + 1).min(CAMPAIGN_CHAPTERS.len() - 1) as u8;
            self.chapter = next_chapter;
            ops.push(ScriptOp::AdvanceStory {
                chapter: next_chapter,
            });
            if cur.chapter == 0 {
                ops.push(ScriptOp::ShowText {
                    speaker: String::from("Butterfree"),
                    text: String::from("Thank you for rescuing Caterpie!"),
                });
                ops.push(ScriptOp::ShowText {
                    speaker: String::from("Partner"),
                    text: format!(
                        "Let's form Rescue Team {} at our base!",
                        self.prog.team_name
                    ),
                });
            } else {
                ops.push(ScriptOp::ShowText {
                    speaker: String::from("Narrator"),
                    text: format!("Cleared {}!", cur.title),
                });
            }
            if cur.triggers_credits {
                ops.push(ScriptOp::ShowCredits);
            }
        }
        ops.push(ScriptOp::End);
        let mut vm = ScriptVm::new(ops);
        let _ = vm.step(&mut self.prog);
        if !vm.is_finished() {
            self.script = Some(vm);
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
            match vm.waiting().cloned() {
                Some(ScriptWait::Text { .. }) => {
                    if pressed.is_held(DsButton::A) {
                        vm.advance_text();
                    }
                }
                Some(ScriptWait::YesNo { .. }) => {
                    if pressed.is_held(DsButton::A) {
                        vm.answer_yes_no(true);
                    } else if pressed.is_held(DsButton::B) {
                        vm.answer_yes_no(false);
                    }
                }
                Some(ScriptWait::Dungeon { dungeon_id, floor }) => {
                    vm.advance_text();
                    let _ = vm.step(&mut self.prog);
                    if !vm.is_finished() {
                        self.script = Some(vm);
                    }
                    return CampaignOutcome::EnterDungeon { dungeon_id, floor };
                }
                Some(ScriptWait::Credits) => {
                    vm.advance_text();
                    let _ = vm.step(&mut self.prog);
                    if !vm.is_finished() {
                        self.script = Some(vm);
                    }
                    return CampaignOutcome::ShowCredits;
                }
                None => {}
            }
            match vm.step(&mut self.prog).cloned() {
                Some(ScriptWait::Dungeon { dungeon_id, floor }) => {
                    vm.advance_text();
                    let _ = vm.step(&mut self.prog);
                    if !vm.is_finished() {
                        self.script = Some(vm);
                    }
                    return CampaignOutcome::EnterDungeon { dungeon_id, floor };
                }
                Some(ScriptWait::Credits) => {
                    vm.advance_text();
                    let _ = vm.step(&mut self.prog);
                    if !vm.is_finished() {
                        self.script = Some(vm);
                    }
                    return CampaignOutcome::ShowCredits;
                }
                Some(_) => self.script = Some(vm),
                None if !vm.is_finished() => self.script = Some(vm),
                None => {}
            }
            return CampaignOutcome::Stay;
        }

        if let Some(menu) = self.facility.take() {
            return self.step_facility(menu, pressed);
        }

        let prev_map = self.ground.map;
        let action = self.ground.step_input(held, pressed);
        if self.ground.map != prev_map {
            self.prog.set_story_var_u16(0x11, self.ground.map.id());
        }
        if let Some(act) = action {
            match act {
                NpcAction::PartnerChat => {
                    let ch = self.current_chapter();
                    let mut vm = ScriptVm::new(vec![
                        ScriptOp::ShowText {
                            speaker: String::from("Partner"),
                            text: format!("Our next goal is {}!", ch.title),
                        },
                        ScriptOp::End,
                    ]);
                    let _ = vm.step(&mut self.prog);
                    self.script = Some(vm);
                }
                NpcAction::Mailbox => {
                    let rank = JobBoard::rescue_rank(self.prog.rescue_points);
                    let mut vm = ScriptVm::new(vec![
                        ScriptOp::ShowText {
                            speaker: String::from("Mailbox"),
                            text: format!(
                                "Team {} | Rank: {} ({} pts)",
                                self.prog.team_name, rank.1, self.prog.rescue_points
                            ),
                        },
                        ScriptOp::End,
                    ]);
                    let _ = vm.step(&mut self.prog);
                    self.script = Some(vm);
                }
                NpcAction::AdventureExit => {
                    let ch = self.current_chapter();
                    let mut vm = ScriptVm::new(vec![
                        ScriptOp::AskYesNo {
                            prompt: format!("Head to {} (Dungeon {})?", ch.title, ch.dungeon_id),
                            yes_target: 2,
                            no_target: 1,
                        },
                        ScriptOp::End,
                        ScriptOp::EnterDungeon {
                            dungeon_id: ch.dungeon_id,
                            floor: 1,
                        },
                        ScriptOp::End,
                    ]);
                    let _ = vm.step(&mut self.prog);
                    self.script = Some(vm);
                }
                NpcAction::Facility(kind) => {
                    self.facility = Some(FacilityMenu {
                        kind,
                        cursor: 0,
                        status: String::from("Select an action (A = Confirm, B = Exit)"),
                    });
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

    fn facility_rows(&self, kind: FacilityKind) -> Vec<String> {
        match kind {
            FacilityKind::KangaskhanStorage => vec![
                String::from("Deposit first Bag item"),
                String::from("Withdraw first stored item"),
            ],
            FacilityKind::FelicityBank => vec![
                format!("Deposit 100 Poke (Bank: {})", self.prog.savings),
                format!("Withdraw 100 Poke (Bag: {})", self.bag.money),
            ],
            FacilityKind::KecleonShop => vec![
                format!("Buy Stock #0 (id {}) [100P]", self.prog.kecleon_shop[0].0),
                String::from("Sell first Bag item [+50P]"),
            ],
            FacilityKind::LinkShop => vec![
                String::from("Toggle Link on Slot 2 [150P]"),
                String::from("Toggle Link on Slot 3 [150P]"),
            ],
            FacilityKind::PelipperBoard => vec![
                String::from("Refresh Pelipper Board"),
                format!(
                    "Accept Board #0 (Dungeon {})",
                    self.prog.missions.pelipper_board[0].dungeon_id
                ),
                format!(
                    "Take/Untake Accepted #0 ({:?})",
                    self.prog.missions.accepted[0].mail_type
                ),
            ],
            FacilityKind::MakuhitaDojo => vec![
                String::from("Enter Normal Maze (0x4B)"),
                String::from("Enter Fire Maze (0x4C)"),
            ],
            FacilityKind::LuminousCave => vec![String::from("Evolve Leader (+10 HP, +2 Atk)")],
            FacilityKind::WigglytuffClub => vec![
                String::from("Unlock Next Friend Area [200P]"),
                String::from("Visit Friend Area 0"),
            ],
        }
    }

    fn step_facility(&mut self, mut menu: FacilityMenu, pressed: ButtonState) -> CampaignOutcome {
        if pressed.is_held(DsButton::B) {
            return CampaignOutcome::Stay;
        }
        let rows = self.facility_rows(menu.kind);
        let len = rows.len().max(1);
        if pressed.is_held(DsButton::Down) {
            menu.cursor = (menu.cursor + 1) % len;
        } else if pressed.is_held(DsButton::Up) {
            menu.cursor = (menu.cursor + len - 1) % len;
        } else if pressed.is_held(DsButton::A) {
            match (menu.kind, menu.cursor) {
                (FacilityKind::KangaskhanStorage, 0) => {
                    if let Some(slot) = self.bag.slots.iter_mut().find(|s| s.exists()) {
                        let id = slot.id;
                        if self.prog.deposit_item(id, 1) == 1 {
                            *slot = Item::default();
                            self.bag.compact();
                            menu.status = format!("Deposited item {id}.");
                        }
                    } else {
                        menu.status = String::from("Bag is empty.");
                    }
                }
                (FacilityKind::KangaskhanStorage, 1) => {
                    if let Some((idx, _)) =
                        self.prog.storage.iter().enumerate().find(|&(_, &q)| q > 0)
                    {
                        let id = idx as u8;
                        if self.bag.slots.iter().any(|s| !s.exists())
                            && self.prog.withdraw_item(id, 1) == 1
                        {
                            self.bag.add(Item::new(id, 1));
                            menu.status = format!("Withdrew item {id}.");
                        }
                    } else {
                        menu.status = String::from("Storage is empty.");
                    }
                }
                (FacilityKind::FelicityBank, 0) => {
                    let moved = self.prog.deposit_money(&mut self.bag, 100);
                    menu.status = format!("Deposited {moved} Poke.");
                }
                (FacilityKind::FelicityBank, 1) => {
                    let moved = self.prog.withdraw_money(&mut self.bag, 100);
                    menu.status = format!("Withdrew {moved} Poke.");
                }
                (FacilityKind::KecleonShop, 0) => {
                    let id = self.prog.kecleon_shop[0].0;
                    if id != 0 && self.bag.money >= 100 && self.bag.add(Item::new(id, 1)) {
                        self.bag.money -= 100;
                        menu.status = format!("Bought item {id}!");
                    } else {
                        menu.status = String::from("Cannot buy (need 100P & bag space).");
                    }
                }
                (FacilityKind::KecleonShop, 1) => {
                    if let Some(slot) = self.bag.slots.iter_mut().find(|s| s.exists()) {
                        let id = slot.id;
                        *slot = Item::default();
                        self.bag.compact();
                        self.bag.add_money(50);
                        menu.status = format!("Sold item {id} for 50 Poke.");
                    } else {
                        menu.status = String::from("Nothing to sell.");
                    }
                }
                (FacilityKind::LinkShop, slot_idx) => {
                    let move_idx = slot_idx + 1;
                    if let Some(leader) = self.prog.roster.first_mut()
                        && (leader.moves[move_idx - 1].flags & MoveSlot::HOLDS_MOVE) != 0
                        && (leader.moves[move_idx].flags & MoveSlot::HOLDS_MOVE) != 0
                    {
                        leader.moves[move_idx].flags ^= MoveSlot::LINKED;
                        menu.status = format!("Toggled link on move slot {}.", move_idx + 1);
                    } else {
                        menu.status = String::from("Need adjacent learned moves.");
                    }
                }
                (FacilityKind::PelipperBoard, 0) => {
                    let max_d = self.current_chapter().dungeon_id.max(2);
                    let unlocked: Vec<u8> = (0..=max_d.min(20)).collect();
                    self.prog
                        .missions
                        .generate_pelipper_jobs(&mut self.rng, &unlocked);
                    menu.status = String::from("Board updated.");
                }
                (FacilityKind::PelipperBoard, 1) => {
                    menu.status = if self.prog.missions.accept_job(0) {
                        String::from("Accepted job #0!")
                    } else {
                        String::from("Board or job list full.")
                    };
                }
                (FacilityKind::PelipperBoard, 2) => {
                    menu.status = if self.prog.missions.take_job(0) {
                        String::from("Toggled Taken on job #0!")
                    } else {
                        String::from("No accepted job #0.")
                    };
                }
                (FacilityKind::MakuhitaDojo, maze_idx) => {
                    let dungeon_id = 0x4B + maze_idx as u8;
                    return CampaignOutcome::EnterDungeon {
                        dungeon_id,
                        floor: 1,
                    };
                }
                (FacilityKind::LuminousCave, 0) => {
                    if !self.prog.roster.is_empty() {
                        let next_sp = self.prog.roster[0].species + 1;
                        self.prog.evolve(0, next_sp, 10, [2, 2], [2, 2]);
                        menu.status = format!("Evolved leader to species #{next_sp}!");
                    }
                }
                (FacilityKind::WigglytuffClub, 0) => {
                    if let Some(next_area) =
                        (0..FRIEND_AREA_COUNT).find(|&a| !self.prog.owns_friend_area(a))
                        && self.bag.money >= 200
                    {
                        self.bag.money -= 200;
                        self.prog.set_friend_area(next_area, true);
                        menu.status = format!("Unlocked Friend Area {next_area}!");
                    } else {
                        menu.status = String::from("Need 200 Poke or all areas unlocked.");
                    }
                }
                (FacilityKind::WigglytuffClub, 1) => {
                    self.ground.map = GroundMap::FriendArea(0);
                    self.ground.player_x = 128;
                    self.ground.player_y = 120;
                    return CampaignOutcome::Stay;
                }
                _ => {}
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
        for npc in self.ground.npcs() {
            if let Some(sp) = npc_species(npc.action, partner_id) {
                ids.push(sp);
            }
        }
        if let Some(vm) = &self.script
            && let Some(ScriptWait::Text { speaker, .. }) = vm.waiting()
            && let Some(sp) = self.speaker_species(speaker)
        {
            ids.push(sp);
        }
        ids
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
            let mut rows = self.facility_rows(menu.kind);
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
        let l0 = format!("Team: {} | Rank: {}", self.prog.team_name, rank.1);
        let l1 = format!(
            "Money: {}P | Bank: {}P | Bag: {}/{}",
            self.bag.money, self.prog.savings, bag_used, BAG_SLOTS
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

        let mut frame = if let Some(a) = art
            && let Some(gmap) = a.map(self.ground.map)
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
            for npc in self.ground.npcs() {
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
            for exit in self.ground.exits() {
                fill_box(
                    &mut f,
                    exit.x1,
                    exit.y1,
                    exit.x2 - exit.x1,
                    exit.y2 - exit.y1,
                    [200, 168, 56, 255],
                );
            }
            for npc in self.ground.npcs() {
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
            match vm.waiting() {
                Some(ScriptWait::Text {
                    speaker,
                    text: body,
                }) => {
                    let por = art.and_then(|a| {
                        self.speaker_species(speaker)
                            .and_then(|sp| a.portrait(sp, 0))
                    });
                    text.render_dialogue(&mut frame, Some(speaker), body, por, 0);
                }
                Some(ScriptWait::YesNo { prompt, .. }) => {
                    text.render_box(
                        &mut frame,
                        (16, 116, 224, 66),
                        &[prompt, "A: Yes / B: No"],
                        None,
                    );
                }
                _ => {}
            }
        }
        frame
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
        camp.facility = Some(FacilityMenu {
            kind: FacilityKind::FelicityBank,
            cursor: 0,
            status: String::new(),
        });
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.savings, 100);
        camp.tick(ButtonState::default(), btn(DsButton::Down));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.savings, 0);
        camp.tick(ButtonState::default(), btn(DsButton::B));

        // Kangaskhan storage, Kecleon Shop, Link Shop, Luminous Cave, Pelipper Board, Dojo:
        camp.facility = Some(FacilityMenu {
            kind: FacilityKind::KangaskhanStorage,
            cursor: 0,
            status: String::new(),
        });
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.storage_count(0x46), 1);
        camp.tick(ButtonState::default(), btn(DsButton::Down));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.storage_count(0x46), 0);
        camp.tick(ButtonState::default(), btn(DsButton::B));

        camp.facility = Some(FacilityMenu {
            kind: FacilityKind::LinkShop,
            cursor: 0,
            status: String::new(),
        });
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_ne!(camp.prog.roster[0].moves[1].flags & MoveSlot::LINKED, 0);
        camp.tick(ButtonState::default(), btn(DsButton::B));

        camp.facility = Some(FacilityMenu {
            kind: FacilityKind::LuminousCave,
            cursor: 0,
            status: String::new(),
        });
        let old_sp = camp.prog.roster[0].species;
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert_eq!(camp.prog.roster[0].species, old_sp + 1);
        camp.tick(ButtonState::default(), btn(DsButton::B));

        // 4. Pelipper Post Office job board accept + take + dungeon completion + rewards.
        camp.facility = Some(FacilityMenu {
            kind: FacilityKind::PelipperBoard,
            cursor: 1,
            status: String::new(),
        });
        camp.tick(ButtonState::default(), btn(DsButton::A)); // Accept job #0
        camp.tick(ButtonState::default(), btn(DsButton::Down));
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
}
