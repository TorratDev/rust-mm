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
    PokemonSquare,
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
            GroundMap::PokemonSquare => 1,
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
            GroundMap::PokemonSquare => "Pokemon Square",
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
            GroundMap::PokemonSquare => vec![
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
                    target_map: GroundMap::PokemonSquare,
                    spawn_x: 36,
                    spawn_y: 100,
                },
            ],
            GroundMap::PokemonSquare => vec![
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
                target_map: GroundMap::PokemonSquare,
                spawn_x: 200,
                spawn_y: 100,
            }],
            GroundMap::MakuhitaDojo => vec![GroundExit {
                x1: 108,
                y1: 156,
                x2: 148,
                y2: 176,
                target_map: GroundMap::PokemonSquare,
                spawn_x: 128,
                spawn_y: 140,
            }],
            GroundMap::LuminousCave => vec![GroundExit {
                x1: 108,
                y1: 156,
                x2: 148,
                y2: 176,
                target_map: GroundMap::PokemonSquare,
                spawn_x: 128,
                spawn_y: 52,
            }],
            GroundMap::FriendArea(_) => vec![GroundExit {
                x1: 108,
                y1: 156,
                x2: 148,
                y2: 176,
                target_map: GroundMap::PokemonSquare,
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

/// Personality quiz state on New Game (`#695`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuizState {
    pub step: usize,
    pub scores: [u8; 3],
    pub cursor: usize,
}

const QUIZ_QUESTIONS: &[(&str, [&str; 3])] = &[
    (
        "A test of courage! You find a wallet:",
        ["Turn it in", "Keep it", "Look inside"],
    ),
    (
        "Before an expedition you check:",
        ["Every item", "Your courage", "The sky"],
    ),
    (
        "Pick your Rescue Team partner:",
        ["Bulbasaur (#001)", "Charmander (#004)", "Squirtle (#007)"],
    ),
];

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
    /// Starts a fresh campaign at the Personality Quiz.
    #[must_use]
    pub fn new_game(seed: u32) -> Self {
        Self {
            prog: Progression::new(),
            bag: Bag::default(),
            rng: GlobalRng::from_state(seed),
            chapter: 0,
            quiz: Some(QuizState::default()),
            ground: GroundWorld::default(),
            script: None,
            facility: None,
            notice: None,
        }
    }

    #[must_use]
    pub fn current_chapter(&self) -> ChapterSpec {
        CAMPAIGN_CHAPTERS
            .get(usize::from(self.chapter))
            .copied()
            .unwrap_or(CAMPAIGN_CHAPTERS[0])
    }

    /// Completes the Personality Quiz and runs the Chapter 1 opening script.
    fn finish_quiz(&mut self, quiz: QuizState) {
        let starter_species: u16 = match quiz.scores[0] {
            0 => 25, // Pikachu
            1 => 4,  // Charmander
            _ => 1,  // Bulbasaur
        };
        let partner_species: u16 = match quiz.scores[2] {
            0 => 1,
            1 => 4,
            _ => 7,
        };
        self.prog.set_friend_area(0, true);
        self.prog.team_name = String::from("Rescue");
        self.prog.set_story_var_u8(0x10, 1);
        let starter = RosterMember {
            species: starter_species,
            level: 5,
            hp: 30,
            max_hp: 30,
            attack: [12, 12],
            defence: [10, 10],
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
            species: partner_species,
            level: 5,
            hp: 28,
            max_hp: 28,
            attack: [11, 11],
            defence: [9, 9],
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

        let ch = self.current_chapter();
        let mut vm = ScriptVm::new(vec![
            ScriptOp::ShowText {
                speaker: String::from("Partner"),
                text: format!("Let's form Rescue Team {}!", self.prog.team_name),
            },
            ScriptOp::ShowText {
                speaker: String::from("Partner"),
                text: format!("Head out to {}!", ch.title),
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
            ops.push(ScriptOp::ShowText {
                speaker: String::from("Narrator"),
                text: format!("Cleared {}!", cur.title),
            });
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
            if pressed.is_held(DsButton::Down) {
                quiz.cursor = (quiz.cursor + 1) % 3;
            } else if pressed.is_held(DsButton::Up) {
                quiz.cursor = (quiz.cursor + 2) % 3;
            } else if pressed.is_held(DsButton::A) {
                quiz.scores[quiz.step] = quiz.cursor as u8;
                quiz.step += 1;
                quiz.cursor = 0;
                if quiz.step >= QUIZ_QUESTIONS.len() {
                    self.finish_quiz(quiz);
                    return CampaignOutcome::Stay;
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
            let (q, choices) = QUIZ_QUESTIONS[quiz.step.min(QUIZ_QUESTIONS.len() - 1)];
            let lines = [q, choices[0], choices[1], choices[2]];
            text.render_box(
                &mut frame,
                (12, 32, 232, 112),
                &lines,
                Some(quiz.cursor + 1),
            );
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
    fn quiz_ground_mode_facilities_and_full_campaign_to_credits_work() {
        let mut camp = CampaignState::new_game(0x9876_5432);
        // 1. Complete 3-question Personality Quiz.
        for _ in 0..3 {
            assert_eq!(
                camp.tick(ButtonState::default(), btn(DsButton::A)),
                CampaignOutcome::Stay
            );
        }
        assert!(camp.quiz.is_none());
        assert_eq!(camp.prog.roster.len(), 2);
        assert_eq!(camp.prog.active_team().len(), 2);
        assert!(camp.prog.owns_friend_area(0));

        // Dismiss 2 opening script dialogue lines.
        assert_eq!(
            camp.tick(ButtonState::default(), btn(DsButton::A)),
            CampaignOutcome::Stay
        );
        assert_eq!(
            camp.tick(ButtonState::default(), btn(DsButton::A)),
            CampaignOutcome::Stay
        );
        assert!(camp.script.is_none());

        // 2. Ground Mode exit transitions: TeamBase -> BaseOutside -> PokemonSquare.
        assert_eq!(camp.ground.map, GroundMap::TeamBase);
        camp.ground.player_x = 128;
        camp.ground.player_y = 160;
        camp.tick(ButtonState::default(), ButtonState::default());
        assert_eq!(camp.ground.map, GroundMap::BaseOutside);
        camp.ground.player_x = 224;
        camp.ground.player_y = 136;
        camp.tick(ButtonState::default(), ButtonState::default());
        assert_eq!(camp.ground.map, GroundMap::PokemonSquare);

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
