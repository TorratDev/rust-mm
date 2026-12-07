//! On-screen text rendering, ROM font loading (`kanji_a` / `fontpal`), and `message_<lang>.str`
//! string lookup and variable substitution for `apps/game` (#696).

use rescue_formats::archive::Archive;
use rescue_formats::font::parse_font;
use rescue_formats::graphics::rgbx_palettes16;
use rescue_formats::portrait::Portrait;
use rescue_formats::text::{Token, decode, parse_str};
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;
use rescue_render::bg::Frame;
use rescue_render::text::{Canvas, Font, LINE_PITCH, LINE_START, draw_glyph};
use rescue_render::ui::{
    TileRect, TileSet, draw_cursor, draw_dialogue_box, draw_fill, draw_marker, draw_menu_frame,
    draw_portrait, portrait_slot,
};
use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};

/// Standard fallback palette matching Blue's dialogue palette (`fontpal` bank 0):
/// 0 = transparent, 1 = window fill, 3 = drop shadow, 4 = cyan, 5 = green, 6 = yellow, 7 = white.
const FALLBACK_PALETTE: [[u8; 4]; 16] = [
    [0, 0, 0, 0],
    [24, 32, 72, 255],
    [208, 64, 64, 255],
    [16, 16, 24, 255],
    [112, 200, 248, 255],
    [104, 224, 120, 255],
    [248, 224, 72, 255],
    [248, 248, 248, 255],
    [184, 184, 200, 255],
    [248, 160, 80, 255],
    [216, 144, 240, 255],
    [160, 216, 240, 255],
    [192, 192, 192, 255],
    [72, 88, 144, 255],
    [120, 144, 200, 255],
    [224, 232, 248, 255],
];

const BOX_BORDER_OUTER: [u8; 4] = [224, 232, 248, 255];
const BOX_BORDER_INNER: [u8; 4] = [72, 88, 144, 255];
const BOX_FILL: [u8; 4] = [20, 28, 64, 255];
const BOX_CURSOR_BG: [u8; 4] = [44, 68, 124, 255];

/// Runtime variable table for Blue's `$` expander (`FUN_0202df1c`, `docs/formats/text.md`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextVars {
    pub monsters: [Option<String>; 10],
    pub active_monster: Option<String>,
    pub items: [Option<String>; 10],
    pub names: [Option<String>; 10],
    pub team: Option<String>,
    pub hero: Option<String>,
    pub numbers: [Option<i32>; 10],
}

impl TextVars {
    /// Builds variable slots pre-populated with hero, partner, and optional team name.
    #[allow(dead_code)]
    #[must_use]
    pub fn with_party(hero: &str, partner: &str, team: Option<&str>) -> Self {
        let mut vars = Self::default();
        vars.set_monster(0, hero);
        vars.set_monster(1, partner);
        vars.set_name(0, hero);
        vars.set_name(1, partner);
        vars.active_monster = Some(hero.to_string());
        vars.hero = Some(hero.to_string());
        vars.team = team.map(str::to_string);
        vars
    }

    pub fn set_monster(&mut self, slot: usize, name: &str) {
        if let Some(entry) = self.monsters.get_mut(slot) {
            *entry = Some(name.to_string());
        }
    }

    #[allow(dead_code)]
    pub fn set_item(&mut self, slot: usize, name: &str) {
        if let Some(entry) = self.items.get_mut(slot) {
            *entry = Some(name.to_string());
        }
    }

    #[allow(dead_code)]
    pub fn set_name(&mut self, slot: usize, name: &str) {
        if let Some(entry) = self.names.get_mut(slot) {
            *entry = Some(name.to_string());
        }
    }

    #[allow(dead_code)]
    pub fn set_number(&mut self, slot: usize, val: i32) {
        if let Some(entry) = self.numbers.get_mut(slot) {
            *entry = Some(val);
        }
    }

    /// Expands `$` placeholders (`$mN`, `$mm`, `$iN`, `$nN`, `$dN`, `$vNW`, `$VNW`, `$t`, `$h`,
    /// `$$`, `$-`) in a single pass.
    #[must_use]
    pub fn expand(&self, template: &str) -> String {
        let bytes = template.as_bytes();
        let mut out = String::with_capacity(template.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != b'$' {
                let ch = template[i..].chars().next().unwrap_or('\0');
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            let Some(&next) = bytes.get(i + 1) else {
                out.push('$');
                break;
            };
            match next {
                b'$' => {
                    out.push('$');
                    i += 2;
                }
                b'-' => {
                    i += 2;
                }
                b'm' if bytes.get(i + 2) == Some(&b'm') => {
                    let val = self
                        .active_monster
                        .as_deref()
                        .or(self.monsters[0].as_deref())
                        .or(self.hero.as_deref());
                    match val {
                        Some(s) => out.push_str(s),
                        None => out.push_str("$mm"),
                    }
                    i += 3;
                }
                b'm' | b'i' | b'n' | b'd' => {
                    if let Some(digit) = bytes.get(i + 2).copied().filter(u8::is_ascii_digit) {
                        let idx = usize::from(digit - b'0');
                        let resolved = match next {
                            b'm' => self.monsters[idx].as_deref().map(str::to_string),
                            b'i' => self.items[idx].as_deref().map(str::to_string),
                            b'n' => self.names[idx].as_deref().map(str::to_string),
                            b'd' => self.numbers[idx].map(|n| n.to_string()),
                            _ => None,
                        };
                        if let Some(s) = resolved {
                            out.push_str(&s);
                        } else {
                            out.push('$');
                            out.push(char::from(next));
                            out.push(char::from(digit));
                        }
                        i += 3;
                    } else {
                        out.push(char::from(next));
                        i += 2;
                    }
                }
                b'v' | b'V' => {
                    if let (Some(idx_b), Some(w_b)) = (
                        bytes.get(i + 2).copied().filter(u8::is_ascii_digit),
                        bytes.get(i + 3).copied().filter(u8::is_ascii_digit),
                    ) {
                        let idx = usize::from(idx_b - b'0');
                        let width = usize::from(w_b - b'0');
                        if let Some(val) = self.numbers[idx] {
                            if next == b'V' {
                                out.push_str(&format!("{val:0width$}"));
                            } else {
                                out.push_str(&format!("{val:width$}"));
                            }
                        } else {
                            out.push('$');
                            out.push(char::from(next));
                            out.push(char::from(idx_b));
                            out.push(char::from(w_b));
                        }
                        i += 4;
                    } else {
                        out.push(char::from(next));
                        i += 2;
                    }
                }
                b't' => {
                    out.push_str(self.team.as_deref().unwrap_or("????"));
                    i += 2;
                }
                b'h' => {
                    let val = self
                        .hero
                        .as_deref()
                        .or(self.names[0].as_deref())
                        .or(self.monsters[0].as_deref());
                    match val {
                        Some(s) => out.push_str(s),
                        None => out.push_str("$h"),
                    }
                    i += 2;
                }
                other => {
                    // Unrecognized `$` + letter prints the letter without `$` (`FUN_0202df1c`).
                    out.push(char::from(other));
                    i += 2;
                }
            }
        }
        out
    }
}

/// Loaded ROM font, dialogue palette, and `message_<lang>.str` string table (or an ASCII fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameText {
    font: Option<Font>,
    palette: [[u8; 4]; 16],
    ui_tiles: Option<TileSet>,
    ui_sprites: Option<TileSet>,
    messages: Vec<String>,
    message_pages: Vec<Vec<String>>,
    lang: String,
}

impl Default for GameText {
    fn default() -> Self {
        Self::fallback()
    }
}

impl GameText {
    /// Headless/no-ROM fallback with the built-in 5×7 ASCII renderer.
    #[must_use]
    pub fn fallback() -> Self {
        Self {
            font: None,
            palette: FALLBACK_PALETTE,
            ui_tiles: None,
            ui_sprites: None,
            messages: Vec::new(),
            message_pages: Vec::new(),
            lang: String::from("e"),
        }
    }

    /// Loads `kanji_a`, `fontpal`, and `message_<lang>.str` (falling back through `e/f/g/i/s`)
    /// from the ROM image.
    pub fn from_rom(rom: &[u8], lang: &str) -> Result<Self, String> {
        let header = Header::parse(rom).map_err(|e| e.to_string())?;
        let fs = Filesystem::parse(rom, &header).map_err(|e| e.to_string())?;
        let file = |name: &str| -> Result<&[u8], String> {
            let entry = fs
                .get(name)
                .ok_or_else(|| format!("{name} is not in the ROM"))?;
            fs.data(rom, entry.id).map_err(|e| e.to_string())
        };

        let sys = file("system.sbin")?;
        let sys_arc = Archive::parse(sys).map_err(|e| e.to_string())?;
        let kanji = sys_arc.get(sys, "kanji_a").map_err(|e| e.to_string())?;
        let glyphs = parse_font(kanji).map_err(|e| e.to_string())?;
        let font = Font::new(glyphs);

        let fontpal_bytes = sys_arc.get(sys, "fontpal").map_err(|e| e.to_string())?;
        let palettes = rgbx_palettes16(fontpal_bytes).map_err(|e| e.to_string())?;
        let mut palette = FALLBACK_PALETTE;
        if let Some(bank0) = palettes.first() {
            palette.copy_from_slice(&bank0[..16]);
        }

        let ui_tiles = sys_arc
            .get(sys, "font")
            .ok()
            .and_then(|font_bytes| TileSet::new(font_bytes, fontpal_bytes).ok());
        let ui_sprites = sys_arc.get(sys, "fontsp").ok().and_then(|sp_bytes| {
            let sp_pal = sys_arc.get(sys, "fontsppa").ok()?;
            TileSet::new(sp_bytes, sp_pal).ok()
        });

        let candidates = [lang, "e", "f", "g", "i", "s"];
        let mut chosen_lang = lang.to_string();
        let mut messages = Vec::new();
        let mut message_pages = Vec::new();
        for code in candidates {
            let path = format!("message_{code}.str");
            if let Some(entry) = fs.get(&path)
                && let Ok(bytes) = fs.data(rom, entry.id)
                && let Ok(raw_list) = parse_str(bytes)
            {
                message_pages = raw_list
                    .iter()
                    .map(|raw| plain_message_pages(raw))
                    .collect();
                messages = raw_list.into_iter().map(plain_message).collect();
                chosen_lang = code.to_string();
                break;
            }
        }

        Ok(Self {
            font: Some(font),
            palette,
            ui_tiles,
            ui_sprites,
            messages,
            message_pages,
            lang: chosen_lang,
        })
    }

    #[must_use]
    pub fn lang(&self) -> &str {
        &self.lang
    }

    #[allow(dead_code)]
    #[must_use]
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Returns message `id` from `message_<lang>.str`, if loaded.
    #[must_use]
    pub fn message(&self, id: usize) -> Option<&str> {
        self.messages.get(id).map(String::as_str)
    }

    /// Returns message `id` split into pages on `#P`/`#p` breaks, if loaded.
    #[must_use]
    pub fn message_pages(&self, id: usize) -> Option<&[String]> {
        self.message_pages.get(id).map(Vec::as_slice)
    }

    /// Decodes raw script/message bytes (Latin-1, `~XX` hex escapes, `#` control codes,
    /// and `$` placeholders) into a display string.
    #[must_use]
    pub fn decode_script_bytes(raw: &[u8]) -> String {
        plain_message(raw)
    }

    /// Resolves `message_<lang>.str` entry `id` (0-based) and expands `$` placeholders.
    #[allow(dead_code)]
    #[must_use]
    pub fn resolve_message(&self, id: usize, vars: &TextVars) -> Option<String> {
        self.message(id).map(|m| vars.expand(m))
    }

    /// Resolves a 1-based retail message ID (`FUN_0201d948`, where 0 reads entry 0)
    /// and expands `$` placeholders.
    #[allow(dead_code)]
    #[must_use]
    pub fn resolve_message_by_id(&self, id: u16, vars: &TextVars) -> Option<String> {
        self.resolve_message(usize::from(id.saturating_sub(1)), vars)
    }

    /// Resolves `message_<lang>.str` entry `id` into `#P`/`#p` pages with `$` placeholders expanded.
    #[allow(dead_code)]
    #[must_use]
    pub fn resolve_message_pages(&self, id: usize, vars: &TextVars) -> Option<Vec<String>> {
        self.message_pages(id)
            .map(|pages| pages.iter().map(|p| vars.expand(p)).collect())
    }

    /// Replaces `$` variable placeholders (`$m0`, `$i0`, `$d0`, `$t`, `$v0`, etc.) in `template`.
    #[allow(dead_code)]
    #[must_use]
    pub fn format_vars(template: &str, vars: &[(&str, &str)]) -> String {
        let mut out = template.to_owned();
        for &(key, val) in vars {
            out = out.replace(key, val);
        }
        out
    }

    /// Renders `text` starting at pixel `(x, y)` onto `frame` using palette colour index `colour`.
    pub fn render_line(&self, frame: &mut Frame, x: i32, y: i32, text: &str, colour: u8) {
        if text.is_empty() {
            return;
        }
        if let Some(font) = &self.font {
            let max_w = usize::try_from(SCREEN_WIDTH as i32 - x).unwrap_or(0);
            if max_w == 0 {
                return;
            }
            let mut canvas = Canvas::new(max_w.min(SCREEN_WIDTH as usize), 14);
            let mut pen_x = 0i32;
            for ch in text.chars() {
                let code = u16::try_from(u32::from(ch)).unwrap_or(b'?' as u16);
                let glyph = font
                    .get(code)
                    .or_else(|| font.get(u16::from(b'?')))
                    .or_else(|| font.get(u16::from(b' ')));
                if let Some(g) = glyph {
                    let adv = draw_glyph(&mut canvas, g, pen_x, 0, colour);
                    pen_x += adv.max(1);
                } else {
                    pen_x += 6;
                }
                if pen_x >= canvas.width as i32 {
                    break;
                }
            }
            for cy in 0..canvas.height {
                let py = y + cy as i32;
                if py < 0 || py >= SCREEN_HEIGHT as i32 {
                    continue;
                }
                for cx in 0..canvas.width {
                    let px = x + cx as i32;
                    if px < 0 || px >= SCREEN_WIDTH as i32 {
                        continue;
                    }
                    let idx = canvas.get(cx, cy) as usize;
                    if idx != 0 {
                        let c = self.palette.get(idx).copied().unwrap_or(self.palette[7]);
                        blend_pixel(frame, px as u32, py as u32, c);
                    }
                }
            }
            return;
        }

        let fg = self
            .palette
            .get(usize::from(colour & 15))
            .copied()
            .unwrap_or(self.palette[7]);
        let shadow = self.palette[3];
        let mut pen_x = x;
        for ch in text.chars() {
            let cols = ascii_5x7(ch);
            for (cx, &bits) in cols.iter().enumerate() {
                for cy in 0..7 {
                    if (bits >> cy) & 1 != 0 {
                        set_pixel(frame, pen_x + cx as i32 + 1, y + cy + 1, shadow);
                        set_pixel(frame, pen_x + cx as i32, y + cy, fg);
                    }
                }
            }
            pen_x += 6;
        }
    }

    /// Returns whether the ROM font is loaded.
    #[must_use]
    pub fn has_rom_font(&self) -> bool {
        self.font.is_some()
    }

    /// Returns the pixel width of `text` in the active font.
    #[must_use]
    pub fn measure_line(&self, text: &str) -> i32 {
        if let Some(font) = &self.font {
            let mut w = 0i32;
            for ch in text.chars() {
                let code = u16::try_from(u32::from(ch)).unwrap_or(b'?' as u16);
                let glyph = font
                    .get(code)
                    .or_else(|| font.get(u16::from(b'?')))
                    .or_else(|| font.get(u16::from(b' ')));
                w += glyph.map_or(6, |g| i32::from(g.width).max(1));
            }
            w
        } else {
            text.chars().count() as i32 * 6
        }
    }

    /// Word-wraps `text` into lines fitting within `max_px` pixels.
    #[must_use]
    pub fn wrap_lines(&self, text: &str, max_px: i32) -> Vec<String> {
        let mut out = Vec::new();
        for raw_line in text.split('\n') {
            if raw_line.is_empty() {
                out.push(String::new());
                continue;
            }
            let mut current = String::new();
            for word in raw_line.split_whitespace() {
                if current.is_empty() {
                    current.push_str(word);
                } else {
                    let candidate = format!("{current} {word}");
                    if self.measure_line(&candidate) <= max_px {
                        current = candidate;
                    } else {
                        out.push(current);
                        current = word.to_owned();
                    }
                }
            }
            if !current.is_empty() {
                out.push(current);
            }
        }
        if out.is_empty() {
            out.push(String::new());
        }
        out
    }

    /// Draws `text` into a dialogue `Canvas` starting at `(x, y)` with `colour`.
    pub fn draw_to_canvas(&self, canvas: &mut Canvas, x: i32, y: i32, text: &str, colour: u8) {
        let Some(font) = &self.font else {
            return;
        };
        let mut pen_x = x;
        for ch in text.chars() {
            let code = u16::try_from(u32::from(ch)).unwrap_or(b'?' as u16);
            let glyph = font
                .get(code)
                .or_else(|| font.get(u16::from(b'?')))
                .or_else(|| font.get(u16::from(b' ')));
            if let Some(g) = glyph {
                let adv = draw_glyph(canvas, g, pen_x, y, colour);
                pen_x += adv.max(1);
            } else {
                pen_x += 6;
            }
            if pen_x >= canvas.width as i32 {
                break;
            }
        }
    }

    /// Draws a portrait in its ROM frame at `slot_pos` (0..=3) if ROM UI tiles are loaded.
    pub fn render_portrait(&self, frame: &mut Frame, portrait: &Portrait, slot_pos: usize) {
        if let Some(tiles) = &self.ui_tiles
            && let Some(slot) = portrait_slot(slot_pos)
        {
            draw_portrait(frame, tiles, portrait, slot);
        }
    }

    /// Draws a dialogue box at the bottom of `frame` with optional `speaker`, `body`,
    /// `portrait`, and `portrait_pos` (0 = left, 3 = right).
    pub fn render_dialogue(
        &self,
        frame: &mut Frame,
        speaker: Option<&str>,
        body: &str,
        portrait: Option<&Portrait>,
        portrait_pos: usize,
    ) {
        if let Some(tiles) = &self.ui_tiles {
            let mut canvas = Canvas::window();
            let mut y = LINE_START.1;
            if let Some(spk) = speaker.filter(|s| !s.is_empty()) {
                let hdr = format!("{spk}:");
                self.draw_to_canvas(&mut canvas, LINE_START.0, y, &hdr, 4);
                y += LINE_PITCH;
            }
            for line in self.wrap_lines(body, 200) {
                if y + LINE_PITCH > canvas.height as i32 - 3 {
                    break;
                }
                self.draw_to_canvas(&mut canvas, LINE_START.0, y, &line, 7);
                y += LINE_PITCH;
            }
            draw_dialogue_box(frame, tiles, &canvas);
            if let Some(p) = portrait
                && let Some(slot) = portrait_slot(portrait_pos)
            {
                draw_portrait(frame, tiles, p, slot);
            }
            if let Some(sprites) = &self.ui_sprites {
                draw_marker(frame, sprites, 120, 171);
            }
            return;
        }

        let mut lines = Vec::new();
        if let Some(spk) = speaker.filter(|s| !s.is_empty()) {
            lines.push(format!("{spk}:"));
        }
        lines.extend(self.wrap_lines(body, 220));
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.render_box(frame, (10, 126, 236, 56), &refs, None);
    }

    /// Draws a framed menu/message window at `rect = (x, y, w, h)` with `lines` and optional
    /// highlighted `cursor` row.
    pub fn render_box(
        &self,
        frame: &mut Frame,
        rect: (i32, i32, i32, i32),
        lines: &[&str],
        cursor: Option<usize>,
    ) {
        let (rx, ry, rw, rh) = rect;
        if rw <= 4 || rh <= 4 {
            return;
        }
        if let Some(tiles) = &self.ui_tiles {
            let col = (rx.max(0) as u32 / 8).min(30);
            let row = (ry.max(0) as u32 / 8).min(22);
            let right = ((rx + rw).max(0) as u32).div_ceil(8).min(32);
            let bottom = ((ry + rh).max(0) as u32).div_ceil(8).min(24);
            let cols = right.saturating_sub(col).max(2).min(32 - col);
            let rows = bottom.saturating_sub(row).max(2).min(24 - row);
            let tile_rect = TileRect {
                col,
                row,
                cols,
                rows,
            };
            draw_fill(frame, tiles, tile_rect);
            draw_menu_frame(frame, tiles, tile_rect);

            let inner_x = (col * 8) as i32 + 6;
            let inner_y = (row * 8) as i32 + 5;
            let pitch = 13i32;
            let max_rows = (((rows * 8) as i32 - 10) / pitch).max(1) as usize;
            let scroll = cursor
                .and_then(|c| c.checked_sub(max_rows.saturating_sub(1)))
                .unwrap_or(0);
            for (row_idx, line) in lines.iter().skip(scroll).take(max_rows).enumerate() {
                let abs_idx = scroll + row_idx;
                let row_y = inner_y + row_idx as i32 * pitch;
                let selected = cursor == Some(abs_idx);
                if selected {
                    if let Some(sprites) = &self.ui_sprites {
                        draw_cursor(frame, sprites, inner_x, row_y + 1);
                    } else {
                        self.render_line(frame, inner_x, row_y, ">", 6);
                    }
                }
                let text_x = if cursor.is_some() {
                    inner_x + 10
                } else {
                    inner_x
                };
                let colour = if selected { 6 } else { 7 };
                self.render_line(frame, text_x, row_y, line, colour);
            }
            return;
        }

        fill_rect_frame(frame, rx, ry, rw, rh, BOX_BORDER_OUTER);
        fill_rect_frame(frame, rx + 1, ry + 1, rw - 2, rh - 2, BOX_BORDER_INNER);
        fill_rect_frame(frame, rx + 2, ry + 2, rw - 4, rh - 4, BOX_FILL);

        let pitch = 13i32;
        let max_rows = ((rh - 8) / pitch).max(0) as usize;
        let scroll = cursor
            .and_then(|c| c.checked_sub(max_rows.saturating_sub(1)))
            .unwrap_or(0);
        for (row_idx, line) in lines.iter().skip(scroll).take(max_rows).enumerate() {
            let abs_idx = scroll + row_idx;
            let row_y = ry + 5 + row_idx as i32 * pitch;
            let selected = cursor == Some(abs_idx);
            if selected {
                fill_rect_frame(frame, rx + 4, row_y - 1, rw - 8, 12, BOX_CURSOR_BG);
                self.render_line(frame, rx + 6, row_y, ">", 6);
            }
            let text_x = if cursor.is_some() { rx + 14 } else { rx + 6 };
            let colour = if selected { 6 } else { 7 };
            self.render_line(frame, text_x, row_y, line, colour);
        }
    }
}

fn plain_message(raw: &[u8]) -> String {
    plain_message_pages(raw).join("\n")
}

fn plain_message_pages(raw: &[u8]) -> Vec<String> {
    let mut pages = Vec::new();
    let mut current = String::new();
    for tok in decode(raw) {
        match tok {
            Token::Text(s) => current.push_str(&s),
            Token::Newline | Token::LineFeed => current.push('\n'),
            Token::PageBreak | Token::PageBreakFlagged => {
                pages.push(std::mem::take(&mut current));
            }
            Token::Var { kind, index } => {
                current.push('$');
                current.push(kind);
                if let Some(idx) = index {
                    current.push(char::from(b'0' + (idx % 10)));
                } else if kind == 'm' {
                    current.push('m');
                }
            }
            Token::Number {
                zero_pad,
                index,
                width,
            } => {
                current.push('$');
                current.push(if zero_pad { 'V' } else { 'v' });
                current.push(char::from(b'0' + (index % 10)));
                current.push(char::from(b'0' + (width % 10)));
            }
            _ => {}
        }
    }
    if !current.is_empty() || pages.is_empty() {
        pages.push(current);
    }
    pages
}

fn set_pixel(frame: &mut Frame, x: i32, y: i32, c: [u8; 4]) {
    if x < 0 || y < 0 || x >= SCREEN_WIDTH as i32 || y >= SCREEN_HEIGHT as i32 {
        return;
    }
    blend_pixel(frame, x as u32, y as u32, c);
}

fn blend_pixel(frame: &mut Frame, x: u32, y: u32, c: [u8; 4]) {
    let idx = ((y * SCREEN_WIDTH + x) * 4) as usize;
    if idx + 4 <= frame.pixels.len() {
        frame.pixels[idx..idx + 4].copy_from_slice(&c);
    }
}

fn fill_rect_frame(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, c: [u8; 4]) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(SCREEN_WIDTH as i32);
    let y1 = (y + h).min(SCREEN_HEIGHT as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            blend_pixel(frame, px as u32, py as u32, c);
        }
    }
}

/// Compact 5×7 bitmap font (column-major LSB-top) for ASCII fallback when no ROM is loaded.
fn ascii_5x7(ch: char) -> [u8; 5] {
    match ch.to_ascii_uppercase() {
        'A' => [0x7E, 0x09, 0x09, 0x09, 0x7E],
        'B' => [0x7F, 0x49, 0x49, 0x49, 0x36],
        'C' => [0x3E, 0x41, 0x41, 0x41, 0x22],
        'D' => [0x7F, 0x41, 0x41, 0x22, 0x1C],
        'E' => [0x7F, 0x49, 0x49, 0x49, 0x41],
        'F' => [0x7F, 0x09, 0x09, 0x09, 0x01],
        'G' => [0x3E, 0x41, 0x49, 0x49, 0x7A],
        'H' => [0x7F, 0x08, 0x08, 0x08, 0x7F],
        'I' => [0x00, 0x41, 0x7F, 0x41, 0x00],
        'J' => [0x20, 0x40, 0x41, 0x3F, 0x01],
        'K' => [0x7F, 0x08, 0x14, 0x22, 0x41],
        'L' => [0x7F, 0x40, 0x40, 0x40, 0x40],
        'M' => [0x7F, 0x02, 0x0C, 0x02, 0x7F],
        'N' => [0x7F, 0x04, 0x08, 0x10, 0x7F],
        'O' => [0x3E, 0x41, 0x41, 0x41, 0x3E],
        'P' => [0x7F, 0x09, 0x09, 0x09, 0x06],
        'Q' => [0x3E, 0x41, 0x51, 0x21, 0x5E],
        'R' => [0x7F, 0x09, 0x19, 0x29, 0x46],
        'S' => [0x46, 0x49, 0x49, 0x49, 0x31],
        'T' => [0x01, 0x01, 0x7F, 0x01, 0x01],
        'U' => [0x3F, 0x40, 0x40, 0x40, 0x3F],
        'V' => [0x1F, 0x20, 0x40, 0x20, 0x1F],
        'W' => [0x3F, 0x40, 0x38, 0x40, 0x3F],
        'X' => [0x63, 0x14, 0x08, 0x14, 0x63],
        'Y' => [0x07, 0x08, 0x70, 0x08, 0x07],
        'Z' => [0x61, 0x51, 0x49, 0x45, 0x43],
        '0' => [0x3E, 0x51, 0x49, 0x45, 0x3E],
        '1' => [0x00, 0x42, 0x7F, 0x40, 0x00],
        '2' => [0x42, 0x61, 0x51, 0x49, 0x46],
        '3' => [0x21, 0x41, 0x45, 0x4B, 0x31],
        '4' => [0x18, 0x14, 0x12, 0x7F, 0x10],
        '5' => [0x27, 0x45, 0x45, 0x45, 0x39],
        '6' => [0x3C, 0x4A, 0x49, 0x49, 0x30],
        '7' => [0x01, 0x71, 0x09, 0x05, 0x03],
        '8' => [0x36, 0x49, 0x49, 0x49, 0x36],
        '9' => [0x06, 0x49, 0x49, 0x29, 0x1E],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x60, 0x60, 0x00, 0x00],
        ',' => [0x00, 0x50, 0x30, 0x00, 0x00],
        ':' => [0x00, 0x36, 0x36, 0x00, 0x00],
        ';' => [0x00, 0x56, 0x36, 0x00, 0x00],
        '!' => [0x00, 0x00, 0x5F, 0x00, 0x00],
        '?' => [0x02, 0x01, 0x51, 0x09, 0x06],
        '-' => [0x08, 0x08, 0x08, 0x08, 0x08],
        '+' => [0x08, 0x08, 0x3E, 0x08, 0x08],
        '/' => [0x20, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x41, 0x22, 0x14, 0x08, 0x00],
        '<' => [0x08, 0x14, 0x22, 0x41, 0x00],
        '[' => [0x00, 0x7F, 0x41, 0x41, 0x00],
        ']' => [0x00, 0x41, 0x41, 0x7F, 0x00],
        '(' => [0x00, 0x1C, 0x22, 0x41, 0x00],
        ')' => [0x00, 0x41, 0x22, 0x1C, 0x00],
        '\'' => [0x00, 0x05, 0x03, 0x00, 0x00],
        '"' => [0x00, 0x07, 0x00, 0x07, 0x00],
        _ => [0x55, 0x2A, 0x55, 0x2A, 0x55],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_vars_replaces_placeholders() {
        let formatted = GameText::format_vars(
            "$m0 used $i0 on floor $v0!",
            &[("$m0", "Pikachu"), ("$i0", "Oran Berry"), ("$v0", "3")],
        );
        assert_eq!(formatted, "Pikachu used Oran Berry on floor 3!");
    }

    #[test]
    fn render_line_and_box_draw_visible_pixels() {
        let text = GameText::fallback();
        let mut frame = Frame::filled([0, 0, 0, 255]);
        text.render_line(&mut frame, 8, 8, "PIKACHU", 7);
        let lit = frame.pixels.chunks_exact(4).filter(|p| p[0] > 200).count();
        assert!(lit > 10, "expected foreground glyph pixels, got {lit}");

        let mut box_frame = Frame::filled([0, 0, 0, 255]);
        text.render_box(
            &mut box_frame,
            (8, 8, 120, 48),
            &["Use", "Give", "Throw"],
            Some(1),
        );
        assert_eq!(box_frame.get(8, 8), BOX_BORDER_OUTER);
        assert_eq!(box_frame.get(9, 9), BOX_BORDER_INNER);
        assert_eq!(box_frame.get(10, 10), BOX_FILL);
        assert_eq!(box_frame.get(12, 5 + 8 + 13 - 1), BOX_CURSOR_BG);
        let highlighted_text = box_frame
            .pixels
            .chunks_exact(4)
            .filter(|p| p[0] > 230 && p[2] < 100)
            .count();
        assert!(highlighted_text > 5);
    }

    #[test]
    fn wrap_lines_splits_long_text_within_width() {
        let text = GameText::fallback();
        let lines = text.wrap_lines("Hello world this is a long sentence\nNext line", 72);
        assert!(lines.len() >= 3, "expected wrapping, got {lines:?}");
        assert_eq!(lines.last().map(String::as_str), Some("Next line"));
        for line in &lines {
            assert!(
                text.measure_line(line) <= 72,
                "line {line:?} exceeded 72px: {}",
                text.measure_line(line)
            );
        }
    }

    #[test]
    fn plain_message_pages_splits_page_breaks_and_preserves_vars() {
        let raw = b"Page one\nline two#PPage two for $m0!#pPage three $mm $v03 $V12";
        let pages = plain_message_pages(raw);
        assert_eq!(
            pages,
            vec![
                "Page one\nline two",
                "Page two for $m0!",
                "Page three $mm $v03 $V12"
            ]
        );
        assert_eq!(
            plain_message(raw),
            "Page one\nline two\nPage two for $m0!\nPage three $mm $v03 $V12"
        );
    }

    #[test]
    fn text_vars_expands_all_placeholders_without_double_substitution() {
        let mut vars = TextVars::with_party("Pikachu", "Charmander", Some("Pokepals"));
        vars.set_item(0, "Oran Berry");
        vars.set_number(0, 7);
        vars.set_number(1, 42);

        let expanded = vars
            .expand("$m0/$n0 ($mm) & $m1/$n1 of $t used $i0: floor $d0 [$v03|$V14] $$100$-! ($h)");
        assert_eq!(
            expanded,
            "Pikachu/Pikachu (Pikachu) & Charmander/Charmander of Pokepals used Oran Berry: floor 7 [  7|0042] $100! (Pikachu)"
        );

        let mut empty = TextVars::default();
        empty.set_monster(0, "$m1");
        empty.set_monster(1, "Mudkip");
        assert_eq!(empty.expand("$m0 $t $m9"), "$m1 ???? $m9");
    }

    #[test]
    fn decode_script_bytes_and_resolve_message_work() {
        let decoded = GameText::decode_script_bytes(b"Caf\xE9~27s #C4team $t#R");
        assert_eq!(decoded, "Café's team $t");

        let mut text = GameText::fallback();
        text.messages = vec!["First $m0".to_string(), "Second $d0".to_string()];
        text.message_pages = vec![
            vec!["First $m0".to_string()],
            vec!["Second $d0".to_string()],
        ];
        let mut vars = TextVars::with_party("Eevee", "Squirtle", None);
        vars.set_number(0, 5);
        assert_eq!(
            text.resolve_message(0, &vars).as_deref(),
            Some("First Eevee")
        );
        assert_eq!(
            text.resolve_message_by_id(0, &vars).as_deref(),
            Some("First Eevee")
        );
        assert_eq!(
            text.resolve_message_by_id(2, &vars).as_deref(),
            Some("Second 5")
        );
        assert_eq!(
            text.resolve_message_pages(1, &vars),
            Some(vec!["Second 5".to_string()])
        );
    }
}
