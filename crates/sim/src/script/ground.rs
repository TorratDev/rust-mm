//! Ground mode movement, collision, interaction, exits and camera (`docs/re/ground-mode.md`).
//!
//! Coordinates are 1/256-pixel fixed-point (`1 px = 256` units) with 8×8-px collision cells.

use super::vm::{ContextKind, ScriptId};

pub const SUBPIXEL_SHIFT: i32 = 8;
pub const SUBPIXEL_ONE: i32 = 1 << SUBPIXEL_SHIFT;
pub const CELL_PX: i32 = 8;
pub const SCREEN_W: i32 = 256;
pub const SCREEN_H: i32 = 192;

pub const MAX_LIVES: usize = 24;
pub const MAX_OBJECTS: usize = 16;
pub const MAX_EVENTS: usize = 32;

// Lives/object/event flags (`docs/re/ground-mode.md` Data model).
pub const FLAG_COLLIDE_WALL: u32 = 0x0001;
pub const FLAG_COLLIDE_SEC: u32 = 0x0002;
pub const FLAG_COLLIDE_LIVES: u32 = 0x0004;
pub const FLAG_COLLIDE_OBJECTS: u32 = 0x0008;
pub const FLAG_COLLIDE_EVENTS: u32 = 0x0010;
pub const FLAG_STEP_ON: u32 = 0x0020;
pub const FLAG_BUMP_SCRIPT: u32 = 0x0040;
pub const FLAG_TALK_TARGET: u32 = 0x0080;
pub const FLAG_TURN_ON_TALK: u32 = 0x0200;
pub const FLAG_PLAYER_CONTROLLED: u32 = 0x0800;

// Animation IDs (`docs/re/ground-mode.md` P1).
pub const ANIM_WALK: u16 = 0x0800;
pub const ANIM_IDLE: u16 = 0x0807;
pub const ANIM_RUN: u16 = 0x0A00;

// Grid collision cell bits (`docs/re/ground-mode.md` P2–P3).
pub const CELL_WALL: u8 = 0x80;
pub const CELL_SEC_WALL: u8 = 0x40;
pub const CELL_COUNTER: u8 = 0x10;

/// Axis-aligned bounding box in 1/256-pixel units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aabb {
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
}

impl Aabb {
    #[must_use]
    pub const fn from_px(x1: i32, y1: i32, x2: i32, y2: i32) -> Self {
        Self {
            x1: x1 << SUBPIXEL_SHIFT,
            y1: y1 << SUBPIXEL_SHIFT,
            x2: x2 << SUBPIXEL_SHIFT,
            y2: y2 << SUBPIXEL_SHIFT,
        }
    }

    #[must_use]
    pub const fn translate(self, dx: i32, dy: i32) -> Self {
        Self {
            x1: self.x1 + dx,
            y1: self.y1 + dy,
            x2: self.x2 + dx,
            y2: self.y2 + dy,
        }
    }

    /// Strict AABB overlap (`a1 < b2 && b1 < a2`).
    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        self.x1 < other.x2 && other.x1 < self.x2 && self.y1 < other.y2 && other.y1 < self.y2
    }

    #[must_use]
    pub const fn center_px(self) -> (i32, i32) {
        (
            ((self.x1 + self.x2) / 2) >> SUBPIXEL_SHIFT,
            ((self.y1 + self.y2) / 2) >> SUBPIXEL_SHIFT,
        )
    }

    #[must_use]
    pub const fn clamped_to(self, limit: Self) -> Self {
        let w = self.x2 - self.x1;
        let h = self.y2 - self.y1;
        let x1 = if self.x1 < limit.x1 {
            limit.x1
        } else if self.x1 + w > limit.x2 {
            limit.x2 - w
        } else {
            self.x1
        };
        let y1 = if self.y1 < limit.y1 {
            limit.y1
        } else if self.y1 + h > limit.y2 {
            limit.y2 - h
        } else {
            self.y1
        };
        Self {
            x1,
            y1,
            x2: x1 + w,
            y2: y1 + h,
        }
    }
}

/// 8×8-px cell collision grid (`0x80` wall, `0x40` secondary wall, `0x10` counter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollisionGrid {
    pub width_cells: usize,
    pub height_cells: usize,
    pub cells: Vec<u8>,
}

impl CollisionGrid {
    #[must_use]
    pub fn empty(width_cells: usize, height_cells: usize) -> Self {
        Self {
            width_cells,
            height_cells,
            cells: vec![0; width_cells * height_cells],
        }
    }

    #[must_use]
    pub fn cell(&self, cx: i32, cy: i32) -> u8 {
        if cx < 0 || cy < 0 {
            return 0xFF;
        }
        let ux = cx as usize;
        let uy = cy as usize;
        if ux >= self.width_cells || uy >= self.height_cells {
            return 0xFF;
        }
        self.cells[uy * self.width_cells + ux]
    }

    pub fn set_cell(&mut self, cx: usize, cy: usize, val: u8) {
        if cx < self.width_cells && cy < self.height_cells {
            self.cells[cy * self.width_cells + cx] = val;
        }
    }

    #[must_use]
    pub fn map_width_px(&self) -> i32 {
        (self.width_cells as i32) * CELL_PX
    }

    #[must_use]
    pub fn map_height_px(&self) -> i32 {
        (self.height_cells as i32) * CELL_PX
    }

    /// True if any cell overlapped by `rect` has any bit in `mask` set (`FUN_0214C224`).
    #[must_use]
    pub fn any_cell_bit(&self, rect: Aabb, mask: u8) -> bool {
        if rect.x2 <= rect.x1 || rect.y2 <= rect.y1 {
            return false;
        }
        let cx1 = (rect.x1 >> SUBPIXEL_SHIFT).div_euclid(CELL_PX);
        let cy1 = (rect.y1 >> SUBPIXEL_SHIFT).div_euclid(CELL_PX);
        let cx2 = ((rect.x2 - 1) >> SUBPIXEL_SHIFT).div_euclid(CELL_PX);
        let cy2 = ((rect.y2 - 1) >> SUBPIXEL_SHIFT).div_euclid(CELL_PX);
        for cy in cy1..=cy2 {
            for cx in cx1..=cx2 {
                if (self.cell(cx, cy) & mask) != 0 {
                    return true;
                }
            }
        }
        false
    }
}

/// A ground-mode actor (`lives`, 24 slots max).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroundLife {
    pub id: i16,
    pub species: u16,
    pub flags: u32,
    pub rect: Aabb,
    /// `0..=7`: 0=Down, 1=DownRight, 2=Right, 3=UpRight, 4=Up, 5=UpLeft, 6=Left, 7=DownLeft.
    pub facing: u8,
    pub anim_id: u16,
    pub last_event: i16,
    pub map_limit: Aabb,
    pub script: Option<ScriptId>,
}

/// A ground-mode object (mailbox, job board, props; 16 slots max).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroundObject {
    pub id: i16,
    pub flags: u32,
    pub rect: Aabb,
    pub facing: u8,
    pub script: Option<ScriptId>,
    pub label: String,
}

/// A ground-mode event trigger region (exits, cutscenes; 32 slots max).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroundEvent {
    pub id: i16,
    pub flags: u32,
    pub rect: Aabb,
    pub script: Option<ScriptId>,
}

/// Per-frame player controller input (`FUN_0213F7D8`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroundInput {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub run: bool,
    pub talk_pressed: bool,
}

/// Result of one player ground step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroundAction {
    None,
    TriggerScript {
        script: ScriptId,
        target_kind: ContextKind,
        target_id: i16,
    },
}

/// Ground camera top-left view origin in pixels (`0x0215D2F0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroundCamera {
    pub view_x: i32,
    pub view_y: i32,
    pub mode: u8,
}

/// Complete ground-mode world state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroundWorld {
    pub grid: CollisionGrid,
    pub lives: Vec<GroundLife>,
    pub objects: Vec<GroundObject>,
    pub events: Vec<GroundEvent>,
    pub camera: GroundCamera,
}

impl GroundWorld {
    #[must_use]
    pub fn new(width_cells: usize, height_cells: usize) -> Self {
        Self {
            grid: CollisionGrid::empty(width_cells, height_cells),
            lives: Vec::new(),
            objects: Vec::new(),
            events: Vec::new(),
            camera: GroundCamera::default(),
        }
    }

    /// D-pad direction (`FUN_0213F774`): Up beats Down, Right beats Left.
    #[must_use]
    pub const fn dpad_direction(input: GroundInput) -> Option<u8> {
        let dy: i32 = if input.up {
            -1
        } else if input.down {
            1
        } else {
            0
        };
        let dx: i32 = if input.right {
            1
        } else if input.left {
            -1
        } else {
            0
        };
        match (dx, dy) {
            (0, 1) => Some(0),
            (1, 1) => Some(1),
            (1, 0) => Some(2),
            (1, -1) => Some(3),
            (0, -1) => Some(4),
            (-1, -1) => Some(5),
            (-1, 0) => Some(6),
            (-1, 1) => Some(7),
            _ => None,
        }
    }

    /// Unit vector `(dx, dy)` in `{-1, 0, 1}` for facing code `0..=7`.
    #[must_use]
    pub const fn dir_vec(facing: u8) -> (i32, i32) {
        match facing & 7 {
            0 => (0, 1),
            1 => (1, 1),
            2 => (1, 0),
            3 => (1, -1),
            4 => (0, -1),
            5 => (-1, -1),
            6 => (-1, 0),
            7 => (-1, 1),
            _ => (0, 0),
        }
    }

    /// Steps the player-controlled lives entry (`FLAG_PLAYER_CONTROLLED`) for one frame.
    pub fn step_player(&mut self, input: GroundInput) -> GroundAction {
        let Some(player_idx) = self
            .lives
            .iter()
            .position(|l| (l.flags & FLAG_PLAYER_CONTROLLED) != 0)
        else {
            return GroundAction::None;
        };

        if input.talk_pressed
            && let Some(action) = self.try_talk(player_idx)
        {
            self.lives[player_idx].anim_id = ANIM_IDLE;
            self.update_camera(player_idx);
            return action;
        }

        let Some(dir) = Self::dpad_direction(input) else {
            self.lives[player_idx].anim_id = ANIM_IDLE;
            self.update_camera(player_idx);
            return GroundAction::None;
        };

        self.lives[player_idx].facing = dir;
        self.lives[player_idx].anim_id = if input.run { ANIM_RUN } else { ANIM_WALK };
        let sub_steps = if input.run { 4 } else { 2 };
        let (dx, dy) = Self::dir_vec(dir);

        for _ in 0..sub_steps {
            match self.step_substep(player_idx, dx * SUBPIXEL_ONE, dy * SUBPIXEL_ONE) {
                SubStep::Moved => {
                    if let Some(action) = self.check_step_on(player_idx) {
                        self.update_camera(player_idx);
                        return action;
                    }
                }
                SubStep::Blocked => {
                    // Slide: retry (0, dy), then (dx, 0) (`FUN_02150DF0`).
                    let slid = (dy != 0
                        && self.step_substep(player_idx, 0, dy * SUBPIXEL_ONE) == SubStep::Moved)
                        || (dx != 0
                            && self.step_substep(player_idx, dx * SUBPIXEL_ONE, 0)
                                == SubStep::Moved);
                    if slid && let Some(action) = self.check_step_on(player_idx) {
                        self.update_camera(player_idx);
                        return action;
                    }
                }
                SubStep::Triggered(action) => {
                    self.update_camera(player_idx);
                    return action;
                }
            }
        }

        self.update_camera(player_idx);
        GroundAction::None
    }

    fn step_substep(&mut self, player_idx: usize, dx: i32, dy: i32) -> SubStep {
        let limit = self.lives[player_idx].map_limit;
        let flags = self.lives[player_idx].flags;
        let cand = self.lives[player_idx]
            .rect
            .translate(dx, dy)
            .clamped_to(limit);
        if cand == self.lives[player_idx].rect {
            return SubStep::Blocked;
        }

        if (flags & FLAG_COLLIDE_WALL) != 0 && self.grid.any_cell_bit(cand, CELL_WALL) {
            return SubStep::Blocked;
        }
        if (flags & FLAG_COLLIDE_SEC) != 0 && self.grid.any_cell_bit(cand, CELL_SEC_WALL) {
            return SubStep::Blocked;
        }
        if (flags & FLAG_COLLIDE_LIVES) != 0 {
            for (i, other) in self.lives.iter().enumerate() {
                if i != player_idx
                    && (other.flags & (FLAG_COLLIDE_LIVES | FLAG_BUMP_SCRIPT)) != 0
                    && cand.overlaps(other.rect)
                {
                    if (other.flags & FLAG_BUMP_SCRIPT) != 0
                        && let Some(script) = other.script
                    {
                        return SubStep::Triggered(GroundAction::TriggerScript {
                            script,
                            target_kind: ContextKind::Lives,
                            target_id: other.id,
                        });
                    }
                    return SubStep::Blocked;
                }
            }
        }
        if (flags & FLAG_COLLIDE_OBJECTS) != 0 {
            for obj in &self.objects {
                if cand.overlaps(obj.rect) {
                    if (obj.flags & FLAG_BUMP_SCRIPT) != 0
                        && let Some(script) = obj.script
                    {
                        return SubStep::Triggered(GroundAction::TriggerScript {
                            script,
                            target_kind: ContextKind::Object,
                            target_id: obj.id,
                        });
                    }
                    return SubStep::Blocked;
                }
            }
        }
        if (flags & FLAG_COLLIDE_EVENTS) != 0 {
            for ev in &self.events {
                if (ev.flags & FLAG_BUMP_SCRIPT) != 0 && cand.overlaps(ev.rect) {
                    if (ev.flags & FLAG_STEP_ON) == 0
                        && let Some(script) = ev.script
                    {
                        return SubStep::Triggered(GroundAction::TriggerScript {
                            script,
                            target_kind: ContextKind::Main,
                            target_id: ev.id,
                        });
                    }
                    if (ev.flags & FLAG_STEP_ON) == 0 {
                        return SubStep::Blocked;
                    }
                }
            }
        }

        self.lives[player_idx].rect = cand;
        SubStep::Moved
    }

    fn check_step_on(&mut self, player_idx: usize) -> Option<GroundAction> {
        let life = &self.lives[player_idx];
        if (life.flags & FLAG_COLLIDE_EVENTS) == 0 {
            return None;
        }
        let rect = life.rect;
        let hit = self
            .events
            .iter()
            .find(|ev| (ev.flags & FLAG_STEP_ON) != 0 && rect.overlaps(ev.rect));
        match hit {
            None => {
                self.lives[player_idx].last_event = -1;
                None
            }
            Some(ev) => {
                if ev.id != self.lives[player_idx].last_event {
                    let ev_id = ev.id;
                    let script = ev.script;
                    self.lives[player_idx].last_event = ev_id;
                    script.map(|script| GroundAction::TriggerScript {
                        script,
                        target_kind: ContextKind::Main,
                        target_id: ev_id,
                    })
                } else {
                    None
                }
            }
        }
    }

    /// Probes ahead (and across `CELL_COUNTER` cells) for a talk target (`FUN_02151B04`).
    fn try_talk(&mut self, player_idx: usize) -> Option<GroundAction> {
        let facing = self.lives[player_idx].facing;
        let rect = self.lives[player_idx].rect;
        let (dx, dy) = Self::dir_vec(facing);
        let step = 4 * SUBPIXEL_ONE;

        // First probe 1 step ahead, then extend across counter (`0x10`) cells up to 4 times.
        for probe_step in 1..=5 {
            let probe = rect.translate(dx * step * probe_step, dy * step * probe_step);
            if let Some(hit_idx) = self.lives.iter().enumerate().position(|(i, l)| {
                i != player_idx && (l.flags & FLAG_TALK_TARGET) != 0 && probe.overlaps(l.rect)
            }) {
                if (self.lives[hit_idx].flags & FLAG_TURN_ON_TALK) != 0 {
                    self.lives[hit_idx].facing = (facing + 4) & 7;
                }
                let target_id = self.lives[hit_idx].id;
                return self.lives[hit_idx]
                    .script
                    .map(|script| GroundAction::TriggerScript {
                        script,
                        target_kind: ContextKind::Lives,
                        target_id,
                    });
            }
            if let Some(obj) = self
                .objects
                .iter()
                .find(|o| (o.flags & FLAG_TALK_TARGET) != 0 && probe.overlaps(o.rect))
            {
                let target_id = obj.id;
                return obj.script.map(|script| GroundAction::TriggerScript {
                    script,
                    target_kind: ContextKind::Object,
                    target_id,
                });
            }
            if !self.grid.any_cell_bit(probe, CELL_COUNTER) {
                break;
            }
        }
        None
    }

    /// Snaps the mode-0 camera to the player's center and clamps to map edges.
    pub fn update_camera(&mut self, player_idx: usize) {
        if self.camera.mode != 0 {
            return;
        }
        let (cx, cy) = self.lives[player_idx].rect.center_px();
        let max_x = (self.grid.map_width_px() - SCREEN_W).max(0);
        let max_y = (self.grid.map_height_px() - SCREEN_H).max(0);
        self.camera.view_x = (cx - SCREEN_W / 2).clamp(0, max_x);
        self.camera.view_y = (cy - SCREEN_H / 2).clamp(0, max_y);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SubStep {
    Moved,
    Blocked,
    Triggered(GroundAction),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_world() -> GroundWorld {
        let mut world = GroundWorld::new(64, 48); // 512 x 384 px
        let limit = Aabb::from_px(0, 0, 512, 384);
        world.lives.push(GroundLife {
            id: 1,
            species: 1,
            flags: FLAG_COLLIDE_WALL
                | FLAG_COLLIDE_LIVES
                | FLAG_COLLIDE_OBJECTS
                | FLAG_COLLIDE_EVENTS
                | FLAG_PLAYER_CONTROLLED,
            rect: Aabb::from_px(160, 120, 176, 136),
            facing: 0,
            anim_id: ANIM_IDLE,
            last_event: -1,
            map_limit: limit,
            script: None,
        });
        world
    }

    #[test]
    fn walk_run_diagonal_and_stop_match_blue_speeds() {
        let mut world = test_world();
        // Walk right: 2 px/frame.
        let right = GroundInput {
            right: true,
            ..Default::default()
        };
        world.step_player(right);
        assert_eq!(world.lives[0].rect, Aabb::from_px(162, 120, 178, 136));
        assert_eq!(world.lives[0].facing, 2);
        assert_eq!(world.lives[0].anim_id, ANIM_WALK);

        // Run down-right: 4 px on both axes (unnormalized).
        let run_dr = GroundInput {
            down: true,
            right: true,
            run: true,
            ..Default::default()
        };
        world.step_player(run_dr);
        assert_eq!(world.lives[0].rect, Aabb::from_px(166, 124, 182, 140));
        assert_eq!(world.lives[0].facing, 1);
        assert_eq!(world.lives[0].anim_id, ANIM_RUN);

        // Immediate stop on release.
        world.step_player(GroundInput::default());
        assert_eq!(world.lives[0].rect, Aabb::from_px(166, 124, 182, 140));
        assert_eq!(world.lives[0].anim_id, ANIM_IDLE);
    }

    #[test]
    fn wall_collision_blocks_and_slides() {
        let mut world = test_world();
        // Place vertical wall at cell x = 22 (176 px).
        for cy in 0..48 {
            world.grid.set_cell(22, cy, CELL_WALL);
        }
        // Moving right stops at x2 = 176, while moving down-right slides down.
        let run_dr = GroundInput {
            down: true,
            right: true,
            run: true,
            ..Default::default()
        };
        world.step_player(run_dr);
        assert_eq!(world.lives[0].rect.x2, 176 << SUBPIXEL_SHIFT);
        assert_eq!(world.lives[0].rect.y1, 124 << SUBPIXEL_SHIFT);
    }

    #[test]
    fn talk_turns_npc_and_works_across_counter() {
        let mut world = test_world();
        // Counter cell immediately to the right of player (x = 176..184, y = 120..136).
        world.grid.set_cell(22, 15, CELL_COUNTER);
        world.grid.set_cell(22, 16, CELL_COUNTER);
        let npc_script = ScriptId::Loader(77);
        world.lives.push(GroundLife {
            id: 2,
            species: 4,
            flags: FLAG_COLLIDE_LIVES | FLAG_TALK_TARGET | FLAG_TURN_ON_TALK,
            rect: Aabb::from_px(184, 120, 200, 136),
            facing: 0,
            anim_id: ANIM_IDLE,
            last_event: -1,
            map_limit: Aabb::from_px(0, 0, 512, 384),
            script: Some(npc_script),
        });
        world.lives[0].facing = 2; // facing right

        let action = world.step_player(GroundInput {
            talk_pressed: true,
            ..Default::default()
        });
        assert_eq!(
            action,
            GroundAction::TriggerScript {
                script: npc_script,
                target_kind: ContextKind::Lives,
                target_id: 2,
            }
        );
        // NPC turned left (6) to face the player (2).
        assert_eq!(world.lives[1].facing, 6);
    }

    #[test]
    fn step_on_exit_fires_once_per_entry_and_camera_clamps() {
        let mut world = test_world();
        let exit_script = ScriptId::Loader(102);
        world.events.push(GroundEvent {
            id: 0,
            flags: FLAG_STEP_ON | FLAG_BUMP_SCRIPT,
            rect: Aabb::from_px(160, 137, 176, 152),
            script: Some(exit_script),
        });

        let down = GroundInput {
            down: true,
            ..Default::default()
        };
        // First step enters the region and fires once.
        let a1 = world.step_player(down);
        assert_eq!(
            a1,
            GroundAction::TriggerScript {
                script: exit_script,
                target_kind: ContextKind::Main,
                target_id: 0,
            }
        );
        // Continuing inside does not re-fire.
        let a2 = world.step_player(down);
        assert_eq!(a2, GroundAction::None);

        // Camera clamps at origin when player moves near top-left.
        world.lives[0].rect = Aabb::from_px(10, 10, 26, 26);
        world.update_camera(0);
        assert_eq!((world.camera.view_x, world.camera.view_y), (0, 0));
    }
}
