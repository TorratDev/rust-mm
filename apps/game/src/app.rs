//! The game state the platform loop drives. No SDL here, so the boot flow runs headless.
//!
//! In the dungeon the sim owns the run (`GameState`). This owns what the sim does not: the
//! floor view, and the leader's walk on screen. A walk in progress is advanced each tick; when
//! none is, the buttons held are read as a command (`input`) and the sim is stepped. What the
//! step did starts a walk (a move), moves on to the next floor (the stairs) or goes back to the
//! menu (the dungeon is cleared).

use std::collections::BTreeMap;
use std::path::PathBuf;

use rescue_data::dungeon::MonsterSpawn;
use rescue_platform::audio::{AudioCommand, BgmId, SfxId};
use rescue_platform::{ButtonState, Flow, Screen, UserConfig};
use rescue_render::anim::AnimPlayer;
use rescue_render::bg::Frame;
use rescue_render::minimap::{MonsterInfo, MonsterMark, classify};
use rescue_sim::combat::CombatData;
use rescue_sim::command::{Command, Direction, Outcome};
use rescue_sim::floor::Floor;
use rescue_sim::items::SwapSource;
use rescue_sim::rng::GlobalRng;
use rescue_sim::script::vm::ScriptLibrary;
use rescue_sim::state::{EntityInfo, FloorRecord, GameState, Monster, MoveSlot};
use rescue_sim::story::DungeonResult;
use rescue_sim::throw::{ThrowResult, ThrowSource};

use crate::boot::RomCheck;
use crate::campaign::{CampaignOutcome, CampaignState};
use crate::campaign_art::CampaignArt;
use crate::combat::{self, Act, ActKind, LOG_LINES, Tables};
use crate::dungeon::{self, Dungeon, Figure, FloorData, IDLE_GROUP, MonsterArt, WALK_GROUP};
use crate::game_data::GameData;
use crate::input::{self, MenuInput};
use crate::item_menu::{Action, ItemMenu};
use crate::items::{self, ItemArt};
use crate::menus::{GiveMenu, ShopConfirm, StairsConfirm, TeamMenu, TeamStep};
use crate::options::{OptionsMenu, OptionsOutcome};
use crate::save;
use crate::scene::{DevOption, MenuItem, Scene};
use crate::scripts::GroundPlacementLibrary;
use crate::text::GameText;
use crate::title::{self, MenuClock, MenuView, PanelView, TitleArt};
use crate::walk::Walk;

/// The leader's attack pose: group 2, the close-range strike (docs/formats/sprites.md).
// shortcut: Regular Attack's own group is `GetMoveAnimId`'s answer for move `0x163`, which is not
// read from the move table; the close strike stands in.
const ATTACK_GROUP: usize = 2;
/// A struck monster's pose: group 6, the hit reaction (docs/formats/sprites.md).
const HIT_GROUP: usize = 6;
/// The move the leader starts with in slot 0.
// shortcut: the leader's moves are not read from its learnset; Tackle (`0x09A`) stands in.
const START_MOVE: usize = 0x09A;

/// A hit reaction playing on the monster at `pos`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HitAnim {
    pos: (i16, i16),
    anim: AnimPlayer,
}

/// A monster's act playing on screen: the monster is the one of `species` on `pos`, the tile it
/// ends the turn on. A walk draws it moving there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fx {
    species: u16,
    pos: (i16, i16),
    walk: Option<Walk>,
    anim: AnimPlayer,
    done: bool,
}

/// Where a run starts: its seed, the dungeon and floor of the options, and the leader's species.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunConfig {
    pub seed: u32,
    pub dungeon: u8,
    pub floor: u8,
    pub species: u16,
}

/// A menu open over the dungeon. One enum, so two can never be open at once.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Overlay {
    /// The 6-item main dungeon menu (`Moves`, `Items`, `Team`, `Others`, `Ground`, `Quicksave`).
    Main(usize),
    /// The move menu, with its cursor.
    Moves(usize),
    /// The Items or ground menu (#555).
    Items(ItemMenu),
    /// The Team / Tactics / IQ menu (#696).
    Team(TeamMenu),
    /// The Others sub-menu (`Message Log`, `Mission Objectives`, `Options`, `Give Up`).
    Others(usize),
    /// Choosing which team member receives a bag item (#696).
    Give(GiveMenu),
    /// Kecleon shop Buy/Sell confirmation prompt (#696).
    ShopConfirm(ShopConfirm),
    /// Stairs Proceed/Cancel confirmation prompt (#696).
    StairsConfirm(StairsConfirm),
}

/// Where the menu goes when its fade out ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leave {
    Scene(Scene),
    /// Load the suspend save and resume.
    Continue,
}

/// The running game: the current scene, last tick's held buttons, and while the dungeon scene
/// is up the run (`game`), its floor view (`dungeon`), the floor's ROM data (`data`, `None` for
/// the placeholder) and the leader's walk and animation.
#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub scene: Scene,
    held: ButtonState,
    config: RunConfig,
    /// The dump's bytes, for the floors' data. `None` without a ROM.
    rom: Option<Vec<u8>>,
    /// The ROM's number of the floor on screen.
    floor: u8,
    data: Option<FloorData>,
    game: Option<GameState>,
    dungeon: Option<Dungeon>,
    /// The walk on screen, while the leader is walking; inputs wait for it to end.
    walk: Option<Walk>,
    anim: Option<AnimPlayer>,
    /// The way the leader last moved, which it stands facing.
    facing: Direction,
    /// The sim's combat tables, once read from the dump.
    tables: Option<Tables>,
    /// The leader's attack pose, while it plays.
    strike: Option<AnimPlayer>,
    /// Hit reactions of struck monsters, while they play.
    hits: Vec<HitAnim>,
    /// The monsters' walks and strikes of the last turn, while they play.
    fx: Vec<Fx>,
    /// Sprites of the wild species met on this floor.
    art: BTreeMap<u16, MonsterArt>,
    /// Logic ticks in the dungeon, which time the monsters' idle poses.
    ticks: u32,
    /// The dungeon menu that is open, if any: at most one at a time.
    menu: Option<Overlay>,
    /// The last lines of the message log.
    log: Vec<String>,
    /// The suspend save's file. `None`: no suspend, no Continue.
    save_path: Option<PathBuf>,
    /// Whether the save file exists, which adds Continue to the menu.
    has_save: bool,
    /// Why the last suspend or Continue failed, shown on the menu until the next try.
    notice: Option<String>,
    /// The title screens' art, once read from the dump. `None`: the placeholders are drawn.
    title: Option<TitleArt>,
    /// The menu screen's fade and blink, while the menu is up.
    clock: Option<MenuClock>,
    /// The adventure log's lines while that screen is up, read from the save.
    adventure_log: Option<Vec<String>>,
    /// Where the menu goes once it has faded out.
    leave: Option<Leave>,
    /// The menu backdrop of this visit, `FUN_02011968(3)` from the global generator.
    backdrop: usize,
    /// The global generator, which draws the backdrop.
    // shortcut: seeded from the run's seed; the game seeds it from the console's MAC address.
    rng: GlobalRng,
    /// Loaded ROM dialogue font, palette, and `message_<lang>.str` strings (or fallback).
    text: GameText,
    /// Loaded ROM `monspara`, `wazapara`, and `itempara` tables (or empty fallback).
    game_data: GameData,
    /// Loaded ROM ARM9 loader and ground-bank overlay scripts (#722).
    scripts: ScriptLibrary,
    /// Loaded ROM sector placement lists for ground mode (#724).
    placements: GroundPlacementLibrary,
    /// Full campaign state (Quiz, Ground Mode, Story, Town Facilities), active when started.
    campaign: Option<CampaignState>,
    campaign_art: Option<CampaignArt>,
    campaign_dungeon_id: u8,
    /// Active user configuration, edited by the in-game options menu.
    user_config: UserConfig,
    /// In-game options menu state when in [`Scene::Options`].
    options_menu: Option<OptionsMenu>,
    /// Scene to return to when leaving [`Scene::Options`].
    options_return: Option<Scene>,
    /// Pending configuration change to be applied and saved by the platform loop.
    pending_config: Option<UserConfig>,
    /// Queued audio commands for the platform mixer.
    audio_queue: Vec<AudioCommand>,
    /// Last BGM track requested for the current scene.
    playing_bgm: Option<BgmId>,
}

impl App {
    /// `open_dungeon` starts on the dungeon scene instead of the splash (with a ROM). `rom` is
    /// the dump's bytes, read when the ROM check passed.
    pub fn new(
        rom_check: &RomCheck,
        rom: Option<Vec<u8>>,
        config: RunConfig,
        open_dungeon: bool,
    ) -> App {
        let scene = match rom_check {
            RomCheck::Ready(_) if open_dungeon => Scene::Dungeon,
            RomCheck::Ready(_) => Scene::Splash { ticks: 0 },
            RomCheck::NotConfigured | RomCheck::Refused(_) => Scene::Refused,
        };
        let mut app = App {
            scene,
            held: ButtonState::default(),
            config,
            rom,
            floor: config.floor,
            data: None,
            game: None,
            dungeon: None,
            walk: None,
            anim: None,
            facing: Direction::Down,
            tables: None,
            strike: None,
            hits: Vec::new(),
            fx: Vec::new(),
            art: BTreeMap::new(),
            ticks: 0,
            menu: None,
            log: Vec::new(),
            save_path: None,
            has_save: false,
            adventure_log: None,
            notice: None,
            title: None,
            clock: None,
            leave: None,
            backdrop: 0,
            rng: GlobalRng::from_state(config.seed),
            text: GameText::fallback(),
            game_data: GameData::empty(),
            scripts: ScriptLibrary::new(),
            placements: GroundPlacementLibrary::default(),
            campaign: None,
            campaign_art: None,
            campaign_dungeon_id: 0,
            user_config: UserConfig::default(),
            options_menu: None,
            options_return: None,
            pending_config: None,
            audio_queue: Vec::new(),
            playing_bgm: None,
        };
        app.title = app.rom.as_deref().and_then(|rom| {
            TitleArt::from_rom(rom)
                .map_err(|e| tracing::warn!("no title art, placeholders are drawn: {e}"))
                .ok()
        });
        if let Some(rom) = app.rom.as_deref()
            && let Ok(loaded_text) = GameText::from_rom(rom, "e")
        {
            app.text = loaded_text;
        }
        if let Some(rom) = app.rom.as_deref()
            && let Ok(gd) = GameData::from_rom(rom, app.text.lang())
        {
            app.game_data = gd;
        }
        if let Some(rom) = app.rom.as_deref()
            && let Ok(loaded_data) = GameData::from_rom(rom, app.text.lang())
        {
            app.game_data = loaded_data;
        }
        if let Some(rom) = app.rom.as_deref() {
            match crate::scripts::load_rom_scripts(rom, app.text.lang()) {
                Ok(loaded) => {
                    tracing::info!(
                        "loaded {} loader scripts and {} bank scripts ({} overlays, {} inline strings)",
                        loaded.loader_count,
                        loaded.bank_script_count,
                        loaded.bank_overlay_count,
                        loaded.inline_string_count,
                    );
                    app.scripts = loaded.library;
                    app.placements = loaded.placements;
                }
                Err(e) => tracing::warn!("no ROM scripts loaded: {e}"),
            }
        }
        if let Some(rom) = app.rom.as_deref()
            && let Ok(loaded_data) = GameData::from_rom(rom, app.text.lang())
        {
            app.game_data = loaded_data;
        }
        if let Some(rom) = app.rom.as_deref() {
            app.campaign_art = Some(CampaignArt::from_rom(
                rom.to_vec(),
                app.title.as_ref(),
                app.backdrop,
            ));
        }
        if app.scene == Scene::Dungeon {
            app.enter_dungeon();
        }
        app
    }

    /// Sets the suspend save's file; Continue is offered while it or a backup exists.
    #[must_use]
    pub fn with_save_path(mut self, path: Option<PathBuf>) -> App {
        self.has_save = path.as_deref().is_some_and(save::exists_any);
        self.save_path = path;
        self
    }

    /// Sets the active user configuration for the in-game options menu.
    #[must_use]
    pub fn with_config(mut self, config: UserConfig) -> App {
        self.user_config = config;
        self
    }

    /// Returns updated user configuration if the options menu just saved changes.
    pub fn take_config_change(&mut self) -> Option<UserConfig> {
        self.pending_config.take()
    }

    /// Drains any pending audio commands emitted since the last tick.
    pub fn drain_audio(&mut self, out: &mut Vec<AudioCommand>) {
        out.append(&mut self.audio_queue);
    }

    fn sync_scene_audio(&mut self, pressed: &ButtonState) {
        let desired_bgm = match self.scene {
            Scene::Title | Scene::Menu { .. } | Scene::Options => Some(BgmId(40)),
            Scene::Dungeon => {
                if self.is_boss_floor() {
                    Some(BgmId(20))
                } else {
                    Some(BgmId(13))
                }
            }
            Scene::Ground | Scene::Cutscene => {
                if self.campaign.as_ref().is_some_and(|c| c.script.is_some()) {
                    self.playing_bgm
                } else {
                    Some(BgmId(1))
                }
            }
            Scene::Refused => None,
            _ => self.playing_bgm,
        };
        if desired_bgm != self.playing_bgm {
            self.playing_bgm = desired_bgm;
            match desired_bgm {
                Some(id) => self.audio_queue.push(AudioCommand::PlayBgm(id)),
                None => self.audio_queue.push(AudioCommand::StopBgm),
            }
        }
        if matches!(
            self.scene,
            Scene::Title | Scene::Menu { .. } | Scene::Options | Scene::ConfirmDelete { .. }
        ) {
            if pressed.is_held(rescue_platform::DsButton::A) {
                self.audio_queue.push(AudioCommand::PlaySfx(SfxId(302)));
            } else if pressed.is_held(rescue_platform::DsButton::B) {
                self.audio_queue.push(AudioCommand::PlaySfx(SfxId(303)));
            }
        }
    }

    /// The number of entries on the main menu.
    pub fn menu_items(&self) -> usize {
        MenuItem::list(self.has_save).len()
    }

    /// Whether a suspend save is present.
    pub fn has_save(&self) -> bool {
        self.has_save
    }

    /// Why the last suspend or Continue failed, if it did.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The floor view while the dungeon scene is up.
    pub fn dungeon(&self) -> Option<&Dungeon> {
        self.dungeon.as_ref()
    }

    /// The message log's last lines, oldest first.
    // shortcut: no text is drawn yet (`draw`), so new lines are printed, not shown on screen.
    #[cfg(test)]
    fn log(&self) -> &[String] {
        &self.log
    }

    /// The move menu's cursor, while it is open.
    pub fn menu(&self) -> Option<usize> {
        match self.menu {
            Some(Overlay::Moves(cursor)) => Some(cursor),
            _ => None,
        }
    }

    /// The Items or ground menu, while it is open.
    fn item_menu(&self) -> Option<&ItemMenu> {
        match &self.menu {
            Some(Overlay::Items(menu)) => Some(menu),
            _ => None,
        }
    }

    /// Loaded ROM dialogue font and `message_<lang>.str` tables (or ASCII fallback).
    pub fn text(&self) -> &GameText {
        &self.text
    }

    /// Ensures the active campaign ground map and visible species sprites/portraits are cached.
    fn sync_campaign_art(&mut self) {
        let (Some(camp), Some(art)) = (self.campaign.as_ref(), self.campaign_art.as_mut()) else {
            return;
        };
        if camp.quiz.is_none() {
            art.ensure_map(camp.ground.map);
            if let Some(map_id) = camp.active_map_id {
                art.ensure_map_id(map_id);
            }
        }
        for sp in camp.active_species_ids() {
            art.ensure_species(sp);
        }
    }

    fn drain_campaign_audio(&mut self, camp: &mut CampaignState) {
        let start = self.audio_queue.len();
        camp.drain_audio(&mut self.audio_queue);
        for cmd in &self.audio_queue[start..] {
            match cmd {
                AudioCommand::PlayBgm(id) => self.playing_bgm = Some(*id),
                AudioCommand::StopBgm => self.playing_bgm = None,
                AudioCommand::PlaySfx(_) | AudioCommand::StopSfx(_) | AudioCommand::StopAllSfx => {}
            }
        }
    }

    /// Launches the full campaign loop starting from the Personality Quiz.
    pub fn start_campaign(&mut self) {
        self.leave_dungeon();
        let mut camp = match self.rom.as_deref() {
            Some(rom) => CampaignState::new_game_with_rom(self.config.seed, rom, &self.text),
            None => CampaignState::new_game(self.config.seed),
        }
        .with_scripts(self.scripts.clone())
        .with_placements(self.placements.clone())
        .with_game_data(self.game_data.clone());
        self.drain_campaign_audio(&mut camp);
        self.campaign = Some(camp);
        self.sync_campaign_art();
        self.scene = Scene::Quiz;
    }

    /// Campaign screen frame (Quiz, Ground Mode, Facilities, or Credits) for `screen`.
    pub fn campaign_frame(&self, screen: Screen) -> Option<Frame> {
        if self.scene == Scene::Dungeon {
            return None;
        }
        let camp = self.campaign.as_ref()?;
        let art = self.campaign_art.as_ref();
        match self.scene {
            Scene::Credits => {
                let mut frame = Frame::filled([12, 18, 48, 255]);
                match screen {
                    Screen::Top => self.text.render_box(
                        &mut frame,
                        (16, 44, 224, 96),
                        &[
                            "MAIN STORY COMPLETE!",
                            "Thank you for playing",
                            "Rescue Team Blue",
                            "(Press A for Post-Game)",
                        ],
                        None,
                    ),
                    Screen::Bottom => return Some(camp.render_bottom(&self.text, art, self.ticks)),
                }
                Some(frame)
            }
            Scene::Quiz | Scene::Ground | Scene::Cutscene => Some(match screen {
                Screen::Top => camp.render_top(&self.text, art, self.ticks),
                Screen::Bottom => camp.render_bottom(&self.text, art, self.ticks),
            }),
            _ => None,
        }
    }

    /// Current dungeon message log lines (oldest first).
    pub fn log_lines_slice(&self) -> &[String] {
        &self.log
    }

    /// Human-readable rows and cursor index for any active dungeon overlay or options menu.
    pub fn menu_display(&self) -> (Vec<String>, Option<usize>) {
        if self.scene == Scene::Options {
            return self
                .options_menu
                .as_ref()
                .map_or((Vec::new(), None), OptionsMenu::display);
        }
        let Some(overlay) = self.menu.as_ref() else {
            return (Vec::new(), None);
        };
        let art = self.item_art();
        match overlay {
            Overlay::Main(cursor) => (
                vec![
                    String::from("Moves"),
                    String::from("Items"),
                    String::from("Team"),
                    String::from("Others"),
                    String::from("Ground"),
                    String::from("Quicksave"),
                ],
                Some(*cursor),
            ),
            Overlay::Others(cursor) => (
                vec![
                    String::from("Message Log"),
                    String::from("Mission Objectives"),
                    String::from("Options"),
                    String::from("Give Up"),
                ],
                Some(*cursor),
            ),
            Overlay::Moves(cursor) => {
                let mut rows: Vec<String> = (0..input::MENU_SLOTS)
                    .map(|slot| {
                        let move_slot = self
                            .game
                            .as_ref()
                            .and_then(|g| g.dungeon())
                            .and_then(|d| d.team().first())
                            .map(|l| l.info.moves[slot]);
                        match move_slot {
                            Some(m) if (m.flags & MoveSlot::HOLDS_MOVE) != 0 => {
                                let link = if (m.flags & MoveSlot::LINKED) != 0 {
                                    "L "
                                } else {
                                    ""
                                };
                                format!("{link}{} PP {}", self.game_data.move_name(m.id), m.pp)
                            }
                            _ => String::from("---"),
                        }
                    })
                    .collect();
                rows.push(String::from("Suspend"));
                (rows, Some(*cursor))
            }
            Overlay::Items(item_menu) => {
                let Some(run) = self.game.as_ref().and_then(|g| g.dungeon()) else {
                    return (Vec::new(), None);
                };
                match item_menu {
                    ItemMenu::List { cursor, .. } => {
                        let rows = crate::item_menu::rows(run)
                            .into_iter()
                            .map(|s| art.name(run.bag().slots[usize::from(s)].id))
                            .collect();
                        (rows, Some(*cursor))
                    }
                    ItemMenu::Actions {
                        cursor, entries, ..
                    } => {
                        let rows = entries.iter().map(|e| String::from(e.label())).collect();
                        (rows, Some(*cursor))
                    }
                    ItemMenu::Aim { slot } => {
                        let id = run.bag().slots[usize::from(*slot)].id;
                        (vec![format!("Throw {} which way?", art.name(id))], Some(0))
                    }
                    ItemMenu::Ground { cursor, entries } => {
                        let rows = entries.iter().map(|e| String::from(e.label())).collect();
                        (rows, Some(*cursor))
                    }
                    ItemMenu::Confirm { slot, yes } => {
                        let id = run.bag().slots[usize::from(*slot)].id;
                        (
                            vec![
                                format!("Swap with {}?", art.name(id)),
                                String::from("Yes"),
                                String::from("No"),
                            ],
                            Some(usize::from(!*yes) + 1),
                        )
                    }
                }
            }
            Overlay::Team(team_menu) => {
                let Some(game) = self.game.as_ref() else {
                    return (Vec::new(), None);
                };
                let (rows, c) = team_menu.lines(game);
                (rows, Some(c))
            }
            Overlay::Give(give_menu) => {
                let Some(game) = self.game.as_ref() else {
                    return (Vec::new(), None);
                };
                let item = self.bag_item(give_menu.bag_slot);
                let (rows, c) = give_menu.lines(game, &art.name(item.id));
                (rows, Some(c))
            }
            Overlay::ShopConfirm(shop) => {
                let (rows, c) = shop.lines();
                (rows, Some(c))
            }
            Overlay::StairsConfirm(stairs) => {
                let (rows, c) = stairs.lines();
                (rows, Some(c))
            }
        }
    }

    /// One logic tick with the buttons held now.
    pub fn tick(&mut self, buttons: ButtonState) -> Flow {
        let mut pressed = ButtonState::default();
        for b in buttons.held().filter(|b| !self.held.is_held(*b)) {
            pressed.set(b, true);
        }
        let flow = self.tick_inner(buttons, pressed);
        self.sync_scene_audio(&pressed);
        flow
    }

    fn tick_inner(&mut self, buttons: ButtonState, mut pressed: ButtonState) -> Flow {
        self.held = buttons;
        if self.scene == Scene::Refused {
            return if pressed.held().next().is_some() {
                Flow::Quit
            } else {
                Flow::Continue
            };
        }
        if matches!(
            self.scene,
            Scene::Quiz | Scene::Ground | Scene::Cutscene | Scene::Credits
        ) && self.campaign.is_some()
        {
            self.ticks = self.ticks.wrapping_add(1);
            if self.scene == Scene::Credits {
                if pressed.is_held(rescue_platform::DsButton::A)
                    || pressed.is_held(rescue_platform::DsButton::Start)
                {
                    self.scene = Scene::Ground;
                }
                return Flow::Continue;
            }
            if let Some(mut camp) = self.campaign.take() {
                let outcome = camp.tick(buttons, pressed);
                self.drain_campaign_audio(&mut camp);
                match outcome {
                    CampaignOutcome::Stay => {
                        self.scene = if camp.quiz.is_some() {
                            Scene::Quiz
                        } else {
                            Scene::Ground
                        };
                        self.campaign = Some(camp);
                        self.sync_campaign_art();
                    }
                    CampaignOutcome::EnterDungeon { dungeon_id, floor } => {
                        self.config.dungeon = dungeon_id;
                        self.config.floor = floor;
                        self.campaign_dungeon_id = dungeon_id;
                        if let Some(leader) = camp.prog.active_team().first() {
                            self.config.species = leader.species;
                        }
                        self.campaign = Some(camp);
                        self.scene = Scene::Dungeon;
                        self.enter_dungeon();
                    }
                    CampaignOutcome::ShowCredits => {
                        self.campaign = Some(camp);
                        self.scene = Scene::Credits;
                    }
                }
                return Flow::Continue;
            }
        }
        if self.menu_busy(&mut pressed) {
            return Flow::Continue;
        }
        if pressed.is_held(rescue_platform::DsButton::Select)
            && matches!(self.scene, Scene::Title | Scene::Menu { .. })
        {
            self.options_return = Some(self.scene);
            self.options_menu = Some(OptionsMenu::open(&self.user_config));
            self.scene = Scene::Options;
            self.track_menu();
            return Flow::Continue;
        }
        if self.scene == Scene::Options {
            let menu = self
                .options_menu
                .get_or_insert_with(|| OptionsMenu::open(&self.user_config));
            match menu.step(pressed, &mut self.user_config) {
                OptionsOutcome::Stay => {}
                OptionsOutcome::SaveAndClose => {
                    self.pending_config = Some(self.user_config.clone());
                    self.options_menu = None;
                    self.scene = self.options_return.take().unwrap_or(Scene::Title);
                }
                OptionsOutcome::Cancel => {
                    self.options_menu = None;
                    self.scene = self.options_return.take().unwrap_or(Scene::Title);
                }
            }
            self.track_menu();
            return Flow::Continue;
        }
        if self.continue_pressed(pressed) {
            self.start_leave(Leave::Continue);
        } else {
            let mut next = self.scene.step_with(pressed, self.has_save);
            if matches!(self.scene, Scene::ConfirmDelete { yes: true })
                && matches!(next, Scene::Menu { .. })
                && (pressed.is_held(rescue_platform::DsButton::A)
                    || pressed.is_held(rescue_platform::DsButton::Start))
                && !self.delete_save()
            {
                // The save could not be deleted: back to the Delete row, which still shows it.
                next = Scene::Menu { cursor: 1 };
            }
            if matches!(self.scene, Scene::Menu { .. }) && !matches!(next, Scene::Menu { .. }) {
                self.start_leave(Leave::Scene(next));
            } else if matches!(self.scene, Scene::DevMenu { .. })
                && !matches!(next, Scene::DevMenu { .. })
            {
                match next {
                    Scene::Dungeon => {
                        self.campaign = None;
                        self.scene = Scene::Dungeon;
                    }
                    Scene::Ground => {
                        self.leave_dungeon();
                        self.campaign = Some(
                            CampaignState::new_ground_hub(self.config.seed)
                                .with_scripts(self.scripts.clone())
                                .with_placements(self.placements.clone())
                                .with_game_data(self.game_data.clone()),
                        );
                        self.sync_campaign_art();
                        self.scene = Scene::Ground;
                        return Flow::Continue;
                    }
                    Scene::Cutscene => {
                        self.leave_dungeon();
                        let mut camp = CampaignState::new_opening_cutscene(
                            self.config.seed,
                            self.scripts.clone(),
                        )
                        .with_placements(self.placements.clone())
                        .with_game_data(self.game_data.clone());
                        self.drain_campaign_audio(&mut camp);
                        self.campaign = Some(camp);
                        self.sync_campaign_art();
                        self.scene = Scene::Cutscene;
                        return Flow::Continue;
                    }
                    other => self.scene = other,
                }
            } else {
                self.scene = next;
                if self.scene == Scene::Quiz && self.campaign.is_none() {
                    self.start_campaign();
                }
            }
        }
        self.track_menu();
        self.track_log();
        match self.scene {
            Scene::Dungeon => {
                if self.game.is_none() {
                    self.enter_dungeon();
                }
                if self.scene == Scene::Dungeon {
                    self.step_dungeon(buttons, pressed);
                }
            }
            _ => {
                self.leave_dungeon();
            }
        }
        self.track_menu();
        Flow::Continue
    }

    /// Runs the menu screen's fade for this tick. `true` while it is fading: input is not read.
    /// The tick the fade out ends, the menu's choice happens and the tick goes on.
    fn menu_busy(&mut self, pressed: &mut ButtonState) -> bool {
        if !matches!(self.scene, Scene::Menu { .. }) {
            return false;
        }
        let Some(clock) = self.clock.as_mut() else {
            return false;
        };
        let was_ready = clock.ready();
        let done = clock.tick();
        if done {
            self.clock = None;
            match self.leave.take() {
                Some(Leave::Scene(s)) => {
                    self.scene = s;
                    if self.scene == Scene::Quiz && self.campaign.is_none() {
                        self.start_campaign();
                    }
                }
                Some(Leave::Continue) => self.continue_run(),
                None => {}
            }
            self.track_menu();
            *pressed = ButtonState::default();
            return false;
        }
        !was_ready || self.leave.is_some()
    }

    /// Starts the menu's fade out towards `leave`.
    fn start_leave(&mut self, leave: Leave) {
        match self.clock.as_mut() {
            Some(clock) => {
                clock.leave();
                self.leave = Some(leave);
            }
            // No clock (the scene was set from outside): leave at once.
            None => match leave {
                Leave::Scene(s) => {
                    self.scene = s;
                    if self.scene == Scene::Quiz && self.campaign.is_none() {
                        self.start_campaign();
                    }
                }
                Leave::Continue => self.continue_run(),
            },
        }
    }

    /// Keeps the menu clock in step with the scene: a menu that is up without one starts a fade
    /// in on a new backdrop, and the clock goes when the scene does.
    fn track_menu(&mut self) {
        if matches!(self.scene, Scene::Menu { .. }) {
            if self.clock.is_none() {
                self.backdrop = title::backdrop_from(self.rng.next_u32());
                self.clock = Some(MenuClock::new());
                self.leave = None;
            }
        } else {
            self.clock = None;
        }
    }

    /// Reads the adventure log's lines when its screen opens and drops them when it closes.
    fn track_log(&mut self) {
        if self.scene != Scene::AdventureLog {
            self.adventure_log = None;
        } else if self.adventure_log.is_none() {
            self.adventure_log = Some(self.read_log());
        }
    }

    /// The adventure log: what the save holds. A fresh boot has no save, so no adventure.
    // shortcut: the port's save holds one suspended run, so the log shows that run's floors
    // and team; Blue's career record (rank, dungeons cleared) is not kept yet.
    fn read_log(&self) -> Vec<String> {
        let mut lines = vec![String::from("Adventure Log")];
        let save = self.save_path.as_deref().filter(|_| self.has_save);
        match save.map(save::read) {
            None => lines.push(String::from("No adventure has been saved yet.")),
            Some(Err(_)) => lines.push(String::from("The save could not be read.")),
            Some(Ok(game)) => {
                lines.push(format!("Floors entered: {}", game.floors_entered()));
                lines.push(format!(
                    "Team members: {}",
                    game.dungeon().map_or(0, |d| d.team().len())
                ));
            }
        }
        lines.push(String::from("Press B to go back."));
        lines
    }

    /// Deletes the save file. `false` (and a notice) if it could not be removed.
    fn delete_save(&mut self) -> bool {
        self.notice = None;
        if let Some(path) = self.save_path.as_deref() {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    self.refuse(format!("the save was not deleted: {}: {e}", path.display()));
                    return false;
                }
            }
        }
        self.has_save = false;
        true
    }

    /// The title screens' frame for `screen`: the logo screen on the title, the menu screen on
    /// the menu. `None` when another scene is up or the art is not loaded.
    pub fn title_frame(&self, screen: Screen) -> Option<Frame> {
        let art = self.title.as_ref()?;
        match (self.scene, screen) {
            (Scene::Title, Screen::Bottom) => Some(art.logo_frame()),
            (Scene::Title, Screen::Top) => Some(TitleArt::black()),
            (Scene::Menu { cursor }, _) => {
                let clock = self.clock?;
                if screen == Screen::Top {
                    return Some(art.menu_top(clock.counter));
                }
                Some(art.menu_bottom(&MenuView {
                    backdrop: self.backdrop,
                    fade: clock.counter,
                    windows: clock.windows(),
                    items: MenuItem::list(self.has_save),
                    cursor,
                    blink: clock.blink,
                }))
            }
            (Scene::ConfirmDelete { yes }, _) => {
                if screen == Screen::Top {
                    return Some(art.menu_top(title::FADE_FRAMES));
                }
                let lines = [
                    String::from("Delete all of your save data?"),
                    String::from("It cannot be restored."),
                ];
                Some(art.panel_bottom(&PanelView {
                    backdrop: self.backdrop,
                    lines: &lines,
                    choices: &["No", "Yes"],
                    cursor: usize::from(yes),
                }))
            }
            (Scene::Unavailable { cursor }, _) => {
                if screen == Screen::Top {
                    return Some(art.menu_top(title::FADE_FRAMES));
                }
                let name = MenuItem::list(self.has_save).get(cursor)?.name();
                let lines = [
                    format!("{name} is not available"),
                    String::from("in this version."),
                    String::from("It needs the DS link or the"),
                    String::from("rescue password system."),
                    String::from("Press A or B."),
                ];
                Some(art.panel_bottom(&PanelView {
                    backdrop: self.backdrop,
                    lines: &lines,
                    choices: &[],
                    cursor: 0,
                }))
            }
            (Scene::AdventureLog, _) => {
                if screen == Screen::Top {
                    return Some(art.menu_top(title::FADE_FRAMES));
                }
                Some(art.panel_bottom(&PanelView {
                    backdrop: self.backdrop,
                    lines: self.adventure_log.as_deref()?,
                    choices: &[],
                    cursor: 0,
                }))
            }
            (Scene::Options, Screen::Top) => Some(art.menu_top(title::FADE_FRAMES)),
            (Scene::DevMenu { cursor }, _) => {
                if screen == Screen::Top {
                    return Some(art.menu_top(title::FADE_FRAMES));
                }
                let lines = [String::from("Dev Tools (Debug Only)")];
                let choices: Vec<&str> = DevOption::ALL.iter().map(|o| o.label()).collect();
                Some(art.panel_bottom(&PanelView {
                    backdrop: self.backdrop,
                    lines: &lines,
                    choices: &choices,
                    cursor,
                }))
            }
            _ => None,
        }
    }

    /// Frame to show for `screen`, covering title/menu scenes.
    pub fn scene_frame(&self, screen: Screen) -> Option<Frame> {
        self.title_frame(screen)
    }

    fn finish_dungeon(&mut self, cleared: bool) {
        if cleared && self.campaign.is_some() {
            self.back_after_clear();
        } else {
            self.back_to_menu();
        }
    }

    /// Whether this tick confirms Continue on the menu.
    fn continue_pressed(&self, pressed: ButtonState) -> bool {
        let confirm = pressed.is_held(rescue_platform::DsButton::A)
            || pressed.is_held(rescue_platform::DsButton::Start);
        confirm
            && matches!(self.scene, Scene::Menu { cursor }
                if MenuItem::list(self.has_save).get(cursor) == Some(&MenuItem::Continue))
    }

    /// Loads the suspend save and resumes the run on the turn it was suspended on. A save that
    /// does not read is reported and not loaded; the menu stays up.
    fn continue_run(&mut self) {
        self.notice = None;
        let Some(path) = self.save_path.clone() else {
            return;
        };
        let loaded = match save::read_with_recovery(&path) {
            Ok(loaded) => loaded,
            Err(e) => return self.refuse(format!("the save was not loaded: {e}")),
        };
        if let Some(bak) = &loaded.recovered_from {
            let bak_name = bak.file_name().map_or_else(
                || bak.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let kept_name = loaded
                .kept_as
                .as_ref()
                .and_then(|p| p.file_name())
                .map_or_else(
                    || String::from("none"),
                    |n| n.to_string_lossy().into_owned(),
                );
            let msg = format!(
                "The save was damaged. Loaded backup {bak_name}; the damaged file was kept as {kept_name}."
            );
            tracing::warn!("{msg}");
            self.notice = Some(msg);
        }
        let game = loaded.game;
        // The run's floor on the ROM: the start floor, then one per set of stairs taken.
        let climbed = game.floors_entered().saturating_sub(1);
        let floor = u8::try_from(u32::from(self.config.floor) + climbed).unwrap_or(u8::MAX);
        let data = if self.rom.is_some() {
            match self.load_floor(floor) {
                Ok(data) => Some(data),
                Err(e) => return self.refuse(format!("the saved floor did not load: {e}")),
            }
        } else {
            None
        };
        self.leave_dungeon();
        self.floor = floor;
        self.data = data;
        self.facing = Direction::Down;
        if self.tables.is_none() {
            self.tables = self.rom.as_deref().and_then(|rom| {
                Tables::from_rom(rom, self.config.species)
                    .map_err(|e| tracing::warn!("attacks are not modelled, no tables: {e}"))
                    .ok()
            });
        }
        self.game = Some(game);
        if self.show_floor() {
            self.scene = Scene::Dungeon;
        } else {
            self.leave_dungeon();
            self.refuse(String::from("the saved run has no floor to show"));
        }
    }

    /// Writes the run to the suspend save and goes back to the title. If it cannot be written
    /// the run goes on and the reason is reported.
    fn suspend(&mut self) {
        self.notice = None;
        let (Some(path), Some(game)) = (self.save_path.clone(), self.game.as_ref()) else {
            return self.refuse(String::from("there is nowhere to save the run"));
        };
        match save::write(&path, game) {
            Ok(()) => {
                self.has_save = true;
                self.leave_dungeon();
                self.scene = Scene::Title;
            }
            Err(e) => self.refuse(format!("the run was not saved: {e}")),
        }
    }

    fn refuse(&mut self, why: String) {
        tracing::warn!("{why}");
        self.notice = Some(why);
    }

    /// The ROM's data for `floor` of the run's dungeon. `Err` without a ROM or if it does not
    /// load.
    fn load_floor(&self, floor: u8) -> Result<FloorData, String> {
        let rom = self.rom.as_deref().ok_or("no ROM")?;
        FloorData::from_rom(rom, self.config.dungeon, floor, self.config.species)
    }

    /// Starts the run on its first floor. Without the ROM's floor the placeholder is drawn (the
    /// error is printed). If the sim or the view cannot start, the menu stays up.
    fn enter_dungeon(&mut self) {
        let floor = self.config.floor;
        self.floor = floor;
        self.data = match self.load_floor(floor) {
            Ok(data) => Some(data),
            Err(e) => {
                if self.rom.is_some() {
                    tracing::warn!("dungeon placeholder, the floor did not load: {e}");
                }
                None
            }
        };
        let Some((map, leader)) = dungeon::first_floor(self.config.seed, self.data.as_ref()) else {
            return self.back_to_menu();
        };
        let (species, speed, records, wild, sleep) = match self.data.as_ref() {
            Some(d) => (
                self.config.species,
                d.leader_speed(),
                d.records(),
                d.wild_spawns(),
                d.sleep_chances(),
            ),
            None => (0, 0, &[][..], &[][..], &[][..]),
        };
        let floors = sim_floors(records, floor);
        if self.tables.is_none() {
            self.tables = self.rom.as_deref().and_then(|rom| {
                Tables::from_rom(rom, species)
                    .map_err(|e| tracing::warn!("attacks are not modelled, no tables: {e}"))
                    .ok()
            });
        }
        let leader_pos = leader;
        let mut leader = leader_monster(leader_pos, species);
        if let Some(mv) = self.tables.as_ref().and_then(|t| t.moves.get(START_MOVE)) {
            leader.info.moves[0] = MoveSlot::new(mv);
        }
        let mut team = vec![leader];
        if let Some(camp) = &self.campaign {
            let active = camp.prog.active_team();
            if let Some(hero_member) = active.first() {
                team[0].info.level = hero_member.level;
                team[0].info.exp = hero_member.exp;
                team[0].info.iq = hero_member.iq;
                if hero_member.hp > 0 {
                    team[0].info.hp = hero_member.hp;
                    team[0].info.max_hp = hero_member.max_hp.max(hero_member.hp);
                    team[0].info.attack = hero_member.attack;
                    team[0].info.defence = hero_member.defence;
                }
                if hero_member
                    .moves
                    .iter()
                    .any(|m| (m.flags & MoveSlot::HOLDS_MOVE) != 0)
                {
                    team[0].info.moves = hero_member.moves;
                }
            }
            if let Some(partner_member) = active.get(1) {
                let adj = [
                    (0, 1),
                    (1, 0),
                    (0, -1),
                    (-1, 0),
                    (1, 1),
                    (1, -1),
                    (-1, 1),
                    (-1, -1),
                ];
                let partner_pos = adj
                    .iter()
                    .map(|&(dx, dy)| (leader_pos.0 + dx, leader_pos.1 + dy))
                    .find(|&(x, y)| {
                        map.tile(i32::from(x), i32::from(y))
                            .is_some_and(|t| (t.terrain & 3) == 1)
                    });
                if let Some(p_pos) = partner_pos {
                    let mut partner = leader_monster(p_pos, partner_member.species);
                    partner.info.is_team_leader = false;
                    partner.info.level = partner_member.level;
                    partner.info.exp = partner_member.exp;
                    partner.info.iq = partner_member.iq;
                    if partner_member.hp > 0 {
                        partner.info.hp = partner_member.hp;
                        partner.info.max_hp = partner_member.max_hp.max(partner_member.hp);
                        partner.info.attack = partner_member.attack;
                        partner.info.defence = partner_member.defence;
                    }
                    if partner_member
                        .moves
                        .iter()
                        .any(|m| (m.flags & MoveSlot::HOLDS_MOVE) != 0)
                    {
                        partner.info.moves = partner_member.moves;
                    } else if let Some(mv) =
                        self.tables.as_ref().and_then(|t| t.moves.get(START_MOVE))
                    {
                        partner.info.moves[0] = MoveSlot::new(mv);
                    }
                    team.push(partner);
                }
            }
        }
        let seed = self.config.seed;
        let Some(mut game) = start_run(seed, (map, team, speed), (wild, sleep), floors) else {
            return self.back_to_menu();
        };
        // shortcut: the sim places the first floor's items as it is entered, before the tables
        // can be given (`with_item_tables`), so that floor's items come from empty tables (all
        // Poke); the tables apply to the pick-ups, uses and throws and to the later floors.
        let bag_enabled = self
            .campaign
            .as_ref()
            .is_none_or(|camp| camp.story.bag_enabled());
        if let Some(d) = self.data.as_ref() {
            let mut item_tables = d.item_tables().clone();
            item_tables.has_inventory = bag_enabled;
            game = game.with_item_tables(item_tables);
            if !d.fixed_map().is_empty() && !d.fixed_table().is_empty() {
                game = game.with_fixed_room_data(d.fixed_map().to_vec(), d.fixed_table().to_vec());
            }
        } else if !bag_enabled {
            let mut item_tables = rescue_sim::items::ItemTables::new();
            item_tables.has_inventory = false;
            game = game.with_item_tables(item_tables);
        }
        if let Some(camp) = &self.campaign {
            game = game.with_progression(camp.prog.clone());
            game = game.with_story(camp.story.clone());
            game.story_mut().begin_dungeon_entry(self.config.dungeon);
            game.spawn_taken_mission_targets(self.config.dungeon, floor);
        }
        self.game = Some(game);
        if !self.show_floor() {
            self.back_to_menu();
        } else {
            self.announce_boss_floor();
        }
    }

    /// Builds the view of the sim's floor, with the leader standing. `false` if that fails.
    fn show_floor(&mut self) -> bool {
        let Some(map) = self
            .game
            .as_ref()
            .and_then(|g| g.dungeon())
            .map(|d| d.floor())
        else {
            return false;
        };
        self.dungeon = Dungeon::new(map, self.data.as_ref());
        self.walk = None;
        self.strike = None;
        self.hits.clear();
        self.fx.clear();
        self.art.clear();
        self.anim = self
            .data
            .as_ref()
            .and_then(|d| d.leader_anim(IDLE_GROUP, self.facing));
        self.redraw();
        self.dungeon.is_some()
    }

    /// One logic tick of the dungeon: the animations run, and a walk in progress is advanced.
    /// While the move menu is open it reads the presses. When no walk or attack is playing
    /// (or it ends on this tick), the buttons held are read.
    fn step_dungeon(&mut self, buttons: ButtonState, pressed: ButtonState) {
        self.ticks = self.ticks.wrapping_add(1);
        if let Some(anim) = self.anim.as_mut() {
            anim.advance(1);
        }
        if let Some(strike) = self.strike.as_mut() {
            strike.advance(1);
            if strike.finished() {
                self.strike = None;
            }
        }
        for hit in &mut self.hits {
            hit.anim.advance(1);
        }
        self.hits.retain(|h| !h.anim.finished());
        for fx in &mut self.fx {
            fx.anim.advance(1);
            // A walk ends with its legs; a strike or a hit ends with its animation.
            fx.done = match fx.walk.as_mut() {
                Some(walk) => walk.tick(),
                None => fx.anim.finished(),
            };
        }
        self.fx.retain(|fx| !fx.done);
        if self.walk.as_mut().is_some_and(Walk::tick) {
            self.walk = None;
            self.anim = self
                .data
                .as_ref()
                .and_then(|d| d.leader_anim(IDLE_GROUP, self.facing));
        }
        let idle = self.walk.is_none()
            && self.strike.is_none()
            && self.hits.is_empty()
            && self.fx.is_empty();
        match self.menu.take() {
            Some(Overlay::Main(cursor)) => self.main_menu_tick(cursor, pressed),
            Some(Overlay::Others(cursor)) => self.others_menu_tick(cursor, pressed),
            Some(Overlay::Moves(cursor)) => self.menu_tick(cursor, pressed),
            Some(Overlay::Items(menu)) => {
                self.menu = Some(Overlay::Items(menu));
                self.item_menu_tick(pressed);
            }
            Some(Overlay::Team(mut team_menu)) => {
                let team_len = self
                    .game
                    .as_ref()
                    .and_then(|g| g.dungeon())
                    .map_or(1, |d| d.team().len());
                match team_menu.step(pressed, team_len) {
                    TeamStep::Keep(msg) => {
                        self.menu = Some(Overlay::Team(team_menu));
                        if let Some(tactic) = msg {
                            self.log_lines(vec![format!("Tactic set to {tactic}.")]);
                        }
                    }
                    TeamStep::Close => {}
                }
            }
            Some(Overlay::Give(mut give_menu)) => {
                let team_len = self
                    .game
                    .as_ref()
                    .and_then(|g| g.dungeon())
                    .map_or(1, |d| d.team().len());
                match give_menu.step(pressed, team_len) {
                    None => self.menu = Some(Overlay::Give(give_menu)),
                    Some(None) => {}
                    Some(Some(target)) => {
                        let item = self.bag_item(give_menu.bag_slot);
                        let art = self.item_art();
                        let outcome = self.game.as_mut().map_or(Outcome::NotModelled, |g| {
                            g.give_item(give_menu.bag_slot, target)
                        });
                        match outcome {
                            Outcome::Applied => self.log_lines(vec![format!(
                                "Gave the {} to ally #{}.",
                                art.name(item.id),
                                target + 1
                            )]),
                            Outcome::Blocked(why) => {
                                self.log_lines(vec![items::blocked_line(&art, item.id, why)]);
                            }
                            _ => self.log_lines(vec![String::from("Nothing happens.")]),
                        }
                    }
                }
            }
            Some(Overlay::ShopConfirm(mut shop)) => match shop.step(pressed) {
                None => self.menu = Some(Overlay::ShopConfirm(shop)),
                Some(yes) => {
                    let result = self.game.as_mut().and_then(|g| {
                        if shop.buy {
                            g.pay_shop_debt(yes)
                        } else {
                            g.sell_to_shop(yes)
                        }
                    });
                    let msg = match result {
                        Some(_) if yes && shop.buy => format!("Paid {} Poke.", shop.price),
                        Some(_) if yes => format!("Sold items for {} Poke.", shop.price),
                        _ => String::from("Declined the shopkeeper."),
                    };
                    self.log_lines(vec![msg]);
                }
            },
            Some(Overlay::StairsConfirm(mut stairs)) => match stairs.step(pressed) {
                None => self.menu = Some(Overlay::StairsConfirm(stairs)),
                Some(true) => self.take_turn(Command::Wait),
                Some(false) => {
                    self.log_lines(vec![String::from("Stayed on this floor.")]);
                }
            },
            None if idle && pressed.is_held(rescue_platform::DsButton::L) => {
                self.menu = Some(Overlay::Main(0));
            }
            None if idle && input::opens_menu(pressed) => {
                self.menu = Some(Overlay::Moves(0));
            }
            None if idle && pressed.is_held(rescue_platform::DsButton::Start) => {
                self.menu = Some(Overlay::Team(TeamMenu::new()));
            }
            None if idle && input::opens_items(pressed) => {
                self.open_items();
            }
            None if idle && input::opens_ground(pressed) => {
                self.open_ground();
            }
            None if idle => {
                if let Some(command) = input::command_for_press(buttons, pressed, self.facing) {
                    self.take_turn(command);
                }
            }
            None => {}
        }
        self.redraw();
    }

    fn is_boss_floor(&self) -> bool {
        self.data.as_ref().is_some_and(FloorData::is_boss_floor)
            || dungeon::story_boss_info(self.config.dungeon, self.floor).is_some()
    }

    fn announce_boss_floor(&mut self) {
        if let Some((_, pre_line, _)) = dungeon::story_boss_info(self.config.dungeon, self.floor) {
            self.log_lines(vec![String::from(pre_line)]);
        } else if self.data.as_ref().is_some_and(FloorData::is_boss_floor) {
            self.log_lines(vec![String::from("A powerful presence blocks the way!")]);
        }
    }

    fn main_menu_tick(&mut self, mut cursor: usize, pressed: ButtonState) {
        const COUNT: usize = 6;
        if pressed.is_held(rescue_platform::DsButton::B) {
            return;
        }
        if pressed.is_held(rescue_platform::DsButton::Down) {
            cursor = (cursor + 1) % COUNT;
            self.menu = Some(Overlay::Main(cursor));
        } else if pressed.is_held(rescue_platform::DsButton::Up) {
            cursor = (cursor + COUNT - 1) % COUNT;
            self.menu = Some(Overlay::Main(cursor));
        } else if pressed.is_held(rescue_platform::DsButton::A) {
            match cursor {
                0 => self.menu = Some(Overlay::Moves(0)),
                1 => self.open_items(),
                2 => self.menu = Some(Overlay::Team(TeamMenu::new())),
                3 => self.menu = Some(Overlay::Others(0)),
                4 => self.open_ground(),
                _ => self.suspend(),
            }
        } else {
            self.menu = Some(Overlay::Main(cursor));
        }
    }

    fn others_menu_tick(&mut self, mut cursor: usize, pressed: ButtonState) {
        const COUNT: usize = 4;
        if pressed.is_held(rescue_platform::DsButton::B) {
            self.menu = Some(Overlay::Main(3));
            return;
        }
        if pressed.is_held(rescue_platform::DsButton::Down) {
            cursor = (cursor + 1) % COUNT;
            self.menu = Some(Overlay::Others(cursor));
        } else if pressed.is_held(rescue_platform::DsButton::Up) {
            cursor = (cursor + COUNT - 1) % COUNT;
            self.menu = Some(Overlay::Others(cursor));
        } else if pressed.is_held(rescue_platform::DsButton::A) {
            match cursor {
                0 => {
                    let tail: Vec<String> = self.log.iter().rev().take(3).cloned().collect();
                    if tail.is_empty() {
                        self.log_lines(vec![String::from("No recent messages.")]);
                    }
                }
                1 => {
                    let summary = self
                        .campaign
                        .as_ref()
                        .map(|c| {
                            let active = c
                                .story
                                .jobs
                                .accepted
                                .iter()
                                .filter(|j| !j.is_empty())
                                .count();
                            format!("Active missions: {active}")
                        })
                        .unwrap_or_else(|| String::from("No active missions."));
                    self.log_lines(vec![summary]);
                }
                2 => {
                    self.options_return = Some(Scene::Dungeon);
                    self.options_menu = Some(OptionsMenu::open(&self.user_config));
                    self.scene = Scene::Options;
                }
                _ => {
                    self.back_to_menu();
                }
            }
        } else {
            self.menu = Some(Overlay::Others(cursor));
        }
    }

    /// The move menu reads this tick's presses: the cursor moves, Select links/unlinks moves, a
    /// slot is used, or it closes.
    fn menu_tick(&mut self, cursor: usize, pressed: ButtonState) {
        if pressed.is_held(rescue_platform::DsButton::Select) && cursor < input::MENU_SLOTS {
            let linked = self
                .game
                .as_mut()
                .is_some_and(|g| g.toggle_move_link(cursor));
            self.menu = Some(Overlay::Moves(cursor));
            if cursor > 0 {
                let msg = if linked {
                    format!("Linked move slot {}.", cursor + 1)
                } else {
                    format!("Unlinked move slot {}.", cursor + 1)
                };
                self.log_lines(vec![msg]);
            }
            return;
        }
        match input::menu_input(pressed, cursor) {
            MenuInput::Stay => self.menu = Some(Overlay::Moves(cursor)),
            MenuInput::Cursor(to) => self.menu = Some(Overlay::Moves(to)),
            MenuInput::Close => self.menu = None,
            MenuInput::Suspend => {
                self.menu = None;
                self.suspend();
            }
            MenuInput::Use(slot) => {
                self.menu = None;
                self.take_turn(Command::UseMove {
                    slot: u8::try_from(slot).unwrap_or(0),
                    direction: None,
                });
            }
        }
    }

    /// Steps the sim with `command`. What the step did is shown: a move starts its walk, an
    /// attack its poses and log lines, the stairs take the next floor, and a cleared dungeon
    /// goes back to the menu.
    fn take_turn(&mut self, command: Command) {
        let Some(game) = self.game.as_mut() else {
            return;
        };
        let before = game.dungeon().and_then(leader_tile);
        let wild_before = game
            .dungeon()
            .map(|d| d.wild().to_vec())
            .unwrap_or_default();
        let team_before = game
            .dungeon()
            .map(|d| d.team().to_vec())
            .unwrap_or_default();
        let floor_before = game
            .dungeon()
            .map(|d| (d.floor_items().to_vec(), d.bag().money));
        let outcome = match self.tables.as_ref() {
            Some(t) => game.step_with(command, &t.data()),
            None => game.step(command),
        };
        let after = game.dungeon().and_then(leader_tile);
        let wild_after = game
            .dungeon()
            .map(|d| d.wild().to_vec())
            .unwrap_or_default();
        let team_after = game
            .dungeon()
            .map(|d| d.team().to_vec())
            .unwrap_or_default();
        match outcome {
            Outcome::Applied => {
                if let (Some(from), Some(to), Some(dir)) = (before, after, moved_in(command)) {
                    self.start_walk(from, to, dir);
                    // A partner's attack on a wild monster shows in the log.
                    let lines = combat::attack_messages(&wild_before, &wild_after);
                    self.log_lines(lines);
                    if let Some((floor, money)) = floor_before {
                        let tile = (i16::try_from(to.0), i16::try_from(to.1));
                        if let (Ok(x), Ok(y)) = tile {
                            self.log_pickups(&floor, money, Some((x, y)));
                        }
                    }
                } else if let Some(dir) = attacked_in(command, self.facing) {
                    self.show_attack(dir, &wild_before, &wild_after);
                }
                self.show_monsters((&team_before, &team_after), (&wild_before, &wild_after));
            }
            Outcome::NextFloor => self.next_floor(),
            Outcome::DungeonCleared => {
                if self.campaign.is_some() {
                    self.back_after_clear();
                } else {
                    self.finish_dungeon(true);
                }
            }
            Outcome::LeaderDefeated => {
                if self.campaign.is_some() {
                    self.back_to_menu();
                } else {
                    self.finish_dungeon(false);
                }
            }
            Outcome::Blocked(_) | Outcome::NotModelled => {}
        }
    }

    /// The item art of the floor on screen, or an empty one (items are named by number).
    fn item_art(&self) -> ItemArt {
        self.data
            .as_ref()
            .map(|d| d.item_art().clone())
            .unwrap_or_default()
    }

    /// The pick-up lines of a step that changed the floor items from `floor` (and the money from
    /// `money`). `stepped` is the tile the leader moved onto.
    fn log_pickups(
        &mut self,
        floor: &[Option<rescue_sim::items::FloorItem>],
        money: i32,
        stepped: Option<(i16, i16)>,
    ) {
        let Some(run) = self.game.as_ref().and_then(|g| g.dungeon()) else {
            return;
        };
        let (after, now) = (run.floor_items(), run.bag().money);
        let lines = items::pickup_lines(&self.item_art(), (floor, after), (money, now), stepped);
        self.log_lines(lines);
    }

    /// Y opens the bag list. With nothing in it (or no bag on this floor) it says so.
    fn open_items(&mut self) {
        let Some(run) = self.game.as_ref().and_then(|g| g.dungeon()) else {
            return;
        };
        if !run.item_tables().has_inventory {
            self.log_lines(vec![String::from("You don't have a Toolbox yet.")]);
            return;
        }
        match ItemMenu::open_list(run) {
            Some(menu) => {
                self.menu = Some(Overlay::Items(menu));
                self.print_item_menu();
            }
            None => self.log_lines(vec![String::from("There are no items.")]),
        }
    }

    /// Select opens the ground menu of the leader's tile, or the stairs confirmation prompt when
    /// standing on stairs with no item underfoot.
    fn open_ground(&mut self) {
        let Some(run) = self.game.as_ref().and_then(|g| g.dungeon()) else {
            return;
        };
        if let Some(menu) = ItemMenu::open_ground(run) {
            self.menu = Some(Overlay::Items(menu));
            self.print_item_menu();
        } else if run.stairs_pending() {
            self.menu = Some(Overlay::StairsConfirm(StairsConfirm::default()));
        } else {
            self.log_lines(vec![String::from("There is nothing here.")]);
        }
    }

    /// The open menu's text, as the log prints a line (no menu is drawn yet).
    fn print_item_menu(&self) {
        let (Some(menu), Some(run)) = (
            self.item_menu(),
            self.game.as_ref().and_then(|g| g.dungeon()),
        ) else {
            return;
        };
        let art = self.item_art();
        tracing::info!("{}", menu.describe(run, &|id| art.name(id)));
    }

    /// `021803B8`: whether the leader's species may throw (the menu gate of `021693DC`). With no
    /// ROM the placeholder table lets species 0 throw.
    fn leader_can_throw(&self) -> bool {
        self.data.as_ref().map_or_else(
            || items::placeholder_throw_params().species_can_throw(0),
            |d| d.throw_params().species_can_throw(self.config.species),
        )
    }

    /// The open item menu reads this tick's presses; a choice is carried out.
    fn item_menu_tick(&mut self, pressed: ButtonState) {
        let Some(Overlay::Items(menu)) = self.menu.take() else {
            return;
        };
        let can_throw = self.leader_can_throw();
        let Some(run) = self.game.as_ref().and_then(|g| g.dungeon()) else {
            return;
        };
        let (menu, action) = menu.input(pressed, run, self.facing, can_throw);
        self.menu = menu.map(Overlay::Items);
        if pressed.held().next().is_some() {
            self.print_item_menu();
        }
        if let Some(action) = action {
            self.item_action(action);
        }
    }

    /// Runs one leader turn `act` of the item menu through the sim, then shows what the monsters
    /// did in it, as `take_turn` does. `None` if there is no run.
    fn item_turn<R>(
        &mut self,
        act: impl FnOnce(&mut GameState, Option<&CombatData<'_>>) -> (Outcome, R),
    ) -> Option<R> {
        let game = self.game.as_mut()?;
        let team = |g: &GameState| g.dungeon().map(|d| d.team().to_vec()).unwrap_or_default();
        let wild = |g: &GameState| g.dungeon().map(|d| d.wild().to_vec()).unwrap_or_default();
        let (team_before, wild_before) = (team(game), wild(game));
        let data = self.tables.as_ref().map(Tables::data);
        let (outcome, result) = act(game, data.as_ref());
        let (team_after, wild_after) = (team(game), wild(game));
        match outcome {
            Outcome::Applied => {
                self.show_monsters((&team_before, &team_after), (&wild_before, &wild_after));
            }
            Outcome::NextFloor => self.next_floor(),
            Outcome::DungeonCleared => {
                if self.campaign.is_some() {
                    self.back_after_clear();
                } else {
                    self.finish_dungeon(true);
                }
            }
            Outcome::LeaderDefeated => {
                if self.campaign.is_some() {
                    self.back_to_menu();
                } else {
                    self.finish_dungeon(false);
                }
            }
            Outcome::Blocked(_) | Outcome::NotModelled => {}
        }
        Some(result)
    }

    /// The item in bag slot `slot` of the run, or an empty one.
    fn bag_item(&self, slot: u8) -> rescue_sim::items::Item {
        self.game
            .as_ref()
            .and_then(|g| g.dungeon())
            .and_then(|d| d.bag().slots.get(usize::from(slot)).copied())
            .unwrap_or_default()
    }

    /// Carries out a choice of the Items or ground menu with the sim's item API and logs what
    /// happened.
    fn item_action(&mut self, action: Action) {
        let art = self.item_art();
        let lines = match action {
            Action::Info(id) => art.description(id),
            Action::Give(slot) => {
                let item = self.bag_item(slot);
                let team_len = self
                    .game
                    .as_ref()
                    .and_then(|g| g.dungeon())
                    .map_or(1, |d| d.team().len());
                if team_len > 1 {
                    self.menu = Some(Overlay::Give(GiveMenu {
                        bag_slot: slot,
                        cursor: 1,
                    }));
                    vec![format!("Give the {} to whom?", art.name(item.id))]
                } else {
                    vec![String::from("No team ally to give items to.")]
                }
            }
            Action::Buy => {
                let Some(game) = self.game.as_mut() else {
                    return;
                };
                let outcome = game.buy_shop_stock();
                let debt = game.dungeon().map_or(0, |d| d.shop_totals().debt());
                match outcome {
                    Outcome::Applied => {
                        if debt > 0 {
                            self.menu = Some(Overlay::ShopConfirm(ShopConfirm::new(true, debt)));
                            vec![format!("Picked up shop stock (owe {debt} Poke).")]
                        } else {
                            vec![String::from("Bought the shop item.")]
                        }
                    }
                    Outcome::Blocked(why) => vec![items::blocked_line(&art, 0, why)],
                    _ => vec![String::from("Nothing happens.")],
                }
            }
            Action::Use(slot) => {
                let item = self.bag_item(slot);
                let eat = matches!(
                    self.game
                        .as_ref()
                        .and_then(|g| g.dungeon())
                        .map(|d| d.item_tables().category(item.id)),
                    Some(2 | 3)
                );
                let done = self.item_turn(|g, data| {
                    let command = Command::UseItem { slot };
                    let outcome = match data {
                        Some(d) => g.step_with(command, d),
                        None => g.step(command),
                    };
                    let used = g.dungeon().and_then(|d| d.last_item_use());
                    (outcome, (outcome, used))
                });
                match done {
                    Some((Outcome::Applied, used)) => {
                        vec![items::use_line(&art, item.id, eat, used.map(|u| u.1))]
                    }
                    Some((Outcome::Blocked(why), _)) => {
                        vec![items::blocked_line(&art, item.id, why)]
                    }
                    _ => vec![String::from("Nothing happens.")],
                }
            }
            Action::Place(slot) => {
                let item = self.bag_item(slot);
                let done = self.item_turn(|g, _| {
                    let outcome = g.drop_item(slot);
                    (outcome, outcome)
                });
                match done {
                    Some(Outcome::Applied) => vec![format!("Placed the {}.", art.name(item.id))],
                    Some(Outcome::Blocked(why)) => vec![items::blocked_line(&art, item.id, why)],
                    _ => vec![String::from("Nothing happens.")],
                }
            }
            Action::Swap(slot) => {
                let item = self.bag_item(slot);
                let floor = self
                    .game
                    .as_ref()
                    .and_then(|g| g.dungeon())
                    .and_then(|d| d.team().first().and_then(|l| d.floor_item_at(l.pos)))
                    .unwrap_or_default();
                let done = self.item_turn(|g, _| {
                    let outcome = g.swap_floor_item(SwapSource::Bag(slot));
                    (outcome, outcome)
                });
                match done {
                    Some(Outcome::Applied) => vec![format!(
                        "Swapped the {} for the {}.",
                        art.name(item.id),
                        art.name(floor.id)
                    )],
                    Some(Outcome::Blocked(why)) => vec![items::blocked_line(&art, item.id, why)],
                    _ => vec![String::from("Nothing happens.")],
                }
            }
            Action::Throw(slot, dir) => {
                let item = self.bag_item(slot);
                self.facing = dir;
                let params = self
                    .data
                    .as_ref()
                    .map_or_else(items::placeholder_throw_params, |d| {
                        d.throw_params().clone()
                    });
                let done = self.item_turn(|g, data| {
                    let Some(data) = data else {
                        // shortcut: a throw needs the combat tables, which only a ROM gives.
                        return (Outcome::NotModelled, ThrowResult::Unmodelled);
                    };
                    let result = g.throw_item(ThrowSource::Bag(slot), dir, None, &params, data);
                    let outcome = match &result {
                        ThrowResult::Thrown(r) if r.leader_down => Outcome::LeaderDefeated,
                        ThrowResult::Thrown(_) | ThrowResult::Skipped => Outcome::Applied,
                        ThrowResult::Blocked(b) => Outcome::Blocked(*b),
                        _ => Outcome::NotModelled,
                    };
                    (outcome, result)
                });
                match done {
                    Some(result) => vec![items::throw_line(&art, item.id, &result)],
                    None => Vec::new(),
                }
            }
        };
        self.log_lines(lines);
    }

    /// Shows an attack facing `dir`: the leader's strike, a hit reaction on each monster that
    /// lost HP, and the log lines. A defeated monster is gone from the sim's list, so it is no
    /// longer drawn. An attack that changed nothing missed.
    fn show_attack(&mut self, dir: Direction, before: &[Monster], after: &[Monster]) {
        self.facing = dir;
        self.strike = self
            .data
            .as_ref()
            .and_then(|d| d.leader_strike(ATTACK_GROUP, dir));
        let mut lines =
            combat::attack_messages_named(before, after, &|sp| self.game_data.species_name(sp));
        if lines.is_empty() {
            // shortcut: a placeholder line, as the ROM's strings are not read (`combat`).
            lines.push(String::from("The attack missed."));
        }
        for pos in combat::hit_tiles(before, after) {
            let species = before.iter().find(|m| m.pos == pos).map(|m| m.info.species);
            let anim = species
                .and_then(|sp| self.art_of(sp))
                .and_then(|a| a.anim(HIT_GROUP, 0, false));
            if let Some(anim) = anim {
                self.hits.push(HitAnim { pos, anim });
            }
        }
        self.log_lines(lines);
    }

    /// Prints `lines` and keeps the last of them in the message log.
    fn log_lines(&mut self, lines: Vec<String>) {
        for line in &lines {
            tracing::info!("{line}");
        }
        self.log.extend(lines);
        let extra = self.log.len().saturating_sub(LOG_LINES);
        self.log.drain(..extra);
    }

    /// Shows what the monsters did in the turn: their walks, strikes and reactions, and the log
    /// lines of their attacks and statuses (`combat::monster_acts`).
    fn show_monsters(&mut self, team: (&[Monster], &[Monster]), wild: (&[Monster], &[Monster])) {
        let (acts, lines) =
            combat::monster_acts_named(team, wild, &|sp| self.game_data.species_name(sp));
        for Act { species, pos, kind } in acts {
            let (group, dir, looping, walk) = match kind {
                ActKind::Walk(w) => (WALK_GROUP, w.dir() as usize, true, Some(w)),
                ActKind::Attack(d) => (ATTACK_GROUP, d as usize, false, None),
                ActKind::Hit => (HIT_GROUP, 0, false, None),
            };
            let anim = self
                .art_of(species)
                .and_then(|a| a.anim(group, dir, looping));
            if let Some(anim) = anim {
                self.fx.push(Fx {
                    species,
                    pos,
                    walk,
                    anim,
                    done: false,
                });
            }
        }
        self.log_lines(lines);
    }

    /// The sprite of wild species `species`, read from the dump the first time it is asked for.
    fn art_of(&mut self, species: u16) -> Option<&MonsterArt> {
        if !self.art.contains_key(&species) {
            let rom = self.rom.as_deref()?;
            match MonsterArt::from_rom(rom, species) {
                Ok(art) => {
                    self.art.insert(species, art);
                }
                Err(e) => {
                    tracing::warn!("species {species} is not drawn: {e}");
                    return None;
                }
            }
        }
        self.art.get(&species)
    }

    /// The wild monsters in view, each at its idle pose or its hit reaction.
    fn figures(&mut self) -> Vec<Figure> {
        // The partners (team slots after the leader), then the wild monsters.
        let monsters: Vec<Monster> = self
            .game
            .as_ref()
            .and_then(|g| g.dungeon())
            .map(|d| d.team().iter().skip(1).chain(d.wild()).cloned().collect())
            .unwrap_or_default();
        let mut out = Vec::new();
        for m in monsters.iter().filter(|m| m.visible) {
            let fx = self
                .fx
                .iter()
                .find(|f| f.pos == m.pos && f.species == m.info.species)
                .map(|f| (f.anim.clone(), f.walk));
            let hit = self
                .hits
                .iter()
                .find(|h| h.pos == m.pos)
                .map(|h| h.anim.clone());
            let ticks = self.ticks;
            let dir = usize::from(m.info.direction) % 8;
            let Some(art) = self.art_of(m.info.species) else {
                continue;
            };
            let (fx_anim, walk) = fx.unzip();
            let walk = walk.flatten();
            let anim = hit.or(fx_anim).or_else(|| {
                let mut idle = art.anim(IDLE_GROUP, dir, true)?;
                idle.advance(ticks);
                Some(idle)
            });
            let Some(anim) = anim else {
                continue;
            };
            let Some(image) = art.image(&anim) else {
                continue;
            };
            let step = anim.step().offset;
            // A walking monster is drawn from the tile its leg starts on.
            let (cell, sub) = walk
                .map_or(((i32::from(m.pos.0), i32::from(m.pos.1)), (0, 0)), |w| {
                    w.pose()
                });
            out.push(Figure {
                cell,
                offset: (i32::from(step.0) + sub.0, i32::from(step.1) + sub.1),
                image,
                mark: combat::has_status(&m.info).then(|| mark_of(&m.info)),
            });
        }
        out.extend(self.item_figures());
        out
    }

    /// The floor items and money in play, drawn after (behind) the monsters.
    // shortcut: every floor item is drawn, whether or not the leader has seen its tile (the
    // sprite rule of `docs/re/visibility.md` P3 is not applied here).
    fn item_figures(&self) -> Vec<Figure> {
        let (Some(run), Some(data)) = (self.game.as_ref().and_then(|g| g.dungeon()), &self.data)
        else {
            return Vec::new();
        };
        run.floor_items()
            .iter()
            .flatten()
            .filter_map(|f| {
                Some(Figure {
                    cell: (i32::from(f.pos.0), i32::from(f.pos.1)),
                    offset: (0, 0),
                    image: data.item_image(f.item.id)?,
                    mark: None,
                })
            })
            .collect()
    }

    /// Starts the walk of the leader from `from` to `to`, one leg a tile, facing `dir`. The walk
    /// holds the leader's place on screen until it ends (`walk::Walk`).
    fn start_walk(&mut self, from: (i32, i32), to: (i32, i32), dir: Direction) {
        let legs = to.0.abs_diff(from.0).max(to.1.abs_diff(from.1));
        let Some(walk) = Walk::new(from, dir, legs) else {
            return;
        };
        self.facing = dir;
        self.walk = Some(walk);
        self.anim = self
            .data
            .as_ref()
            .and_then(|d| d.leader_anim(WALK_GROUP, dir));
    }

    /// The stairs took the leader to the next floor: the sim has built it, and the view and the
    /// ROM's floor follow. Without the ROM's floor the menu stays up.
    fn next_floor(&mut self) {
        let floor = self.floor.saturating_add(1);
        let data = if self.rom.is_some() {
            match self.load_floor(floor) {
                Ok(data) => Some(data),
                Err(e) => {
                    tracing::warn!("the next floor did not load: {e}");
                    return self.back_to_menu();
                }
            }
        } else {
            None
        };
        self.floor = floor;
        self.data = data;
        if !self.show_floor() {
            self.back_to_menu();
        } else {
            self.announce_boss_floor();
        }
    }

    /// Draws the top screen with the leader at its pose (the walk's, or standing on the sim's
    /// tile; the attack pose over either) and the wild monsters.
    fn redraw(&mut self) {
        let figures = self.figures();
        let (Some(view), Some(data)) = (self.dungeon.as_mut(), self.data.as_ref()) else {
            return;
        };
        let Some(anim) = self.strike.as_ref().or(self.anim.as_ref()) else {
            return;
        };
        let (cell, sub) = match &self.walk {
            Some(walk) => walk.pose(),
            None => {
                let tile = self
                    .game
                    .as_ref()
                    .and_then(|g| g.dungeon())
                    .and_then(leader_tile);
                (tile.unwrap_or((0, 0)), (0, 0))
            }
        };
        let leader_mark = self
            .game
            .as_ref()
            .and_then(|g| g.dungeon())
            .and_then(|d| d.team().first())
            .filter(|l| combat::has_status(&l.info))
            .map(|l| mark_of(&l.info));
        view.draw(
            data,
            (anim, data.leader_image(anim)),
            cell,
            sub,
            &figures,
            leader_mark,
        );
        if let Some(d) = self.game.as_ref().and_then(|g| g.dungeon()) {
            view.apply_fog(d.floor(), cell, sub, d.darkness());
            if let Some(leader) = d.team().first() {
                let status = rescue_render::lower::Status {
                    basement: true,
                    floor: u32::from(self.floor),
                    level: u32::from(leader.info.level),
                    hp: u32::from(leader.info.hp.max(0) as u16),
                    max_hp: u32::from(leader.info.max_hp.max(0) as u16),
                    flag: true,
                };
                view.draw_status_hud(data, &status);
            }
            let log_canvas = if !self.log.is_empty() && self.text.has_rom_font() {
                let mut canvas = rescue_render::text::Canvas::window();
                let tail: Vec<&str> = self
                    .log
                    .iter()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(String::as_str)
                    .collect();
                for (i, line) in tail.iter().enumerate() {
                    let y = rescue_render::text::LINE_START.1
                        + i as i32 * rescue_render::text::LINE_PITCH;
                    self.text.draw_to_canvas(
                        &mut canvas,
                        rescue_render::text::LINE_START.0,
                        y,
                        line,
                        7,
                    );
                }
                Some(canvas)
            } else {
                None
            };
            view.update_minimap(
                d.floor(),
                data,
                d.team(),
                d.wild(),
                d.floor_items(),
                d.floor().stairs,
                log_canvas.as_ref(),
            );
        }
    }

    fn sync_dungeon_to_campaign(&mut self, camp: &mut CampaignState, cleared: bool) {
        let Some(game) = self.game.as_ref() else {
            return;
        };
        camp.prog = game.progression().clone();
        camp.story = game.story().clone();
        camp.bag = *game.bag();
        if let Some(d) = game.dungeon() {
            for (slot_i, mon) in d.team().iter().enumerate() {
                if let Some(member) = camp
                    .prog
                    .roster
                    .iter_mut()
                    .find(|r| r.active_slot == Some(slot_i as u8))
                {
                    member.level = mon.info.level;
                    member.exp = mon.info.exp;
                    member.iq = mon.info.iq;
                    member.max_hp = mon.info.max_hp.max(1);
                    member.hp = member.max_hp;
                    member.attack = mon.info.attack;
                    member.defence = mon.info.defence;
                    member.moves = mon.info.moves;
                }
            }
        }
        if !cleared {
            let _ = camp.story.apply_dungeon_result(
                self.campaign_dungeon_id,
                DungeonResult::Defeat,
                &mut camp.bag,
                &mut camp.rng,
            );
        }
    }

    /// Syncs campaign progression after clearing a dungeon, or falls back to the main menu.
    fn back_after_clear(&mut self) {
        if let Some(mut camp) = self.campaign.take() {
            self.sync_dungeon_to_campaign(&mut camp, true);
            camp.on_dungeon_cleared(self.campaign_dungeon_id, self.floor);
            if let Some((_, _, post_line)) =
                dungeon::story_boss_info(self.campaign_dungeon_id, self.floor)
            {
                camp.notice = Some(String::from(post_line));
            }
            self.drain_campaign_audio(&mut camp);
            self.campaign = Some(camp);
            self.sync_campaign_art();
            self.leave_dungeon();
            self.scene = Scene::Ground;
        } else {
            self.back_to_menu();
        }
    }

    /// Drops the run and goes back to the menu's first entry (or Ground mode in a campaign).
    fn back_to_menu(&mut self) {
        if let Some(mut camp) = self.campaign.take() {
            self.sync_dungeon_to_campaign(&mut camp, false);
            self.campaign = Some(camp);
        }
        self.leave_dungeon();
        self.scene = if self.campaign.is_some() {
            Scene::Ground
        } else {
            Scene::Menu { cursor: 0 }
        };
    }

    /// Drops the run and its view, as leaving the dungeon does.
    fn leave_dungeon(&mut self) {
        self.game = None;
        self.dungeon = None;
        self.data = None;
        self.walk = None;
        self.anim = None;
        self.strike = None;
        self.hits.clear();
        self.fx.clear();
        self.art.clear();
        self.menu = None;
        self.log.clear();
    }
}

/// The marker class of a monster: red for a wild one, yellow for a partner, white for the leader
/// (`render::minimap::classify`). The species and status bytes it also reads are left 0.
fn mark_of(info: &EntityInfo) -> MonsterMark {
    classify(MonsterInfo {
        species: 0,
        status: 0,
        hostile: u8::from(info.not_team_member),
        leader: u8::from(info.is_team_leader),
    })
}

/// The leader's tile on the sim's floor.
fn leader_tile(run: &rescue_sim::state::Dungeon) -> Option<(i32, i32)> {
    let leader = run.team().first()?;
    Some((i32::from(leader.pos.0), i32::from(leader.pos.1)))
}

/// The direction a command moves the leader in, if it moves it.
fn moved_in(command: Command) -> Option<Direction> {
    match command {
        Command::Move(dir) | Command::Run(dir) => Some(dir),
        _ => None,
    }
}

/// The direction an attack command strikes in, if `command` is one.
fn attacked_in(command: Command, facing: Direction) -> Option<Direction> {
    match command {
        Command::Attack(dir) => Some(dir),
        Command::UseMove { direction, .. } => Some(direction.unwrap_or(facing)),
        _ => None,
    }
}

/// The run on its first floor: the spawn list `wild`, the species sleep chances `sleep` (so a
/// natural spawn can start asleep) and the floor records `floors`. `None` if the team does not fit.
fn start_run(
    seed: u32,
    (map, team, speed): (Floor, Vec<Monster>, i32),
    (wild, sleep): (&[MonsterSpawn], &[u8]),
    floors: Vec<FloorRecord>,
) -> Option<GameState> {
    let game = GameState::in_dungeon_with_floors(seed, floors, map, team, speed, wild).ok()?;
    Some(game.with_species_sleep_chances(sleep.to_vec()))
}

/// The floors the sim counts for a run that starts on floor `start`. The sim numbers its floors
/// from 1 (`GameState::floors_entered`) and takes the next floor from index `floors_entered + 1`,
/// so its list is the placeholder (index 0), then the records from the start floor on: the start
/// floor is at index 1.
fn sim_floors(records: &[FloorRecord], start: u8) -> Vec<FloorRecord> {
    let mut floors: Vec<FloorRecord> = records.first().copied().into_iter().collect();
    floors.extend(records.iter().skip(usize::from(start)).copied());
    floors
}

/// The leader as the sim's team: on `pos`, of species `species`.
// shortcut: the leader's level, stats, IQ and regeneration are not read from the ROM yet. Level
// 1 with 100 HP stands in, and the belly starts at a floor's full 100.000. Upgrade when the
// species' stats and the save set the leader.
pub(crate) fn leader_monster(pos: (i16, i16), species: u16) -> Monster {
    Monster {
        pos,
        visible: true,
        info: EntityInfo {
            species,
            apparent_species: species,
            not_team_member: false,
            is_team_leader: true,
            level: 1,
            iq: 0,
            hp: 100,
            max_hp: 100,
            attack: [0, 0],
            defence: [0, 0],
            offensive_stages: [10, 10],
            defensive_stages: [10, 10],
            accuracy_stage: 10,
            evasion_stage: 10,
            types: [0, 0],
            abilities: [0, 0],
            moves: [MoveSlot::default(); 4],
            speed_up: [0; 5],
            speed_down: [0; 5],
            // Direction 0, south: the facing of a new run.
            direction: 0,
            belly: 100_000,
            belly_empty: false,
            regen_acc: 0,
            status: Default::default(),
            regen_speed: 0,
            exp: 0,
            exp_gained: 0,
            iq_skills: 0,
            bide_move_slot: 0,
            exposed: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use rescue_data::dungeon::FLOOR_PROPERTIES;
    use rescue_nds::rom::RomId;
    use rescue_platform::DsButton;
    use rescue_sim::floor::{HEIGHT, TERRAIN_STAIRS, WIDTH};

    use crate::item_menu::Entry;
    use crate::walk::TILE_FRAMES;

    const RUN: RunConfig = RunConfig {
        seed: dungeon::SEED,
        dungeon: dungeon::DEFAULT_DUNGEON,
        floor: dungeon::DEFAULT_FLOOR,
        species: dungeon::DEFAULT_SPECIES,
    };

    fn held(b: DsButton) -> ButtonState {
        buttons(&[b])
    }

    fn buttons(list: &[DsButton]) -> ButtonState {
        let mut s = ButtonState::default();
        for b in list {
            s.set(*b, true);
        }
        s
    }

    fn tap(app: &mut App, b: DsButton) {
        app.tick(held(b));
        app.tick(ButtonState::default());
    }

    /// Waits out the menu's fade in or out.
    fn fade(app: &mut App) {
        for _ in 0..crate::title::FADE_FRAMES {
            app.tick(ButtonState::default());
        }
    }

    /// A tap on the menu: waits for the fade in, taps, then waits for the fade out.
    fn choose(app: &mut App, b: DsButton) {
        fade(app);
        tap(app, b);
        fade(app);
    }

    fn ready() -> RomCheck {
        RomCheck::Ready(RomId::BlueRescueTeamEur)
    }

    /// The leader's tile on the run's floor.
    fn leader(app: &App) -> Option<(i16, i16)> {
        let run = app.game.as_ref()?.dungeon()?;
        run.team().first().map(|m| m.pos)
    }

    /// Puts the leader on `tile` of the run's floor: a test shortcut, so the walk to it is not
    /// run here. The run keeps its floor records.
    fn place_leader(app: &mut App, tile: (i16, i16)) {
        let game = app.game.take().expect("a run is up");
        let map = game.dungeon().expect("a floor").floor().clone();
        let seed = game.run_seed();
        let floors = game.floors().to_vec();
        let team = vec![leader_monster(tile, 0)];
        let placed = GameState::in_dungeon(seed, map, team, 0).expect("the team fits");
        app.game = Some(placed.with_floors(floors));
    }

    /// The tiles of the run's floor that have the stairs flag.
    fn stairs_tiles(app: &App) -> Vec<(i16, i16)> {
        let map = app
            .game
            .as_ref()
            .and_then(|g| g.dungeon())
            .expect("a floor")
            .floor();
        (0..HEIGHT)
            .flat_map(|y| (0..WIDTH).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                map.tile(x as i32, y as i32)
                    .is_some_and(|t| t.terrain & TERRAIN_STAIRS != 0)
            })
            .map(|(x, y)| (x as i16, y as i16))
            .collect()
    }

    /// The first stairs tile of the run's floor.
    fn stairs_tile(app: &App) -> (i16, i16) {
        *stairs_tiles(app).first().expect("the floor has stairs")
    }

    /// A tile next to a stairs tile, and the D-pad button that steps from it onto the stairs. The
    /// sim decides which steps are valid, so each candidate is tried on a copy of the run.
    fn approach_to_stairs(app: &App) -> ((i16, i16), DsButton) {
        let steps = [
            (DsButton::Up, (0, -1)),
            (DsButton::Down, (0, 1)),
            (DsButton::Left, (-1, 0)),
            (DsButton::Right, (1, 0)),
        ];
        for stairs in stairs_tiles(app) {
            for (button, (dx, dy)) in steps {
                let start = (stairs.0 - dx, stairs.1 - dy);
                let mut trial = app.clone();
                place_leader(&mut trial, start);
                trial.tick(held(button));
                if leader(&trial) == Some(stairs) {
                    return (start, button);
                }
            }
        }
        panic!("no tile next to the stairs steps onto them");
    }

    /// Walks the leader from a tile next to the stairs onto them, holding the direction the whole
    /// way as a player does. Checks the walk on the way; the last tick ends the walk and the
    /// stairs take the leader, so the caller checks the outcome.
    fn walk_onto_the_stairs(app: &mut App) {
        let (start, button) = approach_to_stairs(app);
        place_leader(app, start);
        let stairs = stairs_tile(app);
        app.tick(held(button));
        assert_eq!(
            leader(app),
            Some(stairs),
            "the move puts the leader on the stairs"
        );
        assert!(app.walk.is_some(), "the move starts a walk");
        for frame in 1..TILE_FRAMES {
            app.tick(held(button));
            assert_eq!(
                app.scene,
                Scene::Dungeon,
                "the walk holds the scene, frame {frame}"
            );
            assert!(app.walk.is_some(), "the walk runs, frame {frame}");
        }
        app.tick(held(button));
    }

    // --- The Items and ground menus (#555) ---

    use rescue_sim::floor::{TERRAIN_FLOOR, TERRAIN_TYPE_MASK};
    use rescue_sim::items::{FloorItem, Item, POKE};

    const APPLE: u8 = 0x52;
    const ROCK: u8 = 1;

    /// A plain floor tile with `run` more plain floor tiles to its right, no stairs.
    fn corridor(run: i32) -> (i16, i16) {
        let app = App::new(&ready(), None, RUN, true);
        let map = app
            .game
            .as_ref()
            .and_then(|g| g.dungeon())
            .expect("a floor")
            .floor();
        let plain = |x: i32, y: i32| {
            map.tile(x, y).is_some_and(|t| {
                t.terrain & TERRAIN_TYPE_MASK == TERRAIN_FLOOR && t.terrain & TERRAIN_STAIRS == 0
            })
        };
        for y in 0..HEIGHT as i32 {
            for x in 0..WIDTH as i32 {
                if (0..=run).all(|d| plain(x + d, y)) {
                    return (x as i16, y as i16);
                }
            }
        }
        panic!("no corridor of {run} tiles");
    }

    /// A run with the leader on `tile`, no wild monsters, `bag` in the first bag slots, the floor
    /// items `floor`, and item categories for the ids the tests use.
    fn with_items(tile: (i16, i16), bag: &[Item], floor: &[((i16, i16), Item)]) -> App {
        with_team(tile, bag, floor, false)
    }

    /// As [`with_items`], with a partner beside the leader when `partner` is set.
    fn with_team(
        tile: (i16, i16),
        bag: &[Item],
        floor: &[((i16, i16), Item)],
        partner: bool,
    ) -> App {
        let mut app = App::new(&ready(), None, RUN, true);
        let game = app.game.take().expect("a run is up");
        let mut snap = game.snapshot();
        let mut resume = game.resume();
        let dungeon = snap.dungeon.as_mut().expect("a floor");
        dungeon.team[0].pos = tile;
        dungeon.team.truncate(1);
        if partner {
            let mut mate = dungeon.team[0].clone();
            mate.pos = (tile.0 + 1, tile.1);
            dungeon.team.push(mate);
        }
        dungeon.wild.clear();
        let mut slots = [Item::default(); rescue_sim::items::BAG_SLOTS];
        slots[..bag.len()].copy_from_slice(bag);
        resume.items.bag.slots = slots;
        let tables = &mut resume.items.tables;
        tables.categories = vec![0; 256];
        tables.categories[usize::from(APPLE)] = 3;
        tables.categories[usize::from(POKE)] = 6;
        let items = resume.dungeon.as_mut().expect("a floor");
        items.floor_items = floor
            .iter()
            .map(|&(pos, item)| Some(FloorItem { pos, item }))
            .collect();
        items.num_items = floor.len() as u16;
        app.game = Some(GameState::restore_with(&snap, &resume).expect("restores"));
        app.show_floor();
        app
    }

    fn run_of(app: &App) -> &rescue_sim::state::Dungeon {
        app.game
            .as_ref()
            .and_then(|g| g.dungeon())
            .expect("a floor")
    }

    fn bag_ids(app: &App) -> Vec<u8> {
        let slots = run_of(app).bag().slots;
        slots.iter().filter(|i| i.exists()).map(|i| i.id).collect()
    }

    fn floor_ids(app: &App) -> Vec<(i16, u8)> {
        let floor = run_of(app).floor_items();
        floor
            .iter()
            .flatten()
            .map(|f| (f.pos.0, f.item.id))
            .collect()
    }

    /// Waits out any walk or animation so the next input is read.
    fn settle(app: &mut App) {
        for _ in 0..200 {
            app.tick(ButtonState::default());
        }
    }

    fn last_log(app: &App) -> &str {
        app.log().last().map_or("", String::as_str)
    }

    fn labels(app: &App) -> Vec<&'static str> {
        match app.item_menu() {
            Some(ItemMenu::Actions { entries, .. }) => entries.iter().map(|e| e.label()).collect(),
            Some(ItemMenu::Ground { entries, .. }) => entries.iter().map(|e| e.label()).collect(),
            other => panic!("no submenu is up: {other:?}"),
        }
    }

    fn open_actions(app: &mut App) {
        tap(app, DsButton::Y);
        assert!(matches!(app.item_menu(), Some(ItemMenu::List { .. })));
        tap(app, DsButton::A);
        assert!(matches!(app.item_menu(), Some(ItemMenu::Actions { .. })));
    }

    #[test]
    fn items_menu_says_so_with_an_empty_bag_and_ground_menu_with_nothing_underfoot() {
        let mut app = with_items(corridor(3), &[], &[]);
        tap(&mut app, DsButton::Y);
        assert!(app.item_menu().is_none());
        assert_eq!(last_log(&app), "There are no items.");
        tap(&mut app, DsButton::Select);
        assert!(app.item_menu().is_none());
        assert_eq!(last_log(&app), "There is nothing here.");
    }

    #[test]
    fn eating_an_item_uses_it_up_and_closes_the_menu() {
        let bag = [Item::new(APPLE, 0), Item::new(ROCK, 4)];
        // A food item (category 3) offers Eat, then Place, Throw, Info: a lone leader has no Give.
        let mut app = with_items(corridor(3), &bag, &[]);
        open_actions(&mut app);
        assert_eq!(labels(&app), ["Eat", "Place", "Throw", "Info"]);
        // With a partner Give comes after Eat (021693DC).
        let mut app = with_team(corridor(3), &bag, &[], true);
        open_actions(&mut app);
        assert_eq!(labels(&app), ["Eat", "Give", "Place", "Throw", "Info"]);
        let mut app = with_items(corridor(3), &bag, &[]);
        open_actions(&mut app);
        tap(&mut app, DsButton::A);
        assert!(app.item_menu().is_none(), "using closes the menu");
        assert_eq!(
            bag_ids(&app),
            [ROCK],
            "the apple is gone, the bag compacted"
        );
        assert_eq!(last_log(&app), "Ate the Item 82.");
    }

    #[test]
    fn a_thrown_item_has_no_use_entry_and_give_opens_target_selector_or_info() {
        let mut app = with_team(corridor(3), &[Item::new(ROCK, 4)], &[], true);
        open_actions(&mut app);
        assert_eq!(labels(&app), ["Give", "Place", "Throw", "Info"]);
        tap(&mut app, DsButton::A); // Give
        assert_eq!(last_log(&app), "Give the Item 1 to whom?");
        assert!(matches!(app.menu, Some(Overlay::Give(_))));
        tap(&mut app, DsButton::A); // Confirm give to ally #2
        assert_eq!(last_log(&app), "Gave the Item 1 to ally #2.");
        assert!(app.menu.is_none());

        let mut app2 = with_team(corridor(3), &[Item::new(ROCK, 4)], &[], true);
        open_actions(&mut app2);
        for _ in 0..3 {
            tap(&mut app2, DsButton::Down);
        }
        tap(&mut app2, DsButton::A); // Info
        assert!(
            last_log(&app2).contains("nothing to tell"),
            "{}",
            last_log(&app2)
        );
        assert!(matches!(app2.item_menu(), Some(ItemMenu::Actions { .. })));
        tap(&mut app2, DsButton::B);
        assert!(matches!(app2.item_menu(), Some(ItemMenu::List { .. })));
        tap(&mut app2, DsButton::B);
        assert!(app2.item_menu().is_none());
        assert_eq!(bag_ids(&app2), [ROCK], "nothing was spent");
    }

    #[test]
    fn a_species_that_cannot_throw_gets_no_throw_entry() {
        let app = with_items(corridor(3), &[Item::new(ROCK, 4)], &[]);
        let run = run_of(&app);
        let item = Item::new(ROCK, 4);
        assert_eq!(
            crate::item_menu::entries_for(run, item, true),
            [Entry::Place, Entry::Throw, Entry::Info]
        );
        assert_eq!(
            crate::item_menu::entries_for(run, item, false),
            [Entry::Place, Entry::Info]
        );
    }

    #[test]
    fn place_puts_the_item_on_the_floor_underfoot() {
        let at = corridor(3);
        let mut app = with_items(at, &[Item::new(APPLE, 0)], &[]);
        open_actions(&mut app);
        assert_eq!(labels(&app), ["Eat", "Place", "Throw", "Info"]);
        tap(&mut app, DsButton::Down); // Eat, then Place
        tap(&mut app, DsButton::A);
        assert!(app.item_menu().is_none());
        assert!(bag_ids(&app).is_empty());
        assert_eq!(floor_ids(&app), [(at.0, APPLE)]);
        assert_eq!(last_log(&app), "Placed the Item 82.");
        // A tile that already holds an item has no Place entry (021693DC).
        let mut app = with_items(at, &[Item::new(ROCK, 2)], &[(at, Item::new(APPLE, 0))]);
        open_actions(&mut app);
        assert_eq!(labels(&app), ["Throw", "Info"]);
    }

    #[test]
    fn throw_asks_for_a_direction_and_the_item_flies_and_lands() {
        let mut app = with_items(corridor(6), &[Item::new(ROCK, 3)], &[]);
        app.tables = Some(Tables::for_tests());
        open_actions(&mut app);
        for _ in 0..1 {
            tap(&mut app, DsButton::Down);
        }
        tap(&mut app, DsButton::A); // Throw
        assert!(matches!(app.item_menu(), Some(ItemMenu::Aim { .. })));
        // B backs out to the submenu without throwing.
        tap(&mut app, DsButton::B);
        assert!(matches!(app.item_menu(), Some(ItemMenu::Actions { .. })));
        assert_eq!(bag_ids(&app), [ROCK]);
        for _ in 0..1 {
            tap(&mut app, DsButton::Down);
        }
        tap(&mut app, DsButton::A);
        assert!(matches!(app.item_menu(), Some(ItemMenu::Aim { .. })));
        tap(&mut app, DsButton::Right);
        assert!(app.item_menu().is_none());
        assert_eq!(
            run_of(&app).bag().slots[0],
            Item::new(ROCK, 2),
            "one left the stack"
        );
        assert_eq!(floor_ids(&app).iter().filter(|f| f.1 == ROCK).count(), 1);
        assert_eq!(last_log(&app), "Threw the Item 1.");
    }

    #[test]
    fn a_throw_without_the_combat_tables_is_refused_and_keeps_the_item() {
        let mut app = with_items(corridor(6), &[Item::new(ROCK, 3)], &[]);
        open_actions(&mut app);
        for _ in 0..1 {
            tap(&mut app, DsButton::Down);
        }
        tap(&mut app, DsButton::A);
        tap(&mut app, DsButton::Right);
        assert_eq!(run_of(&app).bag().slots[0], Item::new(ROCK, 3));
        assert_eq!(last_log(&app), "Nothing happens.");
    }

    #[test]
    fn stepping_on_an_item_picks_it_up_and_says_so_and_money_goes_to_the_purse() {
        let at = corridor(3);
        let next = (at.0 + 1, at.1);
        let mut app = with_items(at, &[], &[(next, Item::new(APPLE, 0))]);
        app.tick(held(DsButton::Right));
        assert_eq!(bag_ids(&app), [APPLE]);
        assert!(floor_ids(&app).is_empty());
        assert_eq!(last_log(&app), "Picked up the Item 82.");
        let mut app = with_items(at, &[], &[(next, Item::new(POKE, 7))]);
        app.tick(held(DsButton::Right));
        assert_eq!(run_of(&app).bag().money, 7);
        assert!(bag_ids(&app).is_empty(), "money takes no bag slot");
        assert_eq!(last_log(&app), "Picked up 7 Poke.");
    }

    #[test]
    fn a_full_bag_leaves_the_item_and_the_ground_menu_swaps_it_after_a_confirm() {
        let at = corridor(3);
        let next = (at.0 + 1, at.1);
        let full: Vec<Item> = (0x10..0x10 + 20).map(|id| Item::new(id, 0)).collect();
        let mut app = with_items(at, &full, &[(next, Item::new(APPLE, 0))]);
        app.tick(held(DsButton::Right));
        assert_eq!(last_log(&app), "The bag is full.");
        assert_eq!(floor_ids(&app), [(next.0, APPLE)]);
        settle(&mut app);
        // On the item: the ground menu offers Swap and Info.
        tap(&mut app, DsButton::Select);
        assert_eq!(labels(&app), ["Swap", "Info"]);
        tap(&mut app, DsButton::A); // Swap: choose the bag item
        assert!(matches!(
            app.item_menu(),
            Some(ItemMenu::List {
                purpose: crate::item_menu::ListFor::Swap,
                ..
            })
        ));
        tap(&mut app, DsButton::A); // slot 0
        // The Yes/No opens on No: A there leaves everything alone.
        assert!(matches!(
            app.item_menu(),
            Some(ItemMenu::Confirm { yes: false, .. })
        ));
        tap(&mut app, DsButton::A);
        assert!(app.item_menu().is_none());
        assert_eq!(floor_ids(&app), [(next.0, APPLE)]);
        // Again, and answer Yes.
        tap(&mut app, DsButton::Select);
        tap(&mut app, DsButton::A);
        tap(&mut app, DsButton::A);
        tap(&mut app, DsButton::Up);
        assert!(matches!(
            app.item_menu(),
            Some(ItemMenu::Confirm { yes: true, .. })
        ));
        tap(&mut app, DsButton::A);
        assert!(app.item_menu().is_none());
        assert!(bag_ids(&app).contains(&APPLE));
        assert_eq!(floor_ids(&app), [(next.0, 0x10)]);
        assert_eq!(last_log(&app), "Swapped the Item 16 for the Item 82.");
    }

    #[test]
    fn shop_stock_offers_buy_and_buying_picks_up_stock_and_prompts_if_owed() {
        let at = corridor(3);
        let next = (at.0 + 1, at.1);
        let mut stock = Item::new(APPLE, 0);
        stock.flags |= rescue_sim::items::FLAG_SHOP;
        let mut app = with_items(at, &[], &[(next, stock)]);
        tap(&mut app, DsButton::Right);
        for _ in 0..30 {
            app.tick(ButtonState::default());
        }
        tap(&mut app, DsButton::Select);
        assert_eq!(labels(&app), ["Buy", "Info"]);
        tap(&mut app, DsButton::A);
        assert!(floor_ids(&app).is_empty(), "stock moved into bag");
        assert_eq!(bag_ids(&app), [APPLE]);
        assert!(
            last_log(&app).starts_with("Bought")
                || last_log(&app).starts_with("Picked up shop stock"),
            "{}",
            last_log(&app)
        );
    }

    #[test]
    fn team_menu_stairs_confirm_and_move_linking_work_in_app() {
        let mut app = with_team(corridor(3), &[], &[], true);
        // Start opens Team / Tactics / IQ menu.
        tap(&mut app, DsButton::Start);
        assert!(matches!(app.menu, Some(Overlay::Team(_))));
        let (rows, cursor) = app.menu_display();
        assert_eq!(rows.len(), 2);
        assert_eq!(cursor, Some(0));
        tap(&mut app, DsButton::B);
        assert!(app.menu.is_none());

        // Move menu + Select toggles move link on slot 2 when slots 1 & 2 hold moves.
        if let Some(game) = app.game.take() {
            let mut snap = game.snapshot();
            let resume = game.resume();
            let d_snap = snap.dungeon.as_mut().unwrap();
            d_snap.team[0].info.moves[0].flags = MoveSlot::HOLDS_MOVE;
            d_snap.team[0].info.moves[1].flags = MoveSlot::HOLDS_MOVE;
            app.game = Some(GameState::restore_with(&snap, &resume).unwrap());
        }
        tap(&mut app, DsButton::X);
        tap(&mut app, DsButton::Down);
        tap(&mut app, DsButton::Select);
        assert_eq!(last_log(&app), "Linked move slot 2.");
        assert!(app.menu_display().0[1].starts_with("L "));
        tap(&mut app, DsButton::B);

        // Select on empty stairs tile opens StairsConfirm Yes/No prompt.
        let tile = stairs_tile(&app);
        place_leader(&mut app, tile);
        if let Some(game) = app.game.take() {
            let mut snap = game.snapshot();
            let resume = game.resume();
            snap.dungeon.as_mut().unwrap().stairs_pending = true;
            app.game = Some(GameState::restore_with(&snap, &resume).unwrap());
        }
        tap(&mut app, DsButton::Select);
        assert!(matches!(app.menu, Some(Overlay::StairsConfirm(_))));
        tap(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
    }

    #[test]
    fn the_item_menu_holds_the_floor_while_open() {
        let at = corridor(3);
        let mut app = with_items(at, &[Item::new(ROCK, 2)], &[]);
        tap(&mut app, DsButton::Y);
        // Moves do nothing while the list is up.
        app.tick(held(DsButton::Right));
        app.tick(ButtonState::default());
        assert_eq!(leader(&app), Some(at));
        assert!(app.item_menu().is_some());
    }

    rescue_tests::rom_test! {
        /// The ROM's items (#555): the tables hold the floor's picker rows and the categories, the
        /// floor icons draw for Poké and an ordinary item, and a floor item is drawn on screen.
        fn floor_items_and_money_are_drawn_from_the_rom(rom) {
            let bytes = rom.read();
            let data = FloorData::from_rom(&bytes, dungeon::DEFAULT_DUNGEON, dungeon::DEFAULT_FLOOR, dungeon::DEFAULT_SPECIES)
                .expect("the first floor loads");
            let tables = data.item_tables();
            assert_eq!(tables.rows.len(), 4);
            assert_eq!(tables.rows[0].categories.len(), 12);
            assert!(tables.rows[0].items.len() >= 240);
            assert_eq!(tables.category(POKE), 6);
            assert!(!data.item_art().name(0x37).is_empty(), "items are named");
            for id in [POKE, APPLE, 0x37] {
                let image = data.item_image(id).expect("the icon draws");
                assert!(image.pixels.iter().any(Option::is_some), "item {id:#x} has pixels");
            }
            // A floor item next to the leader shows on the frame.
            let at = corridor(3);
            let mut app = App::new(&ready(), Some(bytes), RUN, true);
            let game = app.game.take().expect("a run is up");
            let mut snap = game.snapshot();
            let resume = game.resume();
            snap.dungeon.as_mut().expect("a floor").team[0].pos = at;
            app.game = Some(GameState::restore_with(&snap, &resume).expect("restores"));
            app.show_floor();
            let blank = app.dungeon().expect("a view").frame.clone();
            let mut with_item = resume.clone();
            with_item.dungeon.as_mut().expect("a floor").floor_items =
                vec![Some(FloorItem { pos: (at.0 + 1, at.1), item: Item::new(POKE, 3) })];
            app.game = Some(GameState::restore_with(&snap, &with_item).expect("restores"));
            app.show_floor();
            assert_ne!(app.dungeon().expect("a view").frame, blank, "the item changes the frame");
        }
    }

    #[test]
    fn opens_on_the_dungeon_when_asked() {
        let app = App::new(&ready(), None, RUN, true);
        assert_eq!(app.scene, Scene::Dungeon);
        assert!(app.dungeon().is_some(), "the floor is built at start");
        let refused = App::new(&RomCheck::NotConfigured, None, RUN, true);
        assert_eq!(refused.scene, Scene::Refused);
    }

    #[test]
    fn boot_to_the_dungeon_headless_and_b_does_not_leave_it() {
        let mut app = App::new(&ready(), None, RUN, false);
        assert_eq!(app.scene, Scene::Splash { ticks: 0 });
        for _ in 0..crate::scene::SPLASH_TICKS {
            app.tick(ButtonState::default());
        }
        assert_eq!(app.scene, Scene::Title);
        tap(&mut app, DsButton::Start);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        choose(&mut app, DsButton::Down);
        assert_eq!(app.scene, Scene::Menu { cursor: 1 });
        choose(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::AdventureLog);
        tap(&mut app, DsButton::B);
        assert_eq!(app.scene, Scene::Menu { cursor: 1 });
        choose(&mut app, DsButton::Up);
        choose(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::Quiz);
        // Complete 8 quiz questions + gender + reveal + partner + 2 naming + 4 tutorial dialogue lines.
        for _ in 0..17 {
            tap(&mut app, DsButton::A);
        }
        assert_eq!(app.scene, Scene::Dungeon);
        assert!(app.dungeon().is_some(), "entering builds the floor");
        assert_eq!(
            app.game.as_ref().unwrap().dungeon().unwrap().team().len(),
            2,
            "hero and partner spawn in Tiny Woods"
        );
        // B is run, not back: the dungeon stays up until the stairs clear it.
        tap(&mut app, DsButton::B);
        assert_eq!(app.scene, Scene::Dungeon);
    }

    #[test]
    fn the_menu_fades_in_and_ignores_input_until_it_is_up() {
        let mut app = App::new(&ready(), None, RUN, false);
        app.scene = Scene::Title;
        tap(&mut app, DsButton::Start);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        for _ in 0..crate::title::FADE_FRAMES / 2 {
            app.tick(held(DsButton::Down));
            app.tick(ButtonState::default());
        }
        assert_eq!(
            app.scene,
            Scene::Menu { cursor: 0 },
            "the fade in reads no input"
        );
        tap(&mut app, DsButton::Down);
        assert_eq!(app.scene, Scene::Menu { cursor: 1 });
    }

    #[test]
    fn a_choice_leaves_after_a_32_frame_fade_out() {
        let mut app = App::new(&ready(), None, RUN, false);
        app.scene = Scene::Title;
        tap(&mut app, DsButton::Start);
        fade(&mut app);
        app.tick(ButtonState::default());
        app.tick(held(DsButton::Start));
        assert_eq!(app.scene, Scene::Menu { cursor: 0 }, "the fade out starts");
        app.tick(held(DsButton::Down));
        for _ in 0..crate::title::FADE_FRAMES - 3 {
            app.tick(ButtonState::default());
            assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        }
        app.tick(ButtonState::default());
        app.tick(ButtonState::default());
        assert_eq!(app.scene, Scene::Quiz);
    }

    #[test]
    fn each_visit_to_the_menu_draws_a_backdrop_from_the_global_generator() {
        let mut app = App::new(&ready(), None, RUN, false);
        let mut rng = GlobalRng::from_state(RUN.seed);
        app.scene = Scene::Title;
        tap(&mut app, DsButton::Start);
        assert_eq!(app.backdrop, title::backdrop_from(rng.next_u32()));
        choose(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::Quiz);
        app.campaign = None;
        app.back_to_menu();
        app.tick(ButtonState::default());
        assert_eq!(app.backdrop, title::backdrop_from(rng.next_u32()));
        assert!(app.backdrop < title::BACKDROPS);
    }

    #[test]
    fn a_held_button_counts_once() {
        let mut app = App::new(&ready(), None, RUN, false);
        app.tick(held(DsButton::Start));
        assert_eq!(app.scene, Scene::Title);
        // Still held: must not also fire the title's press on the next tick.
        app.tick(held(DsButton::Start));
        assert_eq!(app.scene, Scene::Title);
    }

    #[test]
    fn refused_rom_quits_on_press() {
        let mut app = App::new(&RomCheck::NotConfigured, None, RUN, false);
        assert_eq!(app.scene, Scene::Refused);
        assert_eq!(app.tick(ButtonState::default()), Flow::Continue);
        assert_eq!(app.tick(held(DsButton::A)), Flow::Quit);
    }

    #[test]
    fn a_move_walks_a_tile_and_inputs_wait_for_the_walk() {
        let mut app = App::new(&ready(), None, RUN, true);
        // Two ordinary tiles side by side: the terrain class is 1 and no wall is set.
        let map = app
            .game
            .as_ref()
            .and_then(|g| g.dungeon())
            .expect("a floor")
            .floor()
            .clone();
        let ground = |x: usize, y: usize| {
            map.tile(x as i32, y as i32)
                .is_some_and(|t| (t.terrain & 0x13) == 1)
        };
        let start = (0..HEIGHT)
            .flat_map(|y| (0..WIDTH - 1).map(move |x| (x, y)))
            .find(|&(x, y)| ground(x, y) && ground(x + 1, y))
            .map(|(x, y)| (x as i16, y as i16))
            .expect("two ground tiles side by side");
        place_leader(&mut app, start);

        app.tick(held(DsButton::Right));
        let ahead = (start.0 + 1, start.1);
        assert_eq!(leader(&app), Some(ahead), "the sim is on the new tile");
        let walk = app.walk.expect("the move starts a walk");
        assert_eq!(
            walk.pose(),
            ((i32::from(start.0), i32::from(start.1)), (0, 0))
        );
        for frame in 1..24 {
            app.tick(held(DsButton::Right));
            assert_eq!(
                leader(&app),
                Some(ahead),
                "no input is read during the walk, frame {frame}"
            );
        }
    }

    #[test]
    fn the_stairs_clear_a_dungeon_with_no_next_floor() {
        // The placeholder has no floor records, so its stairs clear the dungeon.
        let mut app = App::new(&ready(), None, RUN, true);
        let tile = stairs_tile(&app);
        place_leader(&mut app, tile);
        app.tick(buttons(&[DsButton::A, DsButton::B]));
        assert_eq!(
            app.scene,
            Scene::Dungeon,
            "standing on the stairs waits for the next input"
        );
        app.tick(buttons(&[DsButton::A, DsButton::B]));
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        assert!(app.dungeon().is_none(), "the dungeon is dropped");
    }

    #[test]
    fn a_held_move_onto_the_stairs_takes_them_after_the_walk() {
        // The placeholder has no floor records, so its stairs clear the dungeon.
        let mut app = App::new(&ready(), None, RUN, true);
        walk_onto_the_stairs(&mut app);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        assert!(app.dungeon().is_none(), "the dungeon is dropped");
    }

    #[test]
    fn a_natural_spawn_can_start_asleep_in_the_game_path() {
        let (mut map, tile) = dungeon::first_floor(dungeon::SEED, None).expect("the floor builds");
        // No spawn marks: the floor starts with no wild monsters, so the 10-monster cap leaves
        // room for the natural spawns.
        for (x, y) in rescue_sim::floor::enemy_spawn_spots(&map) {
            if let Some(t) = map.tile_mut(i32::from(x), i32::from(y)) {
                t.spawn_or_visibility = 0;
            }
        }
        let wild = [MonsterSpawn {
            species: 7,
            level: 4,
            weights: [10_000, 0],
        }];
        // Species 7 has a sleep chance of 100: every roll passes.
        let sleep = [0, 0, 0, 0, 0, 0, 0, 100];
        // Floor records for numbers 0 and 1 (index 0 is the placeholder), enemy density 4.
        let floors: Vec<FloorRecord> = (0..2u8)
            .map(|_| {
                let mut r = [0; FLOOR_PROPERTIES];
                r[0x06] = 4;
                r
            })
            .collect();
        let asleep_after_waiting = |sleep: &[u8]| {
            let team = vec![leader_monster(tile, 0)];
            let mut game = start_run(1, (map.clone(), team, 2), (&wild, sleep), floors.clone())
                .expect("the team fits");
            assert_eq!(game.floors_entered(), 1);
            let initial = game.dungeon().map_or(0, |d| d.wild().len());
            for _ in 0..200 {
                game.step(Command::Wait);
                if let Some(m) = game.dungeon().and_then(|d| d.wild().get(initial)) {
                    return Some(m.info.is_asleep());
                }
            }
            None
        };
        assert_eq!(asleep_after_waiting(&sleep), Some(true));
        assert_eq!(asleep_after_waiting(&[]), Some(false));
    }

    #[test]
    fn the_sim_floors_start_at_the_start_floor() {
        let records: Vec<FloorRecord> = (0..4u8).map(|i| [i; FLOOR_PROPERTIES]).collect();
        assert_eq!(sim_floors(&records, 1), records);
        assert_eq!(
            sim_floors(&records, 2),
            vec![records[0], records[2], records[3]]
        );
        assert!(sim_floors(&[], 1).is_empty());
    }

    rescue_tests::rom_test! {
        /// The stairs of floor 1 from the ROM take the leader to floor 2: the sim builds the next
        /// floor, and the ROM's floor and view follow (#347 P3).
        fn the_stairs_take_the_rom_floor_to_the_next(rom) {
            let mut app = App::new(&ready(), Some(rom.read()), RUN, true);
            walk_onto_the_stairs(&mut app);
            assert_eq!(app.scene, Scene::Dungeon);
            assert!(app.walk.is_none(), "the walk has ended");
            assert_eq!(app.floor, 2, "the view is on floor 2");
            assert_eq!(app.game.as_ref().map(|g| g.floors_entered()), Some(2));
            assert!(app.dungeon().is_some(), "the floor view is rebuilt");
        }
    }

    #[test]
    fn attack_with_no_target_changes_nothing_and_the_menu_opens_and_closes() {
        let mut app = App::new(&ready(), None, RUN, true);
        // No ROM: no tables, so an attack is not modelled; nothing is logged.
        app.tick(held(DsButton::A));
        assert!(app.log().is_empty());
        app.tick(ButtonState::default());
        tap(&mut app, DsButton::X);
        assert_eq!(app.menu(), Some(0));
        tap(&mut app, DsButton::Down);
        assert_eq!(app.menu(), Some(1));
        tap(&mut app, DsButton::B);
        assert_eq!(app.menu(), None);
    }

    #[test]
    fn an_attack_logs_hits_and_defeats_and_keeps_four_lines() {
        use crate::combat::attack_messages;
        let mut app = App::new(&ready(), None, RUN, true);
        let mut a = leader_monster((1, 1), 5);
        let mut b = a.clone();
        a.info.hp = 20;
        b.info.hp = 12;
        app.show_attack(Direction::Right, &[a.clone()], &[b.clone()]);
        assert_eq!(app.log(), attack_messages(&[a.clone()], &[b]).as_slice());
        app.show_attack(Direction::Right, &[a.clone()], &[]);
        assert_eq!(
            app.log().last().map(String::as_str),
            Some("Monster 5 was defeated!")
        );
        app.show_attack(Direction::Right, &[a.clone()], &[a.clone()]);
        assert_eq!(
            app.log().last().map(String::as_str),
            Some("The attack missed.")
        );
        for _ in 0..5 {
            app.show_attack(Direction::Left, &[], &[]);
        }
        assert_eq!(app.log().len(), 4);
    }

    /// A fresh path for a save file, in the temp dir.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rescue-game-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("suspend.sav")
    }

    fn saving_app(path: &Path) -> App {
        App::new(&ready(), None, RUN, true).with_save_path(Some(path.to_path_buf()))
    }

    /// Taps `button`, then waits out any walk.
    fn step(app: &mut App, button: DsButton) {
        tap(app, button);
        for _ in 0..TILE_FRAMES * 2 {
            app.tick(ButtonState::default());
        }
    }

    const MOVES: [DsButton; 4] = [
        DsButton::Right,
        DsButton::Down,
        DsButton::Left,
        DsButton::Down,
    ];

    /// Opens the move menu and picks its last row, Suspend.
    fn suspend_from_menu(app: &mut App) {
        tap(app, DsButton::X);
        assert!(app.menu().is_some());
        tap(app, DsButton::Up);
        assert_eq!(app.menu(), Some(crate::input::MENU_SLOTS));
        tap(app, DsButton::A);
    }

    fn continue_from_title(app: &mut App) {
        tap(app, DsButton::Start);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        choose(app, DsButton::A);
    }

    #[test]
    fn suspend_then_continue_resumes_the_run_and_matches_one_that_never_stopped() {
        let path = scratch("resume");
        let mut app = saving_app(&path);
        let mut control = App::new(&ready(), None, RUN, true);
        for b in MOVES {
            step(&mut app, b);
            step(&mut control, b);
        }
        let before = app.game.clone();
        assert!(before.is_some());
        suspend_from_menu(&mut app);
        assert_eq!(app.scene, Scene::Title);
        assert!(app.game.is_none(), "suspend drops the run");
        assert!(path.is_file());
        assert_eq!(
            app.menu_items(),
            MenuItem::list(true).len(),
            "the save menu is offered"
        );

        continue_from_title(&mut app);
        assert_eq!(app.scene, Scene::Dungeon);
        assert!(app.dungeon().is_some());
        assert_eq!(app.game, before, "the run is as it was");
        assert_eq!(app.game, control.game);
        for b in MOVES.into_iter().rev() {
            step(&mut app, b);
            step(&mut control, b);
            assert_eq!(app.game, control.game, "the next steps match");
        }
        let _ = std::fs::remove_dir_all(path.parent().expect("a dir"));
    }

    #[test]
    fn a_fresh_boot_has_no_continue_and_a_new_app_sees_an_existing_save() {
        let path = scratch("exists");
        let mut app = saving_app(&path);
        assert_eq!(app.menu_items(), MenuItem::list(false).len());
        suspend_from_menu(&mut app);
        let again = App::new(&ready(), None, RUN, false).with_save_path(Some(path.clone()));
        assert_eq!(again.menu_items(), MenuItem::list(true).len());
        let _ = std::fs::remove_dir_all(path.parent().expect("a dir"));
    }

    /// An app on the save menu: a run was suspended, then the title was passed.
    fn save_menu(name: &str) -> (App, PathBuf) {
        let path = scratch(name);
        let mut app = saving_app(&path);
        suspend_from_menu(&mut app);
        assert_eq!(app.scene, Scene::Title);
        tap(&mut app, DsButton::Start);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        fade(&mut app);
        (app, path)
    }

    #[test]
    fn delete_save_data_confirms_then_shows_the_fresh_boot_menu() {
        let (mut app, path) = save_menu("delete-yes");
        tap(&mut app, DsButton::Down);
        choose(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::ConfirmDelete { yes: false });
        assert!(path.is_file(), "nothing is deleted before the answer");
        tap(&mut app, DsButton::Down);
        assert_eq!(app.scene, Scene::ConfirmDelete { yes: true });
        assert!(path.is_file());
        tap(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        assert!(!path.exists(), "the save is gone");
        assert_eq!(
            app.menu_items(),
            MenuItem::list(false).len(),
            "the fresh-boot menu"
        );
        fade(&mut app);
        choose(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::Quiz, "row 0 is New Game again");
        let _ = std::fs::remove_dir_all(path.parent().expect("a dir"));
    }

    #[test]
    fn declining_the_deletion_keeps_the_save_and_the_menu() {
        for answer in [DsButton::A, DsButton::B] {
            let (mut app, path) = save_menu("delete-no");
            tap(&mut app, DsButton::Down);
            choose(&mut app, DsButton::A);
            assert_eq!(app.scene, Scene::ConfirmDelete { yes: false });
            tap(&mut app, answer);
            assert_eq!(app.scene, Scene::Menu { cursor: 1 });
            assert!(path.is_file());
            assert_eq!(app.menu_items(), MenuItem::list(true).len());
            let _ = std::fs::remove_dir_all(path.parent().expect("a dir"));
        }
    }

    #[test]
    fn the_ds_entries_say_they_are_not_available_and_return() {
        let (mut app, path) = save_menu("ds-entries");
        for row in 3..6 {
            tap(&mut app, DsButton::Down);
            if row == 3 {
                tap(&mut app, DsButton::Down);
                tap(&mut app, DsButton::Down);
            }
            assert_eq!(app.scene, Scene::Menu { cursor: row });
            choose(&mut app, DsButton::A);
            assert_eq!(app.scene, Scene::Unavailable { cursor: row });
            fade(&mut app);
            tap(&mut app, DsButton::B);
            assert_eq!(app.scene, Scene::Menu { cursor: row });
            fade(&mut app);
        }
        assert!(path.is_file(), "nothing was changed");
        let _ = std::fs::remove_dir_all(path.parent().expect("a dir"));
    }

    #[test]
    fn the_adventure_log_reads_the_save_or_says_there_is_none() {
        let (mut app, path) = save_menu("log-save");
        tap(&mut app, DsButton::Down);
        tap(&mut app, DsButton::Down);
        choose(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::AdventureLog);
        let lines = app.adventure_log.clone().expect("the log is read");
        assert!(lines.iter().any(|l| l.starts_with("Floors entered: ")));
        tap(&mut app, DsButton::B);
        assert_eq!(app.scene, Scene::Menu { cursor: 2 });
        assert!(app.adventure_log.is_none());
        let _ = std::fs::remove_dir_all(path.parent().expect("a dir"));

        let mut fresh = App::new(&ready(), None, RUN, false);
        fresh.scene = Scene::Title;
        tap(&mut fresh, DsButton::Start);
        fade(&mut fresh);
        tap(&mut fresh, DsButton::Down);
        choose(&mut fresh, DsButton::A);
        assert_eq!(fresh.scene, Scene::AdventureLog);
        let lines = fresh.adventure_log.clone().expect("the log");
        assert!(lines.iter().any(|l| l.contains("No adventure")));
    }

    #[test]
    fn a_corrupted_save_is_reported_and_not_loaded() {
        let path = scratch("corrupt");
        let mut app = saving_app(&path);
        suspend_from_menu(&mut app);
        let good = std::fs::read(&path).expect("the save");
        let mut flipped = good.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0x40;
        let bad_files = [
            flipped,
            good[..good.len() / 2].to_vec(),
            Vec::new(),
            b"RSAV".to_vec(),
        ];
        for bad in bad_files {
            std::fs::write(&path, bad).expect("write");
            let mut app = saving_app(&path);
            app.scene = Scene::Title;
            continue_from_title(&mut app);
            assert_eq!(app.scene, Scene::Menu { cursor: 0 }, "the menu stays up");
            assert!(app.game.is_none(), "nothing is loaded");
            assert!(app.notice().is_some(), "the refusal is reported");
        }
        // A missing file is refused too, with no crash.
        std::fs::remove_file(&path).expect("remove");
        let mut app = saving_app(&path);
        app.has_save = true;
        app.scene = Scene::Title;
        continue_from_title(&mut app);
        assert!(app.game.is_none() && app.notice().is_some());
        let _ = std::fs::remove_dir_all(path.parent().expect("a dir"));
    }

    #[test]
    fn suspend_with_nowhere_to_save_keeps_the_run() {
        let mut app = App::new(&ready(), None, RUN, true);
        suspend_from_menu(&mut app);
        assert_eq!(app.scene, Scene::Dungeon);
        assert!(app.game.is_some());
        assert!(app.notice().is_some());
    }

    #[test]
    fn campaign_quiz_ground_and_dungeon_clear_loop() {
        let mut app = App::new(&ready(), None, RUN, false);
        app.start_campaign();
        assert_eq!(app.scene, Scene::Quiz);
        assert!(app.campaign_frame(Screen::Top).is_some());
        assert!(app.campaign_frame(Screen::Bottom).is_some());

        // Complete 8 quiz questions + gender + reveal + partner + 2 naming (13 A) and 4 tutorial lines (4 A).
        for _ in 0..17 {
            tap(&mut app, DsButton::A);
        }
        assert_eq!(app.scene, Scene::Dungeon);
        assert!(app.game.is_some());
        assert_eq!(
            app.game.as_ref().unwrap().dungeon().unwrap().team().len(),
            2
        );

        // Clearing Tiny Woods (Ch 0) advances to Chapter 1 in Ground mode (TeamBase).
        walk_onto_the_stairs(&mut app);
        assert_eq!(app.scene, Scene::Ground);
        assert_eq!(app.campaign.as_ref().unwrap().chapter, 1);
        assert_eq!(
            app.campaign.as_ref().unwrap().ground.map,
            crate::campaign::GroundMap::TeamBase
        );
        // Dismiss Butterfree/Partner celebration lines.
        while app.campaign.as_ref().unwrap().script.is_some() {
            tap(&mut app, DsButton::A);
        }

        // Exit TeamBase -> BaseOutside, talk to Dungeon Trail, confirm entry -> Scene::Dungeon.
        {
            let camp = app.campaign.as_mut().unwrap();
            camp.ground.player_x = 128;
            camp.ground.player_y = 160;
        }
        app.tick(ButtonState::default());
        assert_eq!(
            app.campaign.as_ref().unwrap().ground.map,
            crate::campaign::GroundMap::BaseOutside
        );
        {
            let camp = app.campaign.as_mut().unwrap();
            camp.ground.player_x = 204;
            camp.ground.player_y = 96;
        }
        tap(&mut app, DsButton::A); // Talk to AdventureExit -> prompt
        tap(&mut app, DsButton::A); // Confirm -> enters Chapter 1 dungeon (Thunderwave Cave)
        assert_eq!(app.scene, Scene::Dungeon);
        assert!(app.game.is_some());

        // Clearing Thunderwave Cave advances to chapter 2 in Ground mode.
        walk_onto_the_stairs(&mut app);
        assert_eq!(app.scene, Scene::Ground);
        assert_eq!(app.campaign.as_ref().unwrap().chapter, 2);
    }

    #[test]
    fn dev_menu_quick_dungeon_and_ground_hub_skip_quiz() {
        let mut app = App::new(&ready(), None, RUN, false);
        app.scene = Scene::DevMenu { cursor: 0 };
        tap(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::Dungeon);
        assert!(app.campaign.is_none());
        assert!(app.game.is_some());

        app.leave_dungeon();
        app.scene = Scene::DevMenu { cursor: 1 };
        tap(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::Ground);
        assert!(app.campaign.is_some());
        assert!(app.campaign.as_ref().unwrap().quiz.is_none());
    }

    #[test]
    fn select_opens_options_from_menu_cancel_and_save() {
        let mut app = App::new(&RomCheck::NotConfigured, None, RUN, false);
        app.scene = Scene::Menu { cursor: 0 };

        tap(&mut app, DsButton::Select);
        assert_eq!(app.scene, Scene::Options);

        tap(&mut app, DsButton::Right);
        tap(&mut app, DsButton::B);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        assert!(app.take_config_change().is_none());

        for _ in 0..title::FADE_FRAMES {
            app.tick(ButtonState::default());
        }
        tap(&mut app, DsButton::Select);
        assert_eq!(app.scene, Scene::Options);
        tap(&mut app, DsButton::Right);
        for _ in 0..8 {
            tap(&mut app, DsButton::Down);
        }
        tap(&mut app, DsButton::A);
        assert_eq!(app.scene, Scene::Menu { cursor: 0 });
        let changed = app.take_config_change().expect("save should emit config");
        assert_eq!(
            changed.window.arrangement,
            Some(rescue_render::screens::Arrangement::SideBySide)
        );
    }

    #[test]
    fn campaign_dungeon_entry_enforces_bag_gate_and_copies_team_moves() {
        let mut app = App::new(&ready(), None, RUN, false);
        app.start_campaign();
        for _ in 0..17 {
            tap(&mut app, DsButton::A);
        }
        assert_eq!(app.scene, Scene::Dungeon);
        let game = app.game.as_ref().expect("dungeon game started");
        let dun = game.dungeon().expect("floor");
        assert!(!dun.item_tables().has_inventory);
        assert_ne!(dun.team()[0].info.moves[0].flags & MoveSlot::HOLDS_MOVE, 0);
        assert_ne!(dun.team()[0].info.moves[1].flags & MoveSlot::HOLDS_MOVE, 0);

        tap(&mut app, DsButton::Y);
        assert!(app.item_menu().is_none());
        assert!(app.log().iter().any(|l| l.contains("Toolbox")));

        app.back_after_clear();
        while app.campaign.as_ref().is_some_and(|c| c.script.is_some()) {
            tap(&mut app, DsButton::A);
        }
        assert!(app.campaign.as_ref().expect("campaign").story.bag_enabled());

        app.enter_dungeon();
        let game2 = app.game.as_ref().expect("second dungeon started");
        assert!(game2.dungeon().expect("floor").item_tables().has_inventory);
    }

    #[test]
    fn retail_dungeon_text_boss_floor_roster_persistence_and_main_menu_work() {
        use rescue_data::moves::Move;
        use rescue_data::species::Species;

        let mut app = App::new(&ready(), None, RUN, false);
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
        app.game_data.species.resize(17, blank_sp.clone());
        app.game_data.species[16] = Species {
            id: 16,
            name: String::from("Pidgey"),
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
        app.game_data.moves.resize(160, blank_mv.clone());
        app.game_data.moves[0x09A] = Move {
            id: 0x09A,
            name: String::from("Tackle"),
            base_pp: 35,
            ..blank_mv
        };

        // Start a campaign in Ground Hub, set up boss floor (Mt. Steel 9F: dungeon 2, floor 9).
        app.campaign =
            Some(CampaignState::new_ground_hub(RUN.seed).with_game_data(app.game_data.clone()));
        app.config.dungeon = 2;
        app.config.floor = 9;
        app.campaign_dungeon_id = 2;
        app.scene = Scene::Dungeon;
        app.enter_dungeon();

        // Boss floor logs pre-boss dialogue and requests boss BGM.
        assert!(app.is_boss_floor());
        assert!(app.log().iter().any(|l| l.contains("Skarmory")));

        // 6-item main dungeon menu opens on L and lists all 6 entries.
        tap(&mut app, DsButton::L);
        let (rows, cursor) = app.menu_display();
        assert_eq!(
            rows,
            vec!["Moves", "Items", "Team", "Others", "Ground", "Quicksave"]
        );
        assert_eq!(cursor, Some(0));

        // Open Moves from main menu -> displays real move name from wazapara.
        tap(&mut app, DsButton::A);
        let (move_rows, _) = app.menu_display();
        assert!(move_rows[0].contains("Tackle"));
        tap(&mut app, DsButton::B); // close Moves

        // Open Main -> Others -> back.
        tap(&mut app, DsButton::L);
        for _ in 0..3 {
            tap(&mut app, DsButton::Down);
        }
        tap(&mut app, DsButton::A);
        let (other_rows, _) = app.menu_display();
        assert_eq!(
            other_rows,
            vec!["Message Log", "Mission Objectives", "Options", "Give Up"]
        );
        tap(&mut app, DsButton::B);
        tap(&mut app, DsButton::B);

        // Retail combat message uses GameData species_name("Pidgey").
        let before = vec![crate::app::leader_monster((2, 2), 16)];
        let lines =
            combat::attack_messages_named(&before, &[], &|sp| app.game_data.species_name(sp));
        assert_eq!(lines, vec!["Pidgey was defeated!"]);

        // Team roster persistence round-trip: modify leader IQ/EXP in dungeon and clear.
        if let Some(game) = app.game.as_mut() {
            let mut snap = game.snapshot();
            if let Some(d) = snap.dungeon.as_mut() {
                d.team[0].info.iq = 42;
                d.team[0].info.exp = 1234;
            }
            let prog = game.progression().clone();
            let story = game.story().clone();
            *game = GameState::restore(&snap)
                .expect("restore snapshot")
                .with_progression(prog)
                .with_story(story);
        }
        app.back_after_clear();
        let camp = app.campaign.as_ref().expect("campaign");
        assert_eq!(camp.prog.roster[0].iq, 42);
        assert_eq!(camp.prog.roster[0].exp, 1234);
        assert!(
            camp.notice
                .as_deref()
                .is_some_and(|n| n.contains("Skarmory"))
        );
    }
}
