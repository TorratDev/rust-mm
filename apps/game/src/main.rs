//! Main game executable.
//!
//! Boot flow (#69): the ROM check (`boot`), then splash, title and the main menu (`scene`),
//! driven by `app`. Drawing is placeholder blocks for now (`draw`); the original art and
//! text are not loaded yet. Logs keyboard and gamepad input to stdout.
//!
//! Usage: `rescue [--frames N] [--scale N] [--gap N] [--layout NAME] [--ff N] [--pause]`, plus
//! the dungeon options (`--dungeon`, `--floor`, `--seed`, `--species`; see `USAGE`). `--frames`
//! (or the `RESCUE_FRAMES` environment variable) stops after N logic ticks, for headless runs
//! in CI.

mod app;
mod boot;
mod campaign;
mod campaign_art;
mod combat;
mod diag;
mod draw;
mod dungeon;
mod ground;
mod input;
mod item_menu;
mod items;
mod job_board;
mod menus;
mod options;
mod save;
mod scene;
mod scripts;
mod text;
mod title;
mod walk;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rescue_nds::rom::{CONFIG_FILE_NAME, ROM_PATH_ENV, SUPPORTED_DUMPS_DOC};
use rescue_platform::{
    ButtonState, Config, DsButton, Flow, Game, InputEvent, Painter, PlatformError, Screen,
    UserConfig,
};
use rescue_render::screens::Arrangement;

use crate::app::App;
use crate::boot::RomCheck;

const USAGE: &str =
    "usage: rescue [--frames N] [--scale N] [--gap N] [--layout NAME] [--ff N] [--pause]
             [--dungeon N] [--floor N] [--seed HEX] [--species N]
  --frames N   stop after N logic ticks (DS rate, ~59.83 per second); also RESCUE_FRAMES=N
  --scale N    window scale override (default: saved, else 2)
  --gap N      gap between the two screens in DS pixels, 0..=64 (default: saved, else 0)
  --layout L   vertical, side, top, overlay or large (default: saved, else vertical)
  --settings P config file (default: <config dir>/rescue/config.toml); --no-settings uses none;
               --frames implies --no-settings unless --settings is given
  --ff N       fast-forward multiplier 1..=16 (default 1)
  --pause      start paused (with --frames, N counts presented frames)
  --dungeon N  dungeon of the dungeon scene (default 0)
  --floor N    floor of that dungeon (default 1)
  --seed HEX   seed of the floor generator (default B2804D01, the new game's)
  --species N  species of the leader's sprite (default 25; the leader is not chosen yet)
               Any of the four dungeon options opens the dungeon scene at start (needs a ROM).
  --crash-test panic on purpose to test crash report generation
Window keys: F11 = fullscreen, F10 = next layout.
Debug keys: F5 = pause, F6 = step one tick, Tab (held) = fast-forward.
Keys: arrows = D-pad, X = A, Z = B, S = X, A = Y, Q = L, W = R,
      Enter = Start, Right Shift/Backspace = Select (title/menu = Options), Esc = quit.
ROM: set RESCUE_ROM to a supported dump, or rom_path in rescue.toml (see docs/supported-dumps.md).";

/// Where the window settings live.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Settings {
    Default,
    Path(PathBuf),
    Off,
}

/// Command-line options.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Options {
    frames: Option<u64>,
    scale: Option<u32>,
    gap: Option<u32>,
    layout: Option<Arrangement>,
    settings: Settings,
    speed: u32,
    pause: bool,
    help: bool,
    dungeon: u8,
    floor: u8,
    seed: u32,
    species: u16,
    /// Set by any of the four dungeon options: the game opens on the dungeon scene.
    open_dungeon: bool,
    /// Starts the full campaign loop (personality quiz -> ground mode -> town facilities).
    campaign: bool,
    /// Panics immediately after installing the panic hook (diagnostic test).
    crash_test: bool,
}

/// Parses `args` (without the program name). `env_frames` is the value of
/// `RESCUE_FRAMES`, if set; `--frames` takes precedence over it.
fn parse_args<I>(args: I, env_frames: Option<&str>) -> Result<Options, String>
where
    I: IntoIterator<Item = String>,
{
    let mut opts = Options {
        frames: None,
        scale: None,
        gap: None,
        layout: None,
        settings: Settings::Default,
        speed: 1,
        pause: false,
        help: false,
        dungeon: dungeon::DEFAULT_DUNGEON,
        floor: dungeon::DEFAULT_FLOOR,
        seed: dungeon::SEED,
        species: dungeon::DEFAULT_SPECIES,
        open_dungeon: false,
        campaign: false,
        crash_test: false,
    };
    if let Some(v) = env_frames {
        opts.frames = Some(parse_positive("RESCUE_FRAMES", v)?);
    }
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => opts.help = true,
            "--pause" => opts.pause = true,
            "--campaign" => opts.campaign = true,
            "--crash-test" => opts.crash_test = true,
            "--no-settings" => opts.settings = Settings::Off,
            "--settings" => {
                let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
                opts.settings = Settings::Path(PathBuf::from(value));
            }
            "--layout" => {
                let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
                opts.layout = Some(Arrangement::from_name(&value).ok_or_else(|| {
                    format!("--layout must be vertical, side, top, overlay or large, got {value:?}")
                })?);
            }
            "--gap" => {
                let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
                opts.gap = Some(
                    value
                        .parse::<u32>()
                        .ok()
                        .filter(|g| *g <= 64)
                        .ok_or_else(|| format!("--gap must be 0..=64, got {value:?}"))?,
                );
            }
            "--frames" | "--scale" | "--ff" => {
                let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
                let n = parse_positive(&arg, &value)?;
                if arg == "--frames" {
                    opts.frames = Some(n);
                } else if arg == "--ff" {
                    opts.speed = u32::try_from(n)
                        .ok()
                        .filter(|s| *s <= 16)
                        .ok_or_else(|| format!("--ff must be 1..=16, got {n}"))?;
                } else {
                    opts.scale = Some(
                        u32::try_from(n)
                            .ok()
                            .filter(|s| *s <= 16)
                            .ok_or_else(|| format!("--scale must be 1..=16, got {n}"))?,
                    );
                }
            }
            "--dungeon" | "--floor" | "--species" | "--seed" => {
                let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
                opts.open_dungeon = true;
                match arg.as_str() {
                    "--dungeon" => opts.dungeon = parse_number(&arg, &value)?,
                    "--floor" => opts.floor = parse_number(&arg, &value)?,
                    "--species" => opts.species = parse_number(&arg, &value)?,
                    _ => opts.seed = parse_seed(&value)?,
                }
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(opts)
}

fn parse_positive(name: &str, value: &str) -> Result<u64, String> {
    match value.parse::<u64>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!("{name} must be a positive integer, got {value:?}")),
    }
}

fn parse_number<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{name} must be a whole number in range, got {value:?}"))
}

/// A seed in hex, with or without `0x`.
fn parse_seed(value: &str) -> Result<u32, String> {
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    u32::from_str_radix(digits, 16)
        .map_err(|_| format!("--seed must be a hex number of up to 8 digits, got {value:?}"))
}

/// Formats an input event as one log line.
fn describe(event: &InputEvent) -> String {
    let state = |pressed: bool| if pressed { "down" } else { "up" };
    let ds = |b: &Option<DsButton>| match b {
        Some(b) => format!(" -> DS {b:?}"),
        None => String::new(),
    };
    match event {
        InputEvent::Key {
            key,
            button,
            pressed,
        } => format!("key {key} {}{}", state(*pressed), ds(button)),
        InputEvent::GamepadButton {
            pad,
            name,
            button,
            pressed,
        } => format!("pad {pad} button {name} {}{}", state(*pressed), ds(button)),
        InputEvent::GamepadAdded { pad, name } => format!("pad {pad} connected: {name}"),
        InputEvent::GamepadRemoved { pad } => format!("pad {pad} disconnected"),
    }
}

impl Game for App {
    fn on_input(&mut self, event: &InputEvent) {
        tracing::debug!("input: {}", describe(event));
    }

    fn tick(&mut self, buttons: ButtonState) -> Flow {
        App::tick(self, buttons)
    }

    fn draw(&mut self, screen: Screen, p: &mut Painter<'_>) -> Result<(), PlatformError> {
        let title = self.scene_frame(screen);
        let campaign_frame = self.campaign_frame(screen);
        let (menu_lines, menu_cursor) = self.menu_display();
        let view = draw::View {
            scene: self.scene,
            dungeon: self.dungeon(),
            menu: self.menu(),
            menu_items: self.menu_items(),
            has_save: self.has_save(),
            notice: self.notice().is_some(),
            title: title.as_ref(),
            text: Some(self.text()),
            menu_lines: &menu_lines,
            menu_cursor,
            log: self.log_lines_slice(),
            notice_text: self.notice(),
            campaign: campaign_frame.as_ref(),
        };
        draw::screen(&view, screen, p)
    }

    fn take_config_change(&mut self) -> Option<UserConfig> {
        self.take_config_change()
    }

    fn drain_audio(&mut self, out: &mut Vec<rescue_platform::audio::AudioCommand>) {
        self.drain_audio(out);
    }
}

fn main() -> ExitCode {
    let env_frames = std::env::var("RESCUE_FRAMES").ok();
    let opts = match parse_args(std::env::args().skip(1), env_frames.as_deref()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("rescue: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if opts.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    let load_config_path = match &opts.settings {
        Settings::Default => rescue_platform::config::default_path(),
        Settings::Path(p) => Some(p.clone()),
        Settings::Off => None,
    };
    let config_path = match opts.settings {
        // A headless --frames run must not write the user's settings unless --settings was given.
        Settings::Default if opts.frames.is_some() => None,
        Settings::Default => load_config_path.clone(),
        Settings::Path(p) => Some(p),
        Settings::Off => None,
    };
    let mut cfg_warnings = Vec::new();
    let mut user = if let Some(path) = load_config_path.as_deref() {
        cfg_warnings.extend(rescue_platform::config::migrate_legacy(path));
        let (cfg, warnings) = UserConfig::load(path);
        cfg_warnings.extend(warnings);
        cfg
    } else {
        UserConfig::default()
    };
    if let Some(s) = opts.scale {
        user.window.scale = s;
        user.window.size = None;
    }
    if let Some(g) = opts.gap {
        user.window.gap = g;
        user.window.size = None;
    }
    if let Some(l) = opts.layout {
        user.window.arrangement = Some(l);
    }

    // Headless --frames runs must not write logs or crash reports into user data dirs.
    let data_dir = if opts.frames.is_some() {
        None
    } else {
        save::data_dir()
    };
    let log_dir = data_dir.as_ref().map(|d| d.join("logs"));
    let crash_dir = data_dir.as_ref().map(|d| d.join("crashes"));
    let _log_guard = diag::init_logging(&user.log.level, log_dir.as_deref());
    diag::install_panic_hook(crash_dir);
    for w in cfg_warnings {
        tracing::warn!("{w}");
    }
    if opts.crash_test {
        panic!("intentional --crash-test panic");
    }

    let rom_override = std::env::var_os(ROM_PATH_ENV)
        .or_else(|| user.rom_path.as_ref().map(|p| p.as_os_str().to_os_string()));

    tracing::info!("SDL {}", rescue_platform::sdl_version());
    let rom = boot::check(rom_override.clone(), Some(Path::new(CONFIG_FILE_NAME)));
    match &rom {
        RomCheck::Ready(id) => {
            diag::set_rom_sha1(id.dump().sha1.to_string());
            tracing::info!("ROM {}", id.dump().title);
        }
        RomCheck::NotConfigured => tracing::warn!(
            "no ROM configured: set {ROM_PATH_ENV}, rom_path in config.toml, or {CONFIG_FILE_NAME} (see {SUPPORTED_DUMPS_DOC})"
        ),
        RomCheck::Refused(why) => tracing::error!("{why}"),
    }
    // The dungeon's floors come from the same dump. Without it the dungeon shows a placeholder.
    let rom_bytes = match rom {
        RomCheck::Ready(_) => boot::read(rom_override, Some(Path::new(CONFIG_FILE_NAME)))
            .map_err(|e| tracing::warn!("dungeon placeholder, the ROM did not load: {e}"))
            .ok(),
        RomCheck::NotConfigured | RomCheck::Refused(_) => None,
    };
    let sdat = rom_bytes.as_deref().and_then(|bytes| {
        let hdr = rescue_nds::header::Header::parse(bytes).ok()?;
        let fs = rescue_nds::fs::Filesystem::parse(bytes, &hdr).ok()?;
        let file = fs.get("sound.sbin")?;
        fs.data(bytes, file.id).ok().map(|s| s.to_vec())
    });
    let run = app::RunConfig {
        seed: opts.seed,
        dungeon: opts.dungeon,
        floor: opts.floor,
        species: opts.species,
    };
    let config = Config {
        title: String::from("rescue"),
        config_path,
        user: user.clone(),
        tick_limit: opts.frames,
        ds_rate: true,
        speed: opts.speed,
        start_paused: opts.pause,
        sdat,
    };
    let save_path = match opts.settings {
        // A headless --frames run must not touch the user's save.
        _ if opts.frames.is_some() => None,
        _ => save::default_path(),
    };
    let mut app = App::new(&rom, rom_bytes, run, opts.open_dungeon)
        .with_save_path(save_path)
        .with_config(user);
    if opts.campaign {
        app.start_campaign();
    }
    match rescue_platform::run(&config, &mut app) {
        Ok(stats) => {
            tracing::info!(
                ticks = stats.ticks,
                frames = stats.frames,
                gamepads_at_start = stats.gamepads_at_start,
                avg_frame_us = stats.avg_frame_us,
                p99_frame_us = stats.p99_frame_us,
                max_frame_us = stats.max_frame_us,
                "run finished"
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults() {
        let o = parse_args(args(&[]), None).unwrap();
        assert_eq!(
            o,
            Options {
                frames: None,
                scale: None,
                gap: None,
                layout: None,
                settings: Settings::Default,
                speed: 1,
                pause: false,
                help: false,
                dungeon: 0,
                floor: 1,
                seed: dungeon::SEED,
                species: 25,
                open_dungeon: false,
                campaign: false,
                crash_test: false,
            }
        );
    }

    #[test]
    fn dungeon_options() {
        let o = parse_args(
            args(&[
                "--dungeon",
                "3",
                "--floor",
                "7",
                "--seed",
                "0x1234abcd",
                "--species",
                "4",
            ]),
            None,
        )
        .unwrap();
        assert_eq!(
            (o.dungeon, o.floor, o.seed, o.species),
            (3, 7, 0x1234_ABCD, 4)
        );
        assert!(o.open_dungeon);
        assert_eq!(
            parse_args(args(&["--seed", "B2804D01"]), None)
                .unwrap()
                .seed,
            dungeon::SEED
        );
        assert!(
            !parse_args(args(&["--scale", "3"]), None)
                .unwrap()
                .open_dungeon
        );
        assert!(parse_args(args(&["--dungeon", "256"]), None).is_err());
        assert!(parse_args(args(&["--floor", "-1"]), None).is_err());
        assert!(parse_args(args(&["--seed", "0x1234567890"]), None).is_err());
        assert!(parse_args(args(&["--seed", "xyz"]), None).is_err());
        assert!(parse_args(args(&["--species"]), None).is_err());
    }

    #[test]
    fn frames_and_scale() {
        let o = parse_args(args(&["--frames", "120", "--scale", "3"]), None).unwrap();
        assert_eq!(o.frames, Some(120));
        assert_eq!(o.scale, Some(3));
    }

    #[test]
    fn env_frames_and_override() {
        assert_eq!(parse_args(args(&[]), Some("30")).unwrap().frames, Some(30));
        let o = parse_args(args(&["--frames", "5"]), Some("30")).unwrap();
        assert_eq!(o.frames, Some(5));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse_args(args(&["--frames"]), None).is_err());
        assert!(parse_args(args(&["--frames", "0"]), None).is_err());
        assert!(parse_args(args(&["--frames", "-1"]), None).is_err());
        assert!(parse_args(args(&["--scale", "17"]), None).is_err());
        assert!(parse_args(args(&["--bogus"]), None).is_err());
        assert!(parse_args(args(&[]), Some("abc")).is_err());
    }

    #[test]
    fn gap() {
        assert_eq!(
            parse_args(args(&["--gap", "8"]), None).unwrap().gap,
            Some(8)
        );
        assert_eq!(
            parse_args(args(&["--gap", "0"]), None).unwrap().gap,
            Some(0)
        );
        assert!(parse_args(args(&["--gap", "65"]), None).is_err());
        assert!(parse_args(args(&["--gap", "-1"]), None).is_err());
        assert!(parse_args(args(&["--gap"]), None).is_err());
    }

    #[test]
    fn layout_and_settings() {
        for a in Arrangement::ALL {
            let o = parse_args(args(&["--layout", a.name()]), None).unwrap();
            assert_eq!(o.layout, Some(a));
        }
        assert!(parse_args(args(&["--layout", "diagonal"]), None).is_err());
        assert!(parse_args(args(&["--layout"]), None).is_err());
        let o = parse_args(args(&["--settings", "x.cfg"]), None).unwrap();
        assert_eq!(o.settings, Settings::Path(PathBuf::from("x.cfg")));
        let o = parse_args(args(&["--no-settings"]), None).unwrap();
        assert_eq!(o.settings, Settings::Off);
        assert!(parse_args(args(&["--settings"]), None).is_err());
    }

    #[test]
    fn ff_and_pause() {
        let o = parse_args(args(&["--ff", "4", "--pause"]), None).unwrap();
        assert_eq!((o.speed, o.pause), (4, true));
        assert!(parse_args(args(&["--ff", "17"]), None).is_err());
        assert!(parse_args(args(&["--ff", "0"]), None).is_err());
        assert!(parse_args(args(&["--ff"]), None).is_err());
    }

    #[test]
    fn help_and_campaign_flag() {
        assert!(parse_args(args(&["--help"]), None).unwrap().help);
        assert!(parse_args(args(&["--campaign"]), None).unwrap().campaign);
        assert!(
            parse_args(args(&["--crash-test"]), None)
                .unwrap()
                .crash_test
        );
    }

    #[test]
    fn describes_events() {
        let key = InputEvent::Key {
            key: "X".into(),
            button: Some(DsButton::A),
            pressed: true,
        };
        assert_eq!(describe(&key), "key X down -> DS A");
        let pad = InputEvent::GamepadButton {
            pad: 3,
            name: "guide".into(),
            button: None,
            pressed: false,
        };
        assert_eq!(describe(&pad), "pad 3 button guide up");
        let added = InputEvent::GamepadAdded {
            pad: 3,
            name: "Xbox Controller".into(),
        };
        assert_eq!(describe(&added), "pad 3 connected: Xbox Controller");
        assert_eq!(
            describe(&InputEvent::GamepadRemoved { pad: 3 }),
            "pad 3 disconnected"
        );
    }
}
