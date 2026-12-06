//! Screen rendering for `apps/game`: composes dungeon/title frames, minimap, framed menu
//! boxes, message log windows, and notice banners using [`GameText`].

use rescue_platform::{Painter, PlatformError, Rgb, Screen};
use rescue_render::bg::Frame;
use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};

use crate::dungeon::Dungeon;
use crate::scene::{DevOption, MenuItem, SPLASH_TICKS, Scene};
use crate::text::GameText;

const BACKGROUND: Rgb = Rgb(24, 32, 72);
const REFUSED: Rgb = Rgb(120, 24, 24);
const BAR: Rgb = Rgb(240, 200, 64);
const ROW: Rgb = Rgb(40, 90, 56);
const ROW_CURSOR: Rgb = Rgb(250, 250, 250);
/// The notice bar: x, y, width, height.
const NOTICE: (u32, u32, u32, u32) = (32, 176, 192, 8);
const BOTTOM: Rgb = Rgb(16, 56, 32);
const BOTTOM_BG_RGBA: [u8; 4] = [16, 24, 48, 255];

/// What the screens show: the `scene`; `dungeon`, the floor while the dungeon scene is up;
/// `menu`, the move menu's cursor while it is open; `menu_items`, the main menu's entries;
/// `notice` / `notice_text`, an active refused-save notice; `title`, optional ROM title frame;
/// and on-screen text/menu/log state (`text`, `menu_lines`, `menu_cursor`, `log`).
pub struct View<'a> {
    pub scene: Scene,
    pub dungeon: Option<&'a Dungeon>,
    pub menu: Option<usize>,
    pub menu_items: usize,
    pub has_save: bool,
    pub notice: bool,
    /// The title screens' frame for the screen being drawn, when the art is loaded.
    pub title: Option<&'a Frame>,
    pub text: Option<&'a GameText>,
    pub menu_lines: &'a [String],
    pub menu_cursor: Option<usize>,
    pub log: &'a [String],
    pub notice_text: Option<&'a str>,
    pub campaign: Option<&'a Frame>,
}

/// Draws one screen of the view.
pub fn screen(view: &View<'_>, screen: Screen, p: &mut Painter<'_>) -> Result<(), PlatformError> {
    let View {
        scene,
        dungeon,
        menu,
        menu_items,
        has_save,
        notice,
        title,
        text,
        menu_lines,
        menu_cursor,
        log,
        notice_text,
        campaign,
    } = *view;
    if let Some(frame) = campaign {
        return blit(frame, p);
    }
    if let Some(frame) = title {
        if screen == Screen::Top && notice && matches!(scene, Scene::Menu { .. }) {
            if let Some(t) = text
                && let Some(msg) = notice_text
            {
                let mut out = frame.clone();
                t.render_box(&mut out, (16, 152, 224, 28), &[msg], None);
                return blit(&out, p);
            }
            return blit(&with_notice(frame), p);
        }
        return blit(frame, p);
    }
    match screen {
        Screen::Top => top(
            scene,
            dungeon,
            (menu_items, has_save, notice),
            text,
            notice_text,
            p,
        ),
        Screen::Bottom if scene == Scene::Dungeon || scene == Scene::Options => {
            if !menu_lines.is_empty()
                && let Some(t) = text
            {
                let mut frame = dungeon
                    .and_then(|d| d.minimap.as_ref())
                    .cloned()
                    .unwrap_or_else(|| Frame::filled(BOTTOM_BG_RGBA));
                let refs: Vec<&str> = menu_lines.iter().map(String::as_str).collect();
                t.render_box(&mut frame, (16, 16, 224, 160), &refs, menu_cursor);
                return blit(&frame, p);
            }
            if menu.is_some() {
                p.clear(BOTTOM);
                for i in 0..crate::input::MENU_ROWS {
                    let colour = if menu == Some(i) { ROW_CURSOR } else { ROW };
                    p.fill_rect(64, 40 + 24 * i as i32, 128, 16, colour)?;
                }
                return Ok(());
            }
            let base = dungeon.and_then(|d| d.minimap.as_ref());
            if let Some(d) = dungeon
                && d.has_lower_chrome()
                && let Some(m) = base
            {
                return blit(m, p);
            }
            if !log.is_empty()
                && let Some(t) = text
            {
                let mut frame = base
                    .cloned()
                    .unwrap_or_else(|| Frame::filled(BOTTOM_BG_RGBA));
                let tail: Vec<&str> = log
                    .iter()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(String::as_str)
                    .collect();
                t.render_box(&mut frame, (8, 134, 240, 50), &tail, None);
                return blit(&frame, p);
            }
            match base {
                Some(m) => blit(m, p),
                None => {
                    p.clear(BOTTOM);
                    Ok(())
                }
            }
        }
        Screen::Bottom => {
            p.clear(BOTTOM);
            Ok(())
        }
    }
}

fn top(
    scene: Scene,
    dungeon: Option<&Dungeon>,
    (menu_items, has_save, notice): (usize, bool, bool),
    text: Option<&GameText>,
    notice_text: Option<&str>,
    p: &mut Painter<'_>,
) -> Result<(), PlatformError> {
    if scene == Scene::Refused {
        if let Some(t) = text {
            let mut frame = Frame::filled([REFUSED.0, REFUSED.1, REFUSED.2, 255]);
            t.render_box(
                &mut frame,
                (24, 68, 208, 48),
                &["ROM refused or missing"],
                None,
            );
            return blit(&frame, p);
        }
        p.clear(REFUSED);
        return Ok(());
    }
    if let (Scene::Dungeon, Some(d)) = (scene, dungeon) {
        return blit(&d.frame, p);
    }
    p.clear(BACKGROUND);
    match scene {
        Scene::Refused => {}
        Scene::Splash { ticks } => {
            // A bar that fills up over the splash.
            let w = 160 * ticks.min(SPLASH_TICKS) / SPLASH_TICKS;
            p.fill_rect(48, 88, w, 16, BAR)?;
        }
        Scene::Title => {
            if let Some(t) = text {
                let mut frame = Frame::filled([BACKGROUND.0, BACKGROUND.1, BACKGROUND.2, 255]);
                t.render_box(&mut frame, (36, 72, 184, 42), &["rescue"], None);
                return blit(&frame, p);
            }
            p.fill_rect(48, 80, 160, 32, BAR)?;
        }
        Scene::Menu { cursor } => {
            if let Some(t) = text {
                let mut frame = Frame::filled([BACKGROUND.0, BACKGROUND.1, BACKGROUND.2, 255]);
                let labels: Vec<&str> = MenuItem::list(has_save)
                    .iter()
                    .map(|item| item.name())
                    .collect();
                t.render_box(
                    &mut frame,
                    (40, 36, 176, 112),
                    &labels[..menu_items.min(labels.len())],
                    Some(cursor),
                );
                if notice {
                    let msg = notice_text.unwrap_or("Save could not be loaded.");
                    t.render_box(&mut frame, (16, 152, 224, 28), &[msg], None);
                }
                return blit(&frame, p);
            }
            p.fill_rect(48, 24, 160, 24, BAR)?;
            for i in 0..menu_items {
                let colour = if i == cursor { ROW_CURSOR } else { ROW };
                p.fill_rect(64, 96 + 24 * i as i32, 128, 16, colour)?;
            }
            if notice {
                p.fill_rect(
                    NOTICE.0 as i32,
                    NOTICE.1 as i32,
                    NOTICE.2,
                    NOTICE.3,
                    REFUSED,
                )?;
            }
        }
        Scene::DevMenu { cursor } => {
            if let Some(t) = text {
                let mut frame = Frame::filled([BACKGROUND.0, BACKGROUND.1, BACKGROUND.2, 255]);
                let mut lines = vec!["Dev Tools (Debug Only)"];
                for opt in DevOption::ALL {
                    lines.push(opt.label());
                }
                t.render_box(&mut frame, (20, 44, 216, 96), &lines, Some(cursor + 1));
                return blit(&frame, p);
            }
            p.fill_rect(48, 80, 160, 32, ROW)?;
        }
        Scene::AdventureLog
        | Scene::Options
        | Scene::ConfirmDelete { .. }
        | Scene::Unavailable { .. }
        | Scene::Quiz
        | Scene::Credits
        | Scene::Cutscene
        | Scene::Ground
        | Scene::JobBoard
        | Scene::Dungeon => p.fill_rect(48, 80, 160, 32, ROW)?,
    }
    Ok(())
}

/// `frame` with the refused-save bar over its bottom edge, as the placeholder menu draws it.
// shortcut: no text is drawn over the ROM art either, so a failed Continue is a red bar.
fn with_notice(frame: &Frame) -> Frame {
    let mut out = frame.clone();
    for y in NOTICE.1..NOTICE.1 + NOTICE.3 {
        for x in NOTICE.0..NOTICE.0 + NOTICE.2 {
            let i = ((y * SCREEN_WIDTH + x) * 4) as usize;
            out.pixels[i..i + 4].copy_from_slice(&[REFUSED.0, REFUSED.1, REFUSED.2, 255]);
        }
    }
    out
}

/// Copies `frame` to the top screen, one fill per run of equal pixels in a row.
// shortcut: one fill_rect per run, not a texture upload; upgrade when the platform has one (#60).
fn blit(frame: &Frame, p: &mut Painter<'_>) -> Result<(), PlatformError> {
    for y in 0..SCREEN_HEIGHT {
        let mut x = 0;
        while x < SCREEN_WIDTH {
            let c = frame.get(x, y);
            let start = x;
            while x < SCREEN_WIDTH && frame.get(x, y) == c {
                x += 1;
            }
            p.fill_rect(start as i32, y as i32, x - start, 1, Rgb(c[0], c[1], c[2]))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_bar_is_drawn_over_the_title_frame() {
        let frame = Frame::filled([1, 2, 3, 255]);
        let out = with_notice(&frame);
        assert_eq!(out.get(32, 176), [REFUSED.0, REFUSED.1, REFUSED.2, 255]);
        assert_eq!(out.get(223, 183), [REFUSED.0, REFUSED.1, REFUSED.2, 255]);
        assert_eq!(out.get(31, 176), [1, 2, 3, 255]);
        assert_eq!(out.get(32, 184), [1, 2, 3, 255]);
        assert_eq!(
            frame.get(32, 176),
            [1, 2, 3, 255],
            "the source frame is untouched"
        );
    }
}
