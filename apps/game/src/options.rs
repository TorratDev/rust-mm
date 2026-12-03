//! In-game options menu (`Scene::Options`).

use rescue_platform::{ButtonState, DsButton, UserConfig};
use rescue_render::screens::Arrangement;

const ROW_COUNT: usize = 9;
const MAX_SCALE: u32 = 6;

/// Result of one tick in [`OptionsMenu`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionsOutcome {
    Stay,
    SaveAndClose,
    Cancel,
}

/// Interactive state for the in-game options screen.
#[derive(Debug, Clone, PartialEq)]
pub struct OptionsMenu {
    cursor: usize,
    arrangement: Arrangement,
    scale: u32,
    fullscreen: bool,
    vsync: bool,
    master_step: u8,
    bgm_step: u8,
    sfx_step: u8,
}

impl OptionsMenu {
    /// Opens the menu seeded with the active [`UserConfig`].
    pub fn open(cfg: &UserConfig) -> Self {
        OptionsMenu {
            cursor: 0,
            arrangement: cfg.window.arrangement.unwrap_or_default(),
            scale: cfg.window.scale.clamp(1, MAX_SCALE),
            fullscreen: cfg.window.fullscreen,
            vsync: cfg.window.vsync,
            master_step: to_step(cfg.audio.master),
            bgm_step: to_step(cfg.audio.bgm),
            sfx_step: to_step(cfg.audio.sfx),
        }
    }

    /// Processes one tick of button presses. On [`OptionsOutcome::SaveAndClose`], writes
    /// the edited settings into `cfg`.
    pub fn step(&mut self, pressed: ButtonState, cfg: &mut UserConfig) -> OptionsOutcome {
        if pressed.is_held(DsButton::B) {
            return OptionsOutcome::Cancel;
        }
        if pressed.is_held(DsButton::Down) {
            self.cursor = (self.cursor + 1) % ROW_COUNT;
            return OptionsOutcome::Stay;
        }
        if pressed.is_held(DsButton::Up) {
            self.cursor = (self.cursor + ROW_COUNT - 1) % ROW_COUNT;
            return OptionsOutcome::Stay;
        }

        let confirm = pressed.is_held(DsButton::A) || pressed.is_held(DsButton::Start);
        let right = pressed.is_held(DsButton::Right);
        let left = pressed.is_held(DsButton::Left);

        if confirm && self.cursor == ROW_COUNT - 1 {
            self.apply_to(cfg);
            return OptionsOutcome::SaveAndClose;
        }

        let delta: i32 = if right || (confirm && self.cursor < 7) {
            1
        } else if left {
            -1
        } else {
            return OptionsOutcome::Stay;
        };

        match self.cursor {
            0 => self.arrangement = cycle_arrangement(self.arrangement, delta),
            1 => {
                let next = (self.scale as i32 + delta).clamp(1, MAX_SCALE as i32);
                self.scale = next as u32;
            }
            2 => self.fullscreen = !self.fullscreen,
            3 => self.vsync = !self.vsync,
            4 => self.master_step = step_add(self.master_step, delta),
            5 => self.bgm_step = step_add(self.bgm_step, delta),
            6 => self.sfx_step = step_add(self.sfx_step, delta),
            _ => {}
        }
        OptionsOutcome::Stay
    }

    fn apply_to(&self, cfg: &mut UserConfig) {
        cfg.window.arrangement = Some(self.arrangement);
        cfg.window.scale = self.scale;
        cfg.window.fullscreen = self.fullscreen;
        cfg.window.vsync = self.vsync;
        cfg.audio.master = f32::from(self.master_step) / 10.0;
        cfg.audio.bgm = f32::from(self.bgm_step) / 10.0;
        cfg.audio.sfx = f32::from(self.sfx_step) / 10.0;
    }

    /// Formatted rows and cursor index for `menu_display`.
    pub fn display(&self) -> (Vec<String>, Option<usize>) {
        let on_off = |b: bool| if b { "On" } else { "Off" };
        let rows = vec![
            format!("Layout: {}", self.arrangement.name()),
            format!("Scale: {}x", self.scale),
            format!("Fullscreen: {}", on_off(self.fullscreen)),
            format!("VSync: {}", on_off(self.vsync)),
            format!("Master Vol: {}/10", self.master_step),
            format!("BGM Vol: {}/10", self.bgm_step),
            format!("SFX Vol: {}/10", self.sfx_step),
            String::from("Controls: config.toml"),
            String::from("Save and back"),
        ];
        (rows, Some(self.cursor))
    }
}

fn to_step(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 10.0).round() as u8
}

fn step_add(cur: u8, delta: i32) -> u8 {
    (i32::from(cur) + delta).clamp(0, 10) as u8
}

fn cycle_arrangement(cur: Arrangement, delta: i32) -> Arrangement {
    let all = Arrangement::ALL;
    let idx = all.iter().position(|a| *a == cur).unwrap_or(0) as isize;
    let len = all.len() as isize;
    let next = (idx + delta as isize).rem_euclid(len) as usize;
    all[next]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(b: DsButton) -> ButtonState {
        let mut s = ButtonState::default();
        s.set(b, true);
        s
    }

    #[test]
    fn navigation_edits_and_save_applies() {
        let mut cfg = UserConfig::default();
        let mut menu = OptionsMenu::open(&cfg);

        // Row 0: Layout (Vertical -> SideBySide)
        assert_eq!(
            menu.step(press(DsButton::Right), &mut cfg),
            OptionsOutcome::Stay
        );
        // Row 1: Scale (2 -> 3)
        assert_eq!(
            menu.step(press(DsButton::Down), &mut cfg),
            OptionsOutcome::Stay
        );
        assert_eq!(
            menu.step(press(DsButton::Right), &mut cfg),
            OptionsOutcome::Stay
        );
        // Row 2: Fullscreen (false -> true)
        assert_eq!(
            menu.step(press(DsButton::Down), &mut cfg),
            OptionsOutcome::Stay
        );
        assert_eq!(
            menu.step(press(DsButton::Right), &mut cfg),
            OptionsOutcome::Stay
        );
        // Row 3: VSync (true -> false)
        assert_eq!(
            menu.step(press(DsButton::Down), &mut cfg),
            OptionsOutcome::Stay
        );
        assert_eq!(
            menu.step(press(DsButton::Left), &mut cfg),
            OptionsOutcome::Stay
        );
        // Row 4: Master Vol (10 -> 9)
        assert_eq!(
            menu.step(press(DsButton::Down), &mut cfg),
            OptionsOutcome::Stay
        );
        assert_eq!(
            menu.step(press(DsButton::Left), &mut cfg),
            OptionsOutcome::Stay
        );

        // Move down to "Save and back" (row 8)
        for _ in 0..4 {
            assert_eq!(
                menu.step(press(DsButton::Down), &mut cfg),
                OptionsOutcome::Stay
            );
        }
        assert_eq!(menu.display().1, Some(8));
        assert_eq!(
            menu.step(press(DsButton::A), &mut cfg),
            OptionsOutcome::SaveAndClose
        );

        assert_eq!(cfg.window.arrangement, Some(Arrangement::SideBySide));
        assert_eq!(cfg.window.scale, 3);
        assert!(cfg.window.fullscreen);
        assert!(!cfg.window.vsync);
        assert!((cfg.audio.master - 0.9).abs() < 1e-6);
    }

    #[test]
    fn b_discards_changes() {
        let mut cfg = UserConfig::default();
        let original = cfg.clone();
        let mut menu = OptionsMenu::open(&cfg);
        menu.step(press(DsButton::Right), &mut cfg);
        assert_eq!(
            menu.step(press(DsButton::B), &mut cfg),
            OptionsOutcome::Cancel
        );
        assert_eq!(cfg, original);
    }
}
