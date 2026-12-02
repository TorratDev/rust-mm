//! Ground mode & cutscene scene (`apps/game`): drives `ScriptVm`, `GroundWorld`,
//! and renders ground maps, actors, portraits, dialogue boxes, choice menus, and fades.

use std::collections::BTreeMap;

use rescue_formats::archive::Archive;
use rescue_formats::gfx::Rgba;
use rescue_formats::graphics::Palette;
use rescue_formats::ground::{self, Bma, Bpc, Bpl};
use rescue_formats::script::ScriptCommand;
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;
use rescue_platform::{ButtonState, DsButton};
use rescue_render::bg::{self, BgLayer, Frame};
use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};
use rescue_sim::missions::rank_name;
use rescue_sim::rng::GlobalRng;
use rescue_sim::script::ground::{
    ANIM_IDLE, Aabb, CELL_COUNTER, CELL_WALL, FLAG_BUMP_SCRIPT, FLAG_COLLIDE_EVENTS,
    FLAG_COLLIDE_LIVES, FLAG_COLLIDE_OBJECTS, FLAG_COLLIDE_WALL, FLAG_PLAYER_CONTROLLED,
    FLAG_STEP_ON, FLAG_TALK_TARGET, FLAG_TURN_ON_TALK, GroundAction, GroundEvent, GroundInput,
    GroundLife, GroundObject, GroundWorld, SUBPIXEL_SHIFT,
};
use rescue_sim::script::vars::{ComputedVars, LOCAL_VAR_BASE, VAR_GROUND_MAP, VAR_SCENARIO_MAIN};
use rescue_sim::script::vm::{
    ContextKind, ScriptEvent, ScriptId, ScriptLibrary, ScriptProgram, ScriptVm,
};
use rescue_sim::story::StoryState;

pub const JOB_BOARD_OBJECT_ID: i16 = 900;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroundFlow {
    Continue,
    OpenJobBoard,
    EnterDungeon(u8),
}

/// Combined cutscene + free-movement ground scene state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroundScene {
    pub vm: ScriptVm,
    pub lib: ScriptLibrary,
    pub world: GroundWorld,
    pub story: StoryState,
    pub computed: ComputedVars,
    pub rng: GlobalRng,
    pub map_layer: Option<BgLayer>,
    pub map_palettes: Vec<Palette>,
    pub in_cutscene: bool,
    pub pending_dungeon: Option<u8>,
}

impl GroundScene {
    /// Creates an empty ground scene with a 64×48-cell world and player actor.
    #[must_use]
    pub fn new(seed: u32) -> Self {
        let mut world = GroundWorld::new(64, 48);
        let limit = Aabb::from_px(0, 0, 512, 384);
        world.lives.push(GroundLife {
            id: 1,
            species: 25,
            flags: FLAG_COLLIDE_WALL
                | FLAG_COLLIDE_LIVES
                | FLAG_COLLIDE_OBJECTS
                | FLAG_COLLIDE_EVENTS
                | FLAG_PLAYER_CONTROLLED,
            rect: Aabb::from_px(240, 200, 256, 216),
            facing: 0,
            anim_id: ANIM_IDLE,
            last_event: -1,
            map_limit: limit,
            script: None,
        });
        world.update_camera(0);

        Self {
            vm: ScriptVm::new(),
            lib: ScriptLibrary::new(),
            world,
            story: StoryState::new_game(),
            computed: ComputedVars::default(),
            rng: GlobalRng::from_state(seed),
            map_layer: None,
            map_palettes: Vec::new(),
            in_cutscene: false,
            pending_dungeon: None,
        }
    }

    /// Builds a playable vertical-slice ground scene (opening cutscene -> Team Base / Town
    /// with an NPC across a counter, the Pelipper Job Board object, and a dungeon exit).
    #[must_use]
    pub fn with_opening_slice(seed: u32) -> Self {
        let mut scene = Self::new(seed);
        scene.in_cutscene = true;

        // Add perimeter walls, a counter in front of the Partner NPC, and interactive actors.
        for x in 0..64 {
            scene.world.grid.set_cell(x, 0, CELL_WALL);
            scene.world.grid.set_cell(x, 47, CELL_WALL);
        }
        for y in 0..48 {
            scene.world.grid.set_cell(0, y, CELL_WALL);
            scene.world.grid.set_cell(63, y, CELL_WALL);
        }
        // Counter cells at y=22, x=30..=32.
        for cx in 30..=32 {
            scene.world.grid.set_cell(cx, 22, CELL_COUNTER);
        }

        let partner_talk = ScriptId::Loader(100);
        let exit_script = ScriptId::Loader(101);
        let board_script = ScriptId::Loader(102);

        scene.world.lives.push(GroundLife {
            id: 2,
            species: 4,
            flags: FLAG_COLLIDE_LIVES | FLAG_TALK_TARGET | FLAG_TURN_ON_TALK,
            rect: Aabb::from_px(240, 160, 256, 176),
            facing: 0,
            anim_id: ANIM_IDLE,
            last_event: -1,
            map_limit: Aabb::from_px(0, 0, 512, 384),
            script: Some(partner_talk),
        });
        scene.world.objects.push(GroundObject {
            id: JOB_BOARD_OBJECT_ID,
            flags: FLAG_TALK_TARGET,
            rect: Aabb::from_px(280, 192, 296, 208),
            facing: 0,
            script: Some(board_script),
            label: "Pelipper Board".to_string(),
        });
        scene.world.events.push(GroundEvent {
            id: 0,
            flags: FLAG_STEP_ON | FLAG_BUMP_SCRIPT,
            rect: Aabb::from_px(232, 360, 264, 376),
            script: Some(exit_script),
        });

        let cmd = |opcode: u8, arg: u8, param: i16, a: i32, b: i32| ScriptCommand {
            opcode,
            arg,
            param,
            a,
            b,
            words: [0; 3],
        };

        // Loader(0): opening cutscene (fade in, portrait, narration, partner move, choice, dungeon entry).
        let mut s0_str = BTreeMap::new();
        s0_str.insert(2, "You awaken in a strange world of Pokemon...".to_string());
        s0_str.insert(
            4,
            "Hey! Are you alright? Let's form a rescue team!".to_string(),
        );
        s0_str.insert(5, "Ready to enter Tiny Woods?".to_string());
        s0_str.insert(6, "Yes, let's go!".to_string());
        s0_str.insert(7, "Hold on a moment.".to_string());
        scene.lib.insert(
            ScriptId::Loader(0),
            ScriptProgram::with_strings(
                vec![
                    cmd(0x08, 0, 0, 9, 0),                        // GROUND_MAP = 9
                    cmd(0x42, 0, 4, 0, 0),                        // fade in
                    cmd(0x37, 0, -1, 0, 0),                       // narration
                    cmd(0x2E, 0, 0, 1, 0),                        // portrait slot 0
                    cmd(0x32, 0, 0, 0, 0),                        // dialogue
                    cmd(0xD2, 0, LOCAL_VAR_BASE as i16, 0, 0),    // choice menu -> LOCAL0
                    cmd(0xD9, 0, 0, 1, 0),                        // Yes -> 1
                    cmd(0xD9, 0, 0, 0, 0),                        // No -> 0
                    cmd(0xCC, 0, 10, 1, 0),                       // case 1 -> label 10
                    cmd(0x30, 0, 0, 0, 0),                        // close box
                    cmd(0xA9, 0, VAR_SCENARIO_MAIN as i16, 2, 1), // SCENARIO_MAIN = (2, 1)
                    cmd(0xEF, 0, 0, 0, 0),                        // free roam
                    cmd(0xF4, 0, 10, 0, 0),                       // label 10
                    cmd(0xA9, 0, VAR_SCENARIO_MAIN as i16, 2, 1), // SCENARIO_MAIN = (2, 1)
                    cmd(0x02, 0, 0, 0, 0),                        // enter dungeon 0
                    cmd(0xEF, 0, 0, 0, 0),
                ],
                s0_str,
            ),
        );

        let mut talk_str = BTreeMap::new();
        talk_str.insert(
            1,
            "Let's check the Pelipper Board or head to Tiny Woods!".to_string(),
        );
        scene.lib.insert(
            partner_talk,
            ScriptProgram::with_strings(
                vec![
                    cmd(0x2E, 0, 0, 2, 0),
                    cmd(0x32, 0, 0, 0, 0),
                    cmd(0x30, 0, 0, 0, 0),
                    cmd(0xEF, 0, 0, 0, 0),
                ],
                talk_str,
            ),
        );
        scene.lib.insert(
            exit_script,
            ScriptProgram::new(vec![cmd(0x02, 0, 0, 0, 0), cmd(0xEF, 0, 0, 0, 0)]),
        );
        scene.lib.insert(
            board_script,
            ScriptProgram::new(vec![cmd(0x3B, 3, 0, 0, 0), cmd(0xEF, 0, 0, 0, 0)]),
        );

        scene.vm.start_loader(0);
        scene
    }

    /// Loads a ground map (`X`, `Xc`, `Xm`) from `ground.sbin` inside the retail ROM.
    pub fn load_rom_map(&mut self, rom: &[u8], map_name: &str) -> Result<(), String> {
        let header = Header::parse(rom).map_err(|e| e.to_string())?;
        let fs = Filesystem::parse(rom, &header).map_err(|e| e.to_string())?;
        let entry = fs
            .files()
            .iter()
            .find(|f| f.path.ends_with("ground.sbin"))
            .ok_or_else(|| "ground.sbin not found".to_string())?;
        let bytes = fs.data(rom, entry.id).map_err(|e| e.to_string())?;
        let arc = Archive::parse(bytes).map_err(|e| e.to_string())?;

        let bpl_bytes = arc.get(bytes, map_name).map_err(|e| e.to_string())?;
        let bpc_name = format!("{map_name}c");
        let bma_name = format!("{map_name}m");
        let bpc_bytes = arc.get(bytes, &bpc_name).map_err(|e| e.to_string())?;
        let bma_bytes = arc.get(bytes, &bma_name).map_err(|e| e.to_string())?;

        let bpl: Bpl = ground::parse_bpl(bpl_bytes).map_err(|e| e.to_string())?;
        let bpc: Bpc = ground::parse_bpc(bpc_bytes).map_err(|e| e.to_string())?;
        let bma: Bma = ground::parse_bma(bma_bytes).map_err(|e| e.to_string())?;
        let layer = bg::ground_layer(&bpc, &[None, None, None, None], &bma, 0)
            .map_err(|e| e.to_string())?;
        self.map_palettes = bpl.palettes;
        self.map_layer = Some(layer);
        Ok(())
    }

    /// Steps one tick of cutscene or free-movement ground mode.
    pub fn step(&mut self, held: ButtonState, pressed: ButtonState) -> GroundFlow {
        if self.in_cutscene || !self.vm.is_idle() {
            let confirm = pressed.is_held(DsButton::A) || pressed.is_held(DsButton::Start);
            let choice_delta = if pressed.is_held(DsButton::Down) {
                1
            } else if pressed.is_held(DsButton::Up) {
                -1
            } else {
                0
            };
            let events = self.vm.step_frame(
                &self.lib,
                &mut self.story.vars,
                &mut self.computed,
                &mut self.rng,
                confirm,
                choice_delta,
            );
            self.sync_actors_from_vm();
            for ev in events {
                match ev {
                    ScriptEvent::RequestDungeonEntry { dungeon, .. } => {
                        let d_id = dungeon.max(0) as u8;
                        self.pending_dungeon = Some(d_id);
                        return GroundFlow::EnterDungeon(d_id);
                    }
                    ScriptEvent::ScriptSpecial { id: 3, .. } => {
                        return GroundFlow::OpenJobBoard;
                    }
                    _ => {}
                }
            }
            if self.in_cutscene && self.vm.is_idle() {
                self.in_cutscene = false;
            }
            return GroundFlow::Continue;
        }

        let input = GroundInput {
            up: held.is_held(DsButton::Up),
            down: held.is_held(DsButton::Down),
            left: held.is_held(DsButton::Left),
            right: held.is_held(DsButton::Right),
            run: held.is_held(DsButton::B),
            talk_pressed: pressed.is_held(DsButton::A),
        };
        if let GroundAction::TriggerScript {
            script,
            target_kind,
            target_id,
        } = self.world.step_player(input)
        {
            match target_kind {
                ContextKind::Object if target_id == JOB_BOARD_OBJECT_ID => {
                    return GroundFlow::OpenJobBoard;
                }
                _ => {
                    self.vm.start_main(script, 0, 0);
                    return self.step(ButtonState::default(), ButtonState::default());
                }
            }
        }
        GroundFlow::Continue
    }

    fn sync_actors_from_vm(&mut self) {
        for ctx in &self.vm.lives {
            if let Some(life) = self.world.lives.iter_mut().find(|l| l.id == ctx.owner_id) {
                if ctx.pos != (0, 0) {
                    let w = life.rect.x2 - life.rect.x1;
                    let h = life.rect.y2 - life.rect.y1;
                    life.rect = Aabb {
                        x1: ctx.pos.0,
                        y1: ctx.pos.1,
                        x2: ctx.pos.0 + w,
                        y2: ctx.pos.1 + h,
                    };
                }
                life.facing = ctx.facing;
            }
        }
    }

    /// Renders the 256×192 top screen: ground tiles, actors, dialogue box, portraits, and fade.
    #[must_use]
    pub fn render_top(&self) -> Frame {
        let mut frame = if let Some(layer) = self.map_layer.as_ref() {
            let cam_x = self.world.camera.view_x;
            let cam_y = self.world.camera.view_y;
            let mut f = Frame::filled([16, 24, 32, 255]);
            for sy in 0..SCREEN_HEIGHT as i32 {
                for sx in 0..SCREEN_WIDTH as i32 {
                    if let Some(px) = layer.pixel(sx + cam_x, sy + cam_y, &self.map_palettes) {
                        put_px(&mut f, sx, sy, px);
                    }
                }
            }
            f
        } else {
            self.render_procedural_ground()
        };

        let cam_x = self.world.camera.view_x;
        let cam_y = self.world.camera.view_y;

        // Draw exit / step-on event triggers.
        for ev in &self.world.events {
            let x = (ev.rect.x1 >> SUBPIXEL_SHIFT) - cam_x;
            let y = (ev.rect.y1 >> SUBPIXEL_SHIFT) - cam_y;
            let w = ((ev.rect.x2 - ev.rect.x1) >> SUBPIXEL_SHIFT).max(4);
            let h = ((ev.rect.y2 - ev.rect.y1) >> SUBPIXEL_SHIFT).max(4);
            fill_rect(&mut frame, x, y, w, h, [220, 180, 64, 255]);
        }

        // Draw ground objects (e.g., Pelipper Job Board).
        for obj in &self.world.objects {
            let x = (obj.rect.x1 >> SUBPIXEL_SHIFT) - cam_x;
            let y = (obj.rect.y1 >> SUBPIXEL_SHIFT) - cam_y;
            let w = ((obj.rect.x2 - obj.rect.x1) >> SUBPIXEL_SHIFT).max(8);
            let h = ((obj.rect.y2 - obj.rect.y1) >> SUBPIXEL_SHIFT).max(8);
            fill_rect(&mut frame, x, y, w, h, [64, 150, 220, 255]);
            stroke_rect(&mut frame, x, y, w, h, [230, 240, 255, 255]);
        }

        // Draw lives actors with facing direction pip.
        for life in &self.world.lives {
            let x = (life.rect.x1 >> SUBPIXEL_SHIFT) - cam_x;
            let y = (life.rect.y1 >> SUBPIXEL_SHIFT) - cam_y;
            let w = ((life.rect.x2 - life.rect.x1) >> SUBPIXEL_SHIFT).max(8);
            let h = ((life.rect.y2 - life.rect.y1) >> SUBPIXEL_SHIFT).max(8);
            let color = if (life.flags & FLAG_PLAYER_CONTROLLED) != 0 {
                [248, 212, 48, 255]
            } else {
                [232, 96, 56, 255]
            };
            fill_rect(&mut frame, x, y, w, h, color);
            stroke_rect(&mut frame, x, y, w, h, [24, 24, 32, 255]);
            let (fx, fy) = GroundWorld::dir_vec(life.facing);
            let cx = x + w / 2 + fx * (w / 3);
            let cy = y + h / 2 + fy * (h / 3);
            fill_rect(&mut frame, cx - 1, cy - 1, 3, 3, [255, 255, 255, 255]);
        }

        // Draw dialogue window + portrait + choice menu.
        if self.vm.dialogue.open {
            if let Some((_, expr)) = self.vm.dialogue.portrait_slot {
                let p_color = match expr % 3 {
                    0 => [64, 136, 208, 255],
                    1 => [232, 168, 64, 255],
                    _ => [180, 96, 200, 255],
                };
                fill_rect(&mut frame, 8, 86, 40, 40, [24, 36, 72, 255]);
                stroke_rect(&mut frame, 8, 86, 40, 40, [232, 236, 248, 255]);
                fill_rect(&mut frame, 12, 90, 32, 32, p_color);
            }
            fill_rect(&mut frame, 6, 134, 244, 52, [20, 32, 68, 255]);
            stroke_rect(&mut frame, 6, 134, 244, 52, [232, 236, 248, 255]);
            let mut ty = 140;
            if !self.vm.dialogue.speaker_name.is_empty() {
                draw_text(
                    &mut frame,
                    14,
                    ty,
                    &self.vm.dialogue.speaker_name,
                    [250, 216, 96, 255],
                );
                ty += 10;
            }
            draw_text_wrapped(
                &mut frame,
                14,
                ty,
                36,
                &self.vm.dialogue.text,
                [245, 248, 255, 255],
            );

            if !self.vm.dialogue.choices.is_empty() {
                let box_h = (self.vm.dialogue.choices.len() as i32) * 12 + 10;
                let box_y = 128 - box_h;
                fill_rect(&mut frame, 136, box_y, 114, box_h, [20, 32, 68, 255]);
                stroke_rect(&mut frame, 136, box_y, 114, box_h, [232, 236, 248, 255]);
                for (idx, (label, _)) in self.vm.dialogue.choices.iter().enumerate() {
                    let row_y = box_y + 6 + (idx as i32) * 12;
                    let selected = idx == self.vm.dialogue.choice_cursor;
                    if selected {
                        draw_text(&mut frame, 142, row_y, ">", [250, 216, 96, 255]);
                    }
                    let col = if selected {
                        [255, 245, 160, 255]
                    } else {
                        [224, 232, 248, 255]
                    };
                    draw_text(&mut frame, 152, row_y, label, col);
                }
            }
        }

        // Apply screen fade alpha.
        if self.vm.fade.alpha > 0 {
            let a = u16::from(self.vm.fade.alpha);
            let keep = 255 - a;
            for px in frame.pixels.chunks_exact_mut(4) {
                px[0] = ((u16::from(px[0]) * keep) / 255) as u8;
                px[1] = ((u16::from(px[1]) * keep) / 255) as u8;
                px[2] = ((u16::from(px[2]) * keep) / 255) as u8;
            }
        }
        frame
    }

    /// Renders the 256×192 bottom screen with ground map, scenario stage, and team rank.
    #[must_use]
    pub fn render_bottom(&self) -> Frame {
        let mut frame = Frame::filled([16, 36, 48, 255]);
        stroke_rect(&mut frame, 8, 8, 240, 176, [120, 180, 200, 255]);
        let map_id = self.story.vars.get(VAR_GROUND_MAP, &[0; 4], &self.computed);
        let (stage, sub) = self.story.vars.get_pair(VAR_SCENARIO_MAIN);
        let rank = rank_name(self.story.rescue_rank());
        draw_text(
            &mut frame,
            18,
            20,
            "POKEMON RESCUE TEAM",
            [250, 216, 96, 255],
        );
        draw_text(
            &mut frame,
            18,
            40,
            &format!("MAP {map_id}  STORY {stage}.{sub}"),
            [230, 245, 255, 255],
        );
        draw_text(
            &mut frame,
            18,
            56,
            &format!("RANK: {rank} ({} PTS)", self.story.rescue_rank_points),
            [180, 240, 190, 255],
        );
        draw_text(
            &mut frame,
            18,
            72,
            &format!("ACCEPTED JOBS: {}", self.story.jobs.num_accepted()),
            [220, 232, 248, 255],
        );
        draw_text(
            &mut frame,
            18,
            154,
            "ARROWS:MOVE  X:TALK/OK  Z:RUN",
            [170, 200, 220, 255],
        );
        frame
    }

    fn render_procedural_ground(&self) -> Frame {
        let mut frame = Frame::filled([40, 96, 56, 255]);
        let cam_x = self.world.camera.view_x;
        let cam_y = self.world.camera.view_y;
        let start_cx = cam_x.div_euclid(8);
        let start_cy = cam_y.div_euclid(8);
        for cy in start_cy..=(cam_y + SCREEN_HEIGHT as i32).div_euclid(8) {
            for cx in start_cx..=(cam_x + SCREEN_WIDTH as i32).div_euclid(8) {
                let cell = self.world.grid.cell(cx, cy);
                let color = if (cell & CELL_WALL) != 0 {
                    [56, 56, 72, 255]
                } else if (cell & CELL_COUNTER) != 0 {
                    [156, 108, 64, 255]
                } else if (cx + cy) % 2 == 0 {
                    [48, 108, 64, 255]
                } else {
                    [44, 100, 60, 255]
                };
                fill_rect(&mut frame, cx * 8 - cam_x, cy * 8 - cam_y, 8, 8, color);
            }
        }
        frame
    }
}

// --- Lightweight 5×7 software pixel helpers (also used by job_board.rs) ---

pub(crate) fn put_px(frame: &mut Frame, x: i32, y: i32, c: Rgba) {
    if x < 0 || y < 0 || x >= SCREEN_WIDTH as i32 || y >= SCREEN_HEIGHT as i32 {
        return;
    }
    let idx = ((y as u32 * SCREEN_WIDTH + x as u32) * 4) as usize;
    frame.pixels[idx..idx + 4].copy_from_slice(&c);
}

pub(crate) fn fill_rect(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, c: Rgba) {
    for py in y..y + h {
        for px in x..x + w {
            put_px(frame, px, py, c);
        }
    }
}

pub(crate) fn stroke_rect(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, c: Rgba) {
    fill_rect(frame, x, y, w, 1, c);
    fill_rect(frame, x, y + h - 1, w, 1, c);
    fill_rect(frame, x, y, 1, h, c);
    fill_rect(frame, x + w - 1, y, 1, h, c);
}

pub(crate) fn draw_text(frame: &mut Frame, x: i32, y: i32, text: &str, c: Rgba) {
    for (i, ch) in text.chars().enumerate() {
        let gx = x + (i as i32) * 6;
        let glyph = glyph_5x7(ch);
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if (bits >> (4 - col)) & 1 != 0 {
                    put_px(frame, gx + col, y + row as i32, c);
                }
            }
        }
    }
}

pub(crate) fn draw_text_wrapped(
    frame: &mut Frame,
    x: i32,
    y: i32,
    max_cols: usize,
    text: &str,
    c: Rgba,
) {
    let mut line = String::new();
    let mut row = 0;
    for word in text.split_whitespace() {
        if !line.is_empty() && line.len() + 1 + word.len() > max_cols {
            draw_text(frame, x, y + row * 9, &line, c);
            row += 1;
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        draw_text(frame, x, y + row * 9, &line, c);
    }
}

const fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '0' => [
            0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        ',' => [0, 0, 0, 0, 0b00100, 0b00100, 0b01000],
        ':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        '?' => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0, 0b00100],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '/' => [0b00001, 0b00010, 0b00100, 0b00100, 0b01000, 0b10000, 0],
        '>' => [
            0b10000, 0b01000, 0b00100, 0b00010, 0b00100, 0b01000, 0b10000,
        ],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '\'' => [0b00100, 0b00100, 0b01000, 0, 0, 0, 0],
        ' ' => [0; 7],
        _ => [0, 0b01110, 0b01010, 0b01110, 0, 0, 0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(btn: DsButton) -> ButtonState {
        let mut b = ButtonState::default();
        b.set(btn, true);
        b
    }

    #[test]
    fn opening_cutscene_runs_to_dungeon_with_scripted_a_presses() {
        let mut scene = GroundScene::with_opening_slice(1);
        let mut flow = GroundFlow::Continue;
        for _ in 0..30 {
            flow = scene.step(ButtonState::default(), press(DsButton::A));
            if matches!(flow, GroundFlow::EnterDungeon(_)) {
                break;
            }
        }
        assert_eq!(flow, GroundFlow::EnterDungeon(0));
        assert_eq!(scene.story.vars.get_pair(VAR_SCENARIO_MAIN), (2, 1));
    }

    #[test]
    fn ground_movement_collision_and_npc_talk_work_headless() {
        let mut scene = GroundScene::with_opening_slice(2);
        // Pick "No" on the choice menu so we enter free ground mode.
        scene.step(ButtonState::default(), ButtonState::default()); // opens narration
        scene.step(ButtonState::default(), press(DsButton::A)); // portrait + dialogue
        scene.step(ButtonState::default(), press(DsButton::A)); // opens choice menu
        scene.step(ButtonState::default(), press(DsButton::Down)); // select "No"
        scene.step(ButtonState::default(), press(DsButton::A)); // ends cutscene -> ground
        assert!(!scene.in_cutscene);

        // Walk up toward partner across counter (y=22 cells = 176px), then talk with A.
        let mut up = ButtonState::default();
        up.set(DsButton::Up, true);
        for _ in 0..10 {
            scene.step(up, ButtonState::default());
        }
        scene.step(ButtonState::default(), press(DsButton::A));
        assert!(scene.vm.dialogue.open);
        let top = scene.render_top();
        assert_eq!(
            top.pixels.len(),
            (SCREEN_WIDTH * SCREEN_HEIGHT * 4) as usize
        );
    }
}
