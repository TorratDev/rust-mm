//! Full campaign progression, personality quiz, ground mode maps/NPCs/exits, Pelipper job
//! board, and town facilities (#695):
//! - Personality quiz -> starter + partner -> Rescue Team initialization.
//! - Ground mode (`docs/re/ground-mode.md`): Team Base, Base Outside, Pokémon Square, Pelipper
//!   Post Office, Makuhita Dojo, Luminous Cave, and Friend Area visits.
//! - Story chapters (`Tiny Woods` through `Sky Tower` credits and post-game chapters).
//! - Town facilities: Kangaskhan Storage, Felicity Bank, Kecleon Shop, Link Shop, Pelipper Post
//!   Office, Makuhita Dojo, Luminous Cave, and Wigglytuff Friend Areas.

use rescue_platform::{ButtonState, DsButton};
use rescue_render::SCREEN_WIDTH;
use rescue_render::bg::Frame;
use rescue_sim::campaign_missions::{JobBoard, JobRecord, MailType};
use rescue_sim::campaign_script::{ScriptOp, ScriptVm, ScriptWait};
use rescue_sim::items::{BAG_SLOTS, Bag, Item};
use rescue_sim::progression::{FRIEND_AREA_COUNT, Progression, RosterMember};
use rescue_sim::rng::GlobalRng;
use rescue_sim::state::MoveSlot;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// All 16 hero Pokémon available in Blue Rescue Team, selectable if the player
/// overrides the quiz suggestion (like later Mystery Dungeon games).
pub const HERO_CANDIDATES: [SpeciesInfo; 16] = [
    BULBASAUR, CHARMANDER, SQUIRTLE, PIKACHU, MEOWTH, PSYDUCK, MACHOP, CUBONE, EEVEE, CHIKORITA,
    CYNDAQUIL, TOTODILE, TREECKO, TORCHIC, MUDKIP, SKITTY,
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
        gender: u8,
        starter: SpeciesInfo,
        cursor: usize,
    },
    ChooseHero {
        nature: usize,
        gender: u8,
        suggested: SpeciesInfo,
        cursor: usize,
    },
    Partner {
        starter: SpeciesInfo,
        candidates: Vec<SpeciesInfo>,
        cursor: usize,
    },
}

/// Personality quiz state wrapper on New Game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuizState {
    pub phase: QuizPhase,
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
    pub ground: GroundWorld,
    pub script: Option<ScriptVm>,
    pub facility: Option<FacilityMenu>,
    pub notice: Option<String>,
}

impl CampaignState {
    /// Starts a fresh campaign at the 8-question Personality Quiz.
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
        camp.init_team(PIKACHU, CHARMANDER);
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
    fn init_team(&mut self, starter_info: SpeciesInfo, partner_info: SpeciesInfo) {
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
            nickname: String::from("Hero"),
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
            nickname: String::from("Partner"),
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
    fn finish_quiz(&mut self, starter_info: SpeciesInfo, partner_info: SpeciesInfo) {
        self.init_team(starter_info, partner_info);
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
                    if pressed.is_held(DsButton::Down) {
                        *cursor = (*cursor + 1) % 3;
                    } else if pressed.is_held(DsButton::Up) {
                        *cursor = (*cursor + 2) % 3;
                    } else if pressed.is_held(DsButton::A) {
                        let q = &QUIZ_POOL[order[*step]];
                        let delta = q.effects[*cursor];
                        for (t, d) in totals.iter_mut().zip(delta.iter()) {
                            *t += *d;
                        }
                        *step += 1;
                        *cursor = 0;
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
                            gender,
                            starter,
                            cursor: 0,
                        };
                    }
                }
                QuizPhase::Reveal {
                    nature,
                    gender,
                    starter,
                    cursor,
                } => {
                    if pressed.is_held(DsButton::Down) || pressed.is_held(DsButton::Up) {
                        *cursor = (*cursor + 1) % 2;
                    } else if pressed.is_held(DsButton::A) {
                        let starter = *starter;
                        if *cursor == 0 {
                            let candidates = eligible_partners(starter);
                            quiz.phase = QuizPhase::Partner {
                                starter,
                                candidates,
                                cursor: 0,
                            };
                        } else {
                            let idx = HERO_CANDIDATES
                                .iter()
                                .position(|c| c.id == starter.id)
                                .unwrap_or(0);
                            quiz.phase = QuizPhase::ChooseHero {
                                nature: *nature,
                                gender: *gender,
                                suggested: starter,
                                cursor: idx,
                            };
                        }
                    }
                }
                QuizPhase::ChooseHero {
                    nature,
                    gender,
                    suggested,
                    cursor,
                } => {
                    let len = HERO_CANDIDATES.len();
                    if pressed.is_held(DsButton::Down) {
                        *cursor = (*cursor + 1) % len;
                    } else if pressed.is_held(DsButton::Up) {
                        *cursor = (*cursor + len - 1) % len;
                    } else if pressed.is_held(DsButton::B) {
                        quiz.phase = QuizPhase::Reveal {
                            nature: *nature,
                            gender: *gender,
                            starter: *suggested,
                            cursor: 1,
                        };
                    } else if pressed.is_held(DsButton::A) {
                        let chosen = HERO_CANDIDATES[*cursor];
                        let candidates = eligible_partners(chosen);
                        quiz.phase = QuizPhase::Partner {
                            starter: chosen,
                            candidates,
                            cursor: 0,
                        };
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
                        self.finish_quiz(starter, partner);
                        return CampaignOutcome::Stay;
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

    /// Renders the Top screen for Quiz, Ground Mode, or Credits.
    #[must_use]
    pub fn render_top(&self, text: &GameText) -> Frame {
        if let Some(quiz) = &self.quiz {
            let mut frame = Frame::filled([20, 32, 68, 255]);
            match &quiz.phase {
                QuizPhase::Questions {
                    order,
                    step,
                    cursor,
                    ..
                } => {
                    let q = &QUIZ_POOL[order[*step]];
                    let hdr = format!("Question {}/8: {}", *step + 1, q.prompt);
                    let lines = [
                        hdr.as_str(),
                        q.answers[0],
                        q.answers[1],
                        q.answers[2],
                    ];
                    text.render_box(
                        &mut frame,
                        (12, 32, 232, 112),
                        &lines,
                        Some(*cursor + 1),
                    );
                }
                QuizPhase::Gender { cursor, .. } => {
                    let lines = ["Are you a boy or a girl?", "Boy", "Girl"];
                    text.render_box(
                        &mut frame,
                        (12, 40, 232, 96),
                        &lines,
                        Some(*cursor + 1),
                    );
                }
                QuizPhase::Reveal {
                    nature,
                    gender,
                    starter,
                    cursor,
                } => {
                    let g_str = if *gender == 0 { "Boy" } else { "Girl" };
                    let l0 = format!("You seem to be {}! ({g_str})", NATURE_NAMES[*nature]);
                    let l1 = format!("You match {} (#{:03})!", starter.name, starter.id);
                    let l2 = format!("Yes, play as {}", starter.name);
                    let lines = [
                        l0.as_str(),
                        l1.as_str(),
                        l2.as_str(),
                        "No, choose another hero",
                    ];
                    text.render_box(
                        &mut frame,
                        (12, 32, 232, 116),
                        &lines,
                        Some(*cursor + 2),
                    );
                }
                QuizPhase::ChooseHero { cursor, .. } => {
                    const WINDOW: usize = 5;
                    let start = cursor
                        .saturating_sub(WINDOW / 2)
                        .min(HERO_CANDIDATES.len().saturating_sub(WINDOW));
                    let end = (start + WINDOW).min(HERO_CANDIDATES.len());
                    let mut rows = vec![String::from("Choose your hero Pokemon:")];
                    for c in &HERO_CANDIDATES[start..end] {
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
                QuizPhase::Partner {
                    candidates, cursor, ..
                } => {
                    const WINDOW: usize = 5;
                    let start = cursor.saturating_sub(WINDOW / 2).min(candidates.len().saturating_sub(WINDOW));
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
            }
            return frame;
        }
        let mut frame = Frame::filled([28, 64, 44, 255]);
        // Draw exit markers in gold.
        for exit in self.ground.exits() {
            fill_box(
                &mut frame,
                exit.x1,
                exit.y1,
                exit.x2 - exit.x1,
                exit.y2 - exit.y1,
                [200, 168, 56, 255],
            );
        }
        // Draw NPCs in cyan.
        for npc in self.ground.npcs() {
            fill_box(
                &mut frame,
                npc.x - 6,
                npc.y - 6,
                12,
                12,
                [96, 210, 240, 255],
            );
            text.render_line(&mut frame, npc.x - 16, npc.y - 18, npc.label, 7);
        }
        // Draw Player in bright yellow/white.
        fill_box(
            &mut frame,
            self.ground.player_x - 6,
            self.ground.player_y - 6,
            12,
            12,
            [248, 224, 64, 255],
        );
        let ch = self.current_chapter();
        let hdr = format!(
            "{} | Ch{}: {}",
            self.ground.map.name(),
            ch.chapter + 1,
            ch.title
        );
        text.render_box(&mut frame, (4, 4, 248, 22), &[&hdr], None);
        if let Some(vm) = &self.script {
            match vm.waiting() {
                Some(ScriptWait::Text {
                    speaker,
                    text: body,
                }) => {
                    let l1 = format!("{speaker}:");
                    text.render_box(&mut frame, (10, 126, 236, 56), &[&l1, body], None);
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

    /// Renders the Bottom screen for Town Facilities or Party/Rank HUD.
    #[must_use]
    pub fn render_bottom(&self, text: &GameText) -> Frame {
        let mut frame = Frame::filled([16, 24, 48, 255]);
        if let Some(menu) = &self.facility {
            let mut rows = self.facility_rows(menu.kind);
            rows.push(menu.status.clone());
            let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
            text.render_box(&mut frame, (12, 16, 232, 152), &refs, Some(menu.cursor));
            return frame;
        }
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
        text.render_box(&mut frame, (12, 24, 232, 84), &[&l0, &l1, &l2], None);
        if let Some(note) = &self.notice {
            text.render_box(&mut frame, (12, 130, 232, 32), &[note], None);
        }
        frame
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
    fn player_can_override_quiz_starter_and_choose_any_hero() {
        let mut camp = CampaignState::new_game(0x1234_5678);
        // 8 questions + gender -> Reveal.
        for _ in 0..9 {
            camp.tick(ButtonState::default(), btn(DsButton::A));
        }
        let suggested = match &camp.quiz.as_ref().unwrap().phase {
            QuizPhase::Reveal { starter, .. } => *starter,
            other => panic!("expected Reveal phase, got {other:?}"),
        };

        // Pick "No, choose another hero" -> ChooseHero.
        camp.tick(ButtonState::default(), btn(DsButton::Down));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        let chosen = match &camp.quiz.as_ref().unwrap().phase {
            QuizPhase::ChooseHero { cursor, .. } => {
                assert_eq!(HERO_CANDIDATES[*cursor], suggested);
                HERO_CANDIDATES[(*cursor + 1) % HERO_CANDIDATES.len()]
            }
            other => panic!("expected ChooseHero phase, got {other:?}"),
        };
        assert_ne!(chosen.id, suggested.id);

        // Move to next hero and confirm -> Partner phase with chosen hero and filtered partners.
        camp.tick(ButtonState::default(), btn(DsButton::Down));
        camp.tick(ButtonState::default(), btn(DsButton::A));
        match &camp.quiz.as_ref().unwrap().phase {
            QuizPhase::Partner {
                starter,
                candidates,
                ..
            } => {
                assert_eq!(*starter, chosen);
                assert!(
                    !candidates
                        .iter()
                        .any(|c| c.id == chosen.id || c.primary_type == chosen.primary_type)
                );
            }
            other => panic!("expected Partner phase, got {other:?}"),
        }

        // Confirm partner -> roster[0] has chosen hero at Level 1.
        camp.tick(ButtonState::default(), btn(DsButton::A));
        assert!(camp.quiz.is_none());
        assert_eq!(camp.prog.roster[0].species, chosen.id);
        assert_eq!(camp.prog.roster[0].level, 1);
    }

    #[test]
    fn partner_filtering_excludes_starter_and_same_type() {
        let pikachu = starter_for(0, 1); // Pikachu (Electric)
        assert_eq!(pikachu.id, 25);
        let list = eligible_partners(pikachu);
        assert!(!list.iter().any(|c| c.id == 25 || c.primary_type == StarterType::Electric));
        assert_eq!(list.len(), 9);

        let charmander = starter_for(0, 0); // Charmander (Fire)
        assert_eq!(charmander.id, 4);
        let fire_filtered = eligible_partners(charmander);
        assert!(!fire_filtered.iter().any(|c| c.primary_type == StarterType::Fire));
        assert_eq!(fire_filtered.len(), 7);
    }

    #[test]
    fn quiz_ground_mode_facilities_and_full_campaign_to_credits_work() {
        let mut camp = CampaignState::new_game(0x9876_5432);
        // 1. Complete 8-question Personality Quiz + Gender + Reveal + Partner.
        for _ in 0..11 {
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
        let top = camp.render_top(&text);
        let bot = camp.render_bottom(&text);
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
}
