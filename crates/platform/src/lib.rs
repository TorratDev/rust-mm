//! SDL3 platform layer: window, input, audio output, timing.
//!
//! Only this crate and `apps/*` may depend on SDL3 (see scripts/check-deps.sh).
//!
//! [`run`] opens a window, pumps events, translates keyboard and gamepad input
//! into [`InputEvent`]s and DS buttons (with the bindings from the settings file),
//! turns a left click on the bottom screen into DS touch coordinates, advances the
//! game in fixed ticks and draws the two 256x192 DS screens into offscreen textures
//! that are composited into the window at an integer scale.

pub mod audio;
pub mod config;
pub mod input;
pub mod layout;
pub mod settings;
pub mod timing;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Instant;

use rescue_render::screens::{ArrangedLayout, Arrangement};
use rescue_render::{SCREEN_HEIGHT, SCREEN_WIDTH};
use sdl3::event::Event;
use sdl3::gamepad::Gamepad;
use sdl3::mouse::MouseButton;
use sdl3::pixels::{Color, PixelFormat};
use sdl3::render::{BlendMode, FRect, ScaleMode, Texture, WindowCanvas};
use sdl3::video::FullscreenType;

pub use config::UserConfig;
pub use input::{ButtonState, DsButton, InputEvent};
pub use layout::Screen;
pub use settings::WindowSettings;
pub use timing::{FixedTimestep, TICKS_PER_SECOND};

/// Version of the SDL3 library linked into the binary.
pub fn sdl_version() -> String {
    sdl3::version::version().to_string()
}

/// An error from SDL or the platform layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformError(String);

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlatformError {}

/// Turns any displayable SDL error into a [`PlatformError`] with context.
fn ctx<E: fmt::Display>(what: &'static str) -> impl FnOnce(E) -> PlatformError {
    move |e| PlatformError(format!("{what}: {e}"))
}

/// Window and loop settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Window title.
    pub title: String,
    /// Where to load and save the user configuration (`config.toml`). `None` neither
    /// reads nor writes any file.
    pub config_path: Option<PathBuf>,
    /// Active user configuration (window, audio, input, log, ROM path).
    pub user: UserConfig,
    /// Stop after this many logic ticks (for headless runs). `None` runs until quit.
    pub tick_limit: Option<u64>,
    /// Tick at the DS frame rate (about 59.8261 Hz) instead of a flat 60 Hz.
    pub ds_rate: bool,
    /// Fast-forward multiplier (1 is normal speed).
    pub speed: u32,
    /// Start paused; use the debug keys below to step.
    pub start_paused: bool,
    /// Optional `SDAT` sound archive bytes (`sound.sbin`) for native DS audio.
    pub sdat: Option<Vec<u8>>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            title: String::from("rescue"),
            config_path: None,
            user: UserConfig::default(),
            tick_limit: None,
            ds_rate: false,
            speed: 1,
            start_paused: false,
            sdat: None,
        }
    }
}

/// Whether the loop keeps running after a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Quit,
}

/// An RGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl From<Rgb> for Color {
    fn from(c: Rgb) -> Color {
        Color::RGB(c.0, c.1, c.2)
    }
}

/// Byte length of a full `256x192` RGBA8 screen buffer.
const SCREEN_RGBA_BYTES: usize = (SCREEN_WIDTH * SCREEN_HEIGHT * 4) as usize;

fn validate_rgba_len(len: usize) -> Result<(), PlatformError> {
    if len != SCREEN_RGBA_BYTES {
        return Err(PlatformError(format!(
            "blit_rgba: expected {SCREEN_RGBA_BYTES} bytes ({SCREEN_WIDTH}x{SCREEN_HEIGHT}x4), got {len}"
        )));
    }
    Ok(())
}

/// Internal abstraction so [`Painter`] keeps a single lifetime `'a` while borrowing a
/// `Texture<'r>` created from `WindowCanvas::texture_creator()`.
trait RgbaUploader {
    fn blit_to(&mut self, canvas: &mut WindowCanvas, pixels: &[u8]) -> Result<(), PlatformError>;
}

impl RgbaUploader for Texture<'_> {
    fn blit_to(&mut self, canvas: &mut WindowCanvas, pixels: &[u8]) -> Result<(), PlatformError> {
        validate_rgba_len(pixels.len())?;
        self.update(None, pixels, (SCREEN_WIDTH * 4) as usize)
            .map_err(ctx("blit_rgba update"))?;
        canvas.copy(self, None, None).map_err(ctx("blit_rgba copy"))
    }
}

/// Minimal drawing interface for one 256x192 screen, in screen pixels.
pub struct Painter<'a> {
    canvas: &'a mut WindowCanvas,
    upload: &'a mut dyn RgbaUploader,
}

impl Painter<'_> {
    /// Fills the whole screen with `colour`.
    pub fn clear(&mut self, colour: Rgb) {
        self.canvas.set_draw_color(colour);
        self.canvas.clear();
    }

    /// Fills a rectangle with `colour`.
    pub fn fill_rect(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        colour: Rgb,
    ) -> Result<(), PlatformError> {
        self.canvas.set_draw_color(colour);
        self.canvas
            .fill_rect(FRect::new(x as f32, y as f32, w as f32, h as f32))
            .map_err(ctx("fill_rect"))
    }

    /// Uploads a full `256x192` RGBA8 pixel buffer (`256 * 192 * 4` bytes, row-major)
    /// into the current screen via a reusable streaming texture.
    pub fn blit_rgba(&mut self, pixels: &[u8]) -> Result<(), PlatformError> {
        self.upload.blit_to(self.canvas, pixels)
    }
}

/// The game side of the loop.
pub trait Game {
    /// Called for every translated input event, before the tick that sees it.
    fn on_input(&mut self, event: &InputEvent);
    /// Called for a left press on the bottom screen, as DS pixel coordinates (`x` 0..=255,
    /// `y` 0..=191). Presses elsewhere are not reported. Default: ignored.
    fn on_touch(&mut self, _x: u8, _y: u8) {}
    /// Advances the game by one fixed tick, with the DS buttons currently held.
    fn tick(&mut self, buttons: ButtonState) -> Flow;
    /// Draws one screen.
    fn draw(&mut self, screen: Screen, painter: &mut Painter<'_>) -> Result<(), PlatformError>;
    /// Returns updated user configuration if the game changed settings in-game.
    fn take_config_change(&mut self) -> Option<UserConfig> {
        None
    }
    /// Drains any pending audio commands emitted by the game. Default: no-op.
    fn drain_audio(&mut self, _out: &mut Vec<audio::AudioCommand>) {}
}

/// What happened during [`run`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunStats {
    /// Logic ticks run.
    pub ticks: u64,
    /// Frames presented.
    pub frames: u64,
    /// Gamepads attached at start-up.
    pub gamepads_at_start: usize,
    /// Average `tick + draw` time per presented frame, in microseconds.
    pub avg_frame_us: u64,
    /// 99th-percentile `tick + draw` time per presented frame (100 us buckets), in microseconds.
    pub p99_frame_us: u64,
    /// Maximum `tick + draw` time observed for a single frame, in microseconds.
    pub max_frame_us: u64,
}

/// Fixed-bucket microsecond histogram (100 us per bucket up to 50 ms, plus overflow).
struct FrameHistogram {
    buckets: [u64; 502],
    count: u64,
    sum_us: u128,
    max_us: u64,
}

impl FrameHistogram {
    fn new() -> Self {
        Self {
            buckets: [0; 502],
            count: 0,
            sum_us: 0,
            max_us: 0,
        }
    }

    fn record(&mut self, us: u64) {
        let idx = ((us / 100) as usize).min(self.buckets.len() - 1);
        self.buckets[idx] += 1;
        self.count += 1;
        self.sum_us += u128::from(us);
        self.max_us = self.max_us.max(us);
    }

    fn summary(&self) -> (u64, u64, u64) {
        if self.count == 0 {
            return (0, 0, 0);
        }
        let avg = (self.sum_us / u128::from(self.count)) as u64;
        let target = (self.count * 99).div_ceil(100);
        let mut seen = 0u64;
        let mut p99 = self.max_us;
        for (i, &c) in self.buckets.iter().enumerate() {
            seen += c;
            if seen >= target {
                p99 = if i == self.buckets.len() - 1 {
                    self.max_us
                } else {
                    (i as u64 + 1) * 100
                };
                break;
            }
        }
        (avg, p99, self.max_us)
    }
}

/// Window size in pixels for a given scale and gap.
fn window_size_for(scale: u32, gap: u32) -> (u32, u32) {
    let scale = scale.max(1);
    (SCREEN_WIDTH * scale, (2 * SCREEN_HEIGHT + gap) * scale)
}

/// Whether a window of `size` at `pos` overlaps any display, given as `(x, y, w, h)` bounds.
fn position_is_visible(
    pos: (i32, i32),
    size: (u32, u32),
    displays: &[(i32, i32, u32, u32)],
) -> bool {
    let (x, y) = (i64::from(pos.0), i64::from(pos.1));
    displays.iter().any(|&(dx, dy, dw, dh)| {
        let (dx, dy) = (i64::from(dx), i64::from(dy));
        x < dx + i64::from(dw)
            && dx < x + i64::from(size.0)
            && y < dy + i64::from(dh)
            && dy < y + i64::from(size.1)
    })
}

/// Opens the window and runs the event/tick/draw loop until the window is closed,
/// Escape is pressed, the game returns [`Flow::Quit`], or `config.tick_limit` ticks
/// have run (frames, while paused). Debug keys: F5 pause, F6 step, Tab held fast-forward.
/// Configuration is read from `config.user` and saved to `config.config_path` on change/exit.
pub fn run(config: &Config, game: &mut dyn Game) -> Result<RunStats, PlatformError> {
    let mut user = config.user.clone();
    sdl3::hint::set(
        "SDL_RENDER_VSYNC",
        if user.window.vsync { "1" } else { "0" },
    );

    let sdl = sdl3::init().map_err(ctx("SDL init"))?;
    let video = sdl.video().map_err(ctx("video subsystem"))?;
    let gamepads = sdl.gamepad().map_err(ctx("gamepad subsystem"))?;
    let gamepads_at_start = gamepads.gamepads().map_err(ctx("list gamepads"))?.len();

    let audio = match audio::AudioOutput::open_with_device(
        &sdl,
        audio::Placeholder::Silence,
        user.audio.device.as_deref(),
    ) {
        Ok(a) => {
            a.set_master_volume(user.audio.master);
            a.set_bgm_volume(user.audio.bgm);
            a.set_sfx_volume(user.audio.sfx);
            if let Some(sdat) = config.sdat.as_ref() {
                match a.load_sdat(sdat.clone()) {
                    Ok(()) => tracing::info!("loaded SDAT audio archive ({} bytes)", sdat.len()),
                    Err(e) => tracing::warn!("could not load SDAT audio archive: {e}"),
                }
            }
            Some(a)
        }
        Err(e) => {
            tracing::warn!("audio disabled: {e}");
            None
        }
    };

    let (width, height) = user
        .window
        .size
        .unwrap_or_else(|| window_size_for(user.window.scale, user.window.gap));
    let mut arrangement = user.window.arrangement.unwrap_or_default();
    let mut fullscreen = user.window.fullscreen;
    let mut windowed_size = (width, height);
    // A saved position is used only while it still lands on a connected display.
    let bounds: Vec<(i32, i32, u32, u32)> = video
        .displays()
        .unwrap_or_default()
        .iter()
        .filter_map(|d| d.get_bounds().ok())
        .map(|r| (r.x(), r.y(), r.width(), r.height()))
        .collect();
    let start_pos = user
        .window
        .position
        .filter(|&p| position_is_visible(p, (width, height), &bounds));
    let mut windowed_pos = start_pos;
    let mut builder = video.window(&config.title, width, height);
    builder.resizable();
    match start_pos {
        Some((x, y)) => builder.position(x, y),
        None => builder.position_centered(),
    };
    if fullscreen {
        builder.fullscreen();
    }
    let window = builder.build().map_err(ctx("create window"))?;
    let mut canvas = window.into_canvas();
    let creator = canvas.texture_creator();
    let mut top = creator
        .create_texture_target(None, SCREEN_WIDTH, SCREEN_HEIGHT)
        .map_err(ctx("top screen texture"))?;
    let mut bottom = creator
        .create_texture_target(None, SCREEN_WIDTH, SCREEN_HEIGHT)
        .map_err(ctx("bottom screen texture"))?;
    top.set_scale_mode(ScaleMode::Nearest);
    bottom.set_scale_mode(ScaleMode::Nearest);
    let mut upload = creator
        .create_texture_streaming(PixelFormat::RGBA32, SCREEN_WIDTH, SCREEN_HEIGHT)
        .map_err(ctx("upload screen texture"))?;
    upload.set_scale_mode(ScaleMode::Nearest);
    upload.set_blend_mode(BlendMode::None);

    let mut events = sdl.event_pump().map_err(ctx("event pump"))?;
    // Open pads stay open while they are in this map; SDL sends GamepadAdded for
    // pads already connected at start-up, so this also covers those.
    let mut open_pads: BTreeMap<u32, Gamepad> = BTreeMap::new();
    let mut buttons = ButtonState::default();
    let mut bindings = user.input.clone();
    let mut timestep = if config.ds_rate {
        FixedTimestep::ds(5)
    } else {
        FixedTimestep::from_rate(TICKS_PER_SECOND, 5)
    };
    let base_speed = config.speed.max(1);
    timestep.set_speed(base_speed);
    timestep.set_paused(config.start_paused);
    let mut stats = RunStats {
        ticks: 0,
        frames: 0,
        gamepads_at_start,
        avg_frame_us: 0,
        p99_frame_us: 0,
        max_frame_us: 0,
    };
    let mut hist = FrameHistogram::new();
    let mut audio_cmds = Vec::new();
    let mut last = Instant::now();

    'main: loop {
        for event in events.poll_iter() {
            // A left press on the bottom screen is a DS touch, not an InputEvent.
            if let Event::MouseButtonDown {
                mouse_btn: MouseButton::Left,
                x,
                y,
                ..
            } = event
            {
                if let Some((tx, ty)) = touch_point(&canvas, arrangement, user.window.gap, x, y) {
                    game.on_touch(tx, ty);
                }
                continue;
            }
            let translated = match event {
                Event::Quit { .. } => break 'main,
                Event::KeyDown {
                    scancode: Some(sc),
                    repeat: false,
                    ..
                } if input::is_quit_scancode(sc) => break 'main,
                // Reserved debug keys: handled here so the Game trait stays unchanged.
                Event::KeyDown {
                    scancode: Some(sc),
                    repeat: false,
                    ..
                } if debug_key(sc).is_some() => {
                    match debug_key(sc) {
                        Some(DebugKey::Pause) => {
                            timestep.set_paused(!timestep.is_paused());
                        }
                        Some(DebugKey::Step) => timestep.request_step(),
                        Some(DebugKey::FastForward) => {
                            timestep.set_speed(base_speed.max(HELD_FAST_FORWARD));
                        }
                        None => {}
                    }
                    None
                }
                Event::KeyUp {
                    scancode: Some(sc), ..
                } if debug_key(sc) == Some(DebugKey::FastForward) => {
                    timestep.set_speed(base_speed);
                    None
                }
                // Reserved window keys: F11 fullscreen, F10 next arrangement.
                Event::KeyDown {
                    scancode: Some(sc),
                    repeat: false,
                    ..
                } if WINDOW_SCANCODES.contains(&sc) => {
                    if sc == WINDOW_SCANCODES[0] {
                        fullscreen = !fullscreen;
                        if let Err(e) = canvas.window_mut().set_fullscreen(fullscreen) {
                            tracing::warn!("could not change fullscreen: {e}");
                            fullscreen = !fullscreen;
                        }
                        user.window.fullscreen = fullscreen;
                    } else {
                        arrangement = arrangement.next();
                        user.window.arrangement = Some(arrangement);
                    }
                    None
                }
                Event::KeyDown {
                    scancode: Some(sc),
                    repeat: false,
                    ..
                } => Some(key_event(&bindings, sc, true)),
                Event::KeyUp {
                    scancode: Some(sc), ..
                } => Some(key_event(&bindings, sc, false)),
                Event::GamepadButtonDown { which, button, .. } => {
                    Some(pad_event(&bindings, which.raw(), button, true))
                }
                Event::GamepadButtonUp { which, button, .. } => {
                    Some(pad_event(&bindings, which.raw(), button, false))
                }
                Event::GamepadAdded { which, .. } => match gamepads.open(which) {
                    Ok(pad) => {
                        let name = pad.name().unwrap_or_else(|| String::from("(unnamed)"));
                        open_pads.insert(which.raw(), pad);
                        Some(InputEvent::GamepadAdded {
                            pad: which.raw(),
                            name,
                        })
                    }
                    Err(e) => {
                        tracing::warn!("could not open gamepad {which}: {e}");
                        None
                    }
                },
                Event::GamepadRemoved { which, .. } => {
                    open_pads.remove(&which.raw());
                    Some(InputEvent::GamepadRemoved { pad: which.raw() })
                }
                _ => None,
            };
            if let Some(ev) = translated {
                match &ev {
                    InputEvent::Key {
                        button: Some(b),
                        pressed,
                        ..
                    }
                    | InputEvent::GamepadButton {
                        button: Some(b),
                        pressed,
                        ..
                    } => buttons.set(*b, *pressed),
                    _ => {}
                }
                game.on_input(&ev);
            }
        }

        let now = Instant::now();
        let steps = timestep.advance(now - last);
        last = now;
        let work_start = Instant::now();
        for _ in 0..steps {
            let flow = game.tick(buttons);
            stats.ticks += 1;
            if let Some(a) = audio.as_ref() {
                audio_cmds.clear();
                game.drain_audio(&mut audio_cmds);
                for cmd in audio_cmds.drain(..) {
                    a.apply(cmd);
                }
            }
            if let Some(new_cfg) = game.take_config_change() {
                arrangement = new_cfg.window.arrangement.unwrap_or_default();
                if new_cfg.window.fullscreen != fullscreen {
                    if let Err(e) = canvas
                        .window_mut()
                        .set_fullscreen(new_cfg.window.fullscreen)
                    {
                        tracing::warn!("could not change fullscreen: {e}");
                    } else {
                        fullscreen = new_cfg.window.fullscreen;
                    }
                }
                if new_cfg.window.scale != user.window.scale && !fullscreen {
                    let (rw, rh) = window_size_for(new_cfg.window.scale, new_cfg.window.gap);
                    if let Err(e) = canvas.window_mut().set_size(rw, rh) {
                        tracing::warn!("could not resize window: {e}");
                    } else {
                        windowed_size = (rw, rh);
                    }
                }
                if new_cfg.window.vsync != user.window.vsync {
                    let v = if new_cfg.window.vsync { 1 } else { 0 };
                    sdl3::hint::set("SDL_RENDER_VSYNC", if v == 1 { "1" } else { "0" });
                    // SAFETY: `canvas.raw()` returns a valid `SDL_Renderer` pointer owned by `canvas`.
                    unsafe {
                        sdl3::sys::render::SDL_SetRenderVSync(canvas.raw(), v);
                    }
                }
                if let Some(a) = audio.as_ref() {
                    a.set_master_volume(new_cfg.audio.master);
                    a.set_bgm_volume(new_cfg.audio.bgm);
                    a.set_sfx_volume(new_cfg.audio.sfx);
                }
                bindings = new_cfg.input.clone();
                user = new_cfg;
                if let Some(path) = &config.config_path
                    && let Err(e) = user.save(path)
                {
                    tracing::warn!("could not save {}: {e}", path.display());
                }
            }
            if flow == Flow::Quit || config.tick_limit.is_some_and(|n| stats.ticks >= n) {
                break 'main;
            }
        }

        for (screen, texture) in [(Screen::Top, &mut top), (Screen::Bottom, &mut bottom)] {
            let mut result = Ok(());
            canvas
                .with_texture_canvas(texture, |c| {
                    result = game.draw(
                        screen,
                        &mut Painter {
                            canvas: c,
                            upload: &mut upload,
                        },
                    );
                })
                .map_err(ctx("draw screen"))?;
            result?;
        }

        let (w, h) = canvas.output_size().map_err(ctx("output size"))?;
        if !fullscreen && canvas.window().fullscreen_state() == FullscreenType::Off {
            windowed_size = canvas.window().size();
            windowed_pos = Some(canvas.window().position());
        }
        let layout = ArrangedLayout::new(arrangement, w, h, user.window.gap);
        canvas.set_draw_color(Color::RGB(0, 0, 0));
        canvas.clear();
        for (screen, texture) in [(Screen::Top, &top), (Screen::Bottom, &bottom)] {
            let Some(r) = layout.rect(screen) else {
                continue;
            };
            let dst = FRect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32);
            canvas
                .copy(texture, None, dst)
                .map_err(ctx("composite screen"))?;
        }
        canvas.present();
        stats.frames += 1;
        let frame_us = work_start.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
        hist.record(frame_us);
        if stats.frames.is_multiple_of(600) {
            let (avg, p99, max) = hist.summary();
            tracing::debug!(
                frames = stats.frames,
                avg_frame_us = avg,
                p99_frame_us = p99,
                max_frame_us = max,
                "frame timing"
            );
        }
        // Paused, no ticks run, so a headless limit counts presented frames instead.
        if timestep.is_paused() && config.tick_limit.is_some_and(|n| stats.frames >= n) {
            break 'main;
        }

        std::thread::sleep(timestep.time_until_next());
    }

    let (avg, p99, max) = hist.summary();
    stats.avg_frame_us = avg;
    stats.p99_frame_us = p99;
    stats.max_frame_us = max;

    if let Some(path) = &config.config_path {
        user.window.arrangement = Some(arrangement);
        user.window.size = Some(windowed_size);
        user.window.position = windowed_pos;
        user.window.fullscreen = fullscreen;
        if let Err(e) = user.save(path) {
            tracing::warn!("could not save {}: {e}", path.display());
        }
    }
    Ok(stats)
}

/// Debug timing keys, reserved by the platform loop (never sent to the game).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DebugKey {
    /// F5: toggle pause.
    Pause,
    /// F6: run one tick while paused.
    Step,
    /// Tab (held): fast-forward.
    FastForward,
}

/// Fast-forward multiplier while Tab is held (at least the configured speed).
const HELD_FAST_FORWARD: u32 = 4;

/// Keys reserved for the debug timing controls, in [`DebugKey`] order (pause, step,
/// fast-forward). The loop handles them before DS input, so key rebinding (#63) must
/// reject these keys: a binding on one would be swallowed silently.
pub const DEBUG_SCANCODES: [sdl3::keyboard::Scancode; 3] = [
    sdl3::keyboard::Scancode::F5,
    sdl3::keyboard::Scancode::F6,
    sdl3::keyboard::Scancode::Tab,
];

/// Keys reserved for the window controls: F11 toggles borderless fullscreen, F10 cycles the
/// screen arrangement. Handled before DS input, so rebinding (#63) must reject them too.
pub const WINDOW_SCANCODES: [sdl3::keyboard::Scancode; 2] =
    [sdl3::keyboard::Scancode::F11, sdl3::keyboard::Scancode::F10];

/// The debug timing key for `scancode`, if it is one.
fn debug_key(scancode: sdl3::keyboard::Scancode) -> Option<DebugKey> {
    let [pause, step, fast_forward] = DEBUG_SCANCODES;
    match scancode {
        s if s == pause => Some(DebugKey::Pause),
        s if s == step => Some(DebugKey::Step),
        s if s == fast_forward => Some(DebugKey::FastForward),
        _ => None,
    }
}

fn key_event(
    bindings: &input::Bindings,
    scancode: sdl3::keyboard::Scancode,
    pressed: bool,
) -> InputEvent {
    InputEvent::Key {
        key: scancode.name().to_owned(),
        button: bindings.button_for_scancode(scancode),
        pressed,
    }
}

fn pad_event(
    bindings: &input::Bindings,
    pad: u32,
    button: sdl3::gamepad::Button,
    pressed: bool,
) -> InputEvent {
    InputEvent::GamepadButton {
        pad,
        name: button.string(),
        button: bindings.button_for_gamepad(button),
        pressed,
    }
}

/// The DS pixel under a left click at window point (`x`, `y`), if it is on the bottom screen.
fn touch_point(
    canvas: &WindowCanvas,
    arrangement: Arrangement,
    gap: u32,
    x: f32,
    y: f32,
) -> Option<(u8, u8)> {
    let (ww, wh) = canvas.window().size();
    let (dw, dh) = canvas.output_size().ok()?;
    if ww == 0 || wh == 0 {
        return None;
    }
    let px = window_to_drawable(x, ww, dw);
    let py = window_to_drawable(y, wh, dh);
    layout::bottom_touch(arrangement, dw, dh, gap, px, py)
}

/// Converts a window coordinate (points) to a drawable pixel. The two differ on high-DPI
/// displays, and the layout is drawn in drawable pixels.
fn window_to_drawable(p: f32, window: u32, drawable: u32) -> i32 {
    (f64::from(p) * f64::from(drawable) / f64::from(window)).floor() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_points_scale_to_drawable_pixels() {
        assert_eq!(window_to_drawable(10.0, 512, 512), 10);
        assert_eq!(window_to_drawable(10.5, 512, 512), 10);
        // A 2x display: one point is two pixels.
        assert_eq!(window_to_drawable(10.5, 512, 1024), 21);
        assert_eq!(window_to_drawable(-1.0, 512, 512), -1);
    }

    #[test]
    fn debug_keys_do_not_collide_with_game_input() {
        let bindings = input::Bindings::default();
        for sc in DEBUG_SCANCODES {
            assert!(debug_key(sc).is_some());
            assert_eq!(bindings.button_for_scancode(sc), None, "{sc:?}");
            assert!(!input::is_quit_scancode(sc), "{sc:?}");
        }
    }

    #[test]
    fn window_keys_do_not_collide_with_game_or_debug_input() {
        let bindings = input::Bindings::default();
        for sc in WINDOW_SCANCODES {
            assert_eq!(bindings.button_for_scancode(sc), None, "{sc:?}");
            assert!(!input::is_quit_scancode(sc), "{sc:?}");
            assert!(debug_key(sc).is_none(), "{sc:?}");
        }
    }

    #[test]
    fn saved_position_must_overlap_a_display() {
        let displays = [(0, 0, 1920, 1080), (1920, 0, 1280, 1024)];
        let size = (512, 768);
        assert!(position_is_visible((100, 100), size, &displays));
        assert!(position_is_visible((2500, 300), size, &displays));
        // Partly off the edge still overlaps; fully past it does not.
        assert!(position_is_visible((-400, 10), size, &displays));
        assert!(!position_is_visible((-512, 10), size, &displays));
        assert!(!position_is_visible((50000, -40000), size, &displays));
        assert!(!position_is_visible((3200, 0), size, &displays));
        assert!(!position_is_visible((0, 0), size, &[]));
    }

    #[test]
    fn window_size_includes_the_gap_at_scale() {
        assert_eq!(window_size_for(2, 0), (512, 768));
        assert_eq!(window_size_for(2, 8), (512, 784));
        assert_eq!(window_size_for(0, 8), (256, 392));
    }

    #[test]
    fn default_gap_is_zero() {
        assert_eq!(Config::default().user.window.gap, 0);
    }

    #[test]
    fn validate_rgba_len_accepts_exact_screen_buffer() {
        assert_eq!(validate_rgba_len(SCREEN_RGBA_BYTES), Ok(()));
        assert!(validate_rgba_len(0).is_err());
        assert!(validate_rgba_len(SCREEN_RGBA_BYTES - 1).is_err());
        assert!(validate_rgba_len(SCREEN_RGBA_BYTES + 1).is_err());
    }
}
