//! Persistent user configuration in TOML (`config.toml`).
//!
//! Covers the ROM path, window layout/size/position/scale/gap/fullscreen/VSync,
//! audio volumes and device, keyboard/gamepad bindings, and log level.
//!
//! Parsing never fails or panics: missing files yield defaults, invalid TOML or
//! non-UTF-8 files are copied to `config.toml.broken` and fall back to defaults,
//! and individual invalid or out-of-range fields reset only that field with a warning.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rescue_render::screens::Arrangement;

use crate::input::Bindings;
use crate::settings::WindowSettings;

const MIN_SIZE: u32 = 64;
const MAX_SIZE: u32 = 16_384;
const MIN_SCALE: u32 = 1;
const MAX_SCALE: u32 = 16;
const MAX_GAP: u32 = 64;
const LOG_LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];

/// Window and display configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowConfig {
    pub arrangement: Option<Arrangement>,
    pub size: Option<(u32, u32)>,
    pub position: Option<(i32, i32)>,
    pub fullscreen: bool,
    pub scale: u32,
    pub gap: u32,
    pub vsync: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        WindowConfig {
            arrangement: None,
            size: None,
            position: None,
            fullscreen: false,
            scale: 2,
            gap: 0,
            vsync: true,
        }
    }
}

/// Audio volumes and output device preference.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioConfig {
    pub master: f32,
    pub bgm: f32,
    pub sfx: f32,
    pub device: Option<String>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        AudioConfig {
            master: 1.0,
            bgm: 1.0,
            sfx: 1.0,
            device: None,
        }
    }
}

/// Logging configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogConfig {
    pub level: String,
}

impl Default for LogConfig {
    fn default() -> Self {
        LogConfig {
            level: String::from("info"),
        }
    }
}

/// Complete user configuration.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UserConfig {
    pub rom_path: Option<PathBuf>,
    pub window: WindowConfig,
    pub audio: AudioConfig,
    pub input: Bindings,
    pub log: LogConfig,
}

impl UserConfig {
    /// Parses TOML configuration text, collecting warnings for invalid or out-of-range fields.
    pub fn from_toml_str(text: &str) -> Result<(UserConfig, Vec<String>), String> {
        let table: toml::Table = toml::from_str(text).map_err(|e| format!("invalid TOML: {e}"))?;
        let mut cfg = UserConfig::default();
        let mut warnings = Vec::new();

        if let Some(val) = table.get("rom_path") {
            match val.as_str() {
                Some(s) if !s.trim().is_empty() => cfg.rom_path = Some(PathBuf::from(s)),
                Some(_) => {}
                None => warnings.push(String::from("rom_path: expected a string, ignored")),
            }
        }

        if let Some(val) = table.get("window") {
            match val.as_table() {
                Some(t) => parse_window(t, &mut cfg.window, &mut warnings),
                None => warnings.push(String::from("window: expected a table, using defaults")),
            }
        }

        if let Some(val) = table.get("audio") {
            match val.as_table() {
                Some(t) => parse_audio(t, &mut cfg.audio, &mut warnings),
                None => warnings.push(String::from("audio: expected a table, using defaults")),
            }
        }

        if let Some(val) = table.get("input") {
            match val.as_table() {
                Some(t) => parse_input(t, &mut cfg.input, &mut warnings),
                None => warnings.push(String::from("input: expected a table, using defaults")),
            }
        }

        if let Some(val) = table.get("log") {
            match val.as_table() {
                Some(t) => parse_log(t, &mut cfg.log, &mut warnings),
                None => warnings.push(String::from("log: expected a table, using defaults")),
            }
        }

        Ok((cfg, warnings))
    }

    /// Loads configuration from `path`. Never fails or panics: missing files return defaults;
    /// unreadable, non-UTF-8, or invalid TOML files are backed up to `<path>.broken` (when
    /// readable) and return defaults with warnings.
    pub fn load(path: &Path) -> (UserConfig, Vec<String>) {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return (UserConfig::default(), Vec::new());
            }
            Err(e) => {
                return (
                    UserConfig::default(),
                    vec![format!("could not read {}: {e}", path.display())],
                );
            }
        };
        let text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => {
                let mut warnings = vec![format!(
                    "{} is not valid UTF-8 ({e}); using defaults",
                    path.display()
                )];
                backup_broken(path, &mut warnings);
                return (UserConfig::default(), warnings);
            }
        };
        match Self::from_toml_str(&text) {
            Ok(res) => res,
            Err(err) => {
                let mut warnings = vec![format!("{}: {err}; using defaults", path.display())];
                backup_broken(path, &mut warnings);
                (UserConfig::default(), warnings)
            }
        }
    }

    /// Serializes this configuration to TOML text.
    pub fn to_toml_string(&self) -> String {
        let mut root = toml::Table::new();
        if let Some(rom) = &self.rom_path {
            root.insert(
                String::from("rom_path"),
                toml::Value::String(rom.to_string_lossy().into_owned()),
            );
        }

        let mut win = toml::Table::new();
        if let Some(a) = self.window.arrangement {
            win.insert(
                String::from("arrangement"),
                toml::Value::String(a.name().to_string()),
            );
        }
        if let Some((w, h)) = self.window.size {
            win.insert(String::from("width"), toml::Value::Integer(i64::from(w)));
            win.insert(String::from("height"), toml::Value::Integer(i64::from(h)));
        }
        if let Some((x, y)) = self.window.position {
            win.insert(String::from("x"), toml::Value::Integer(i64::from(x)));
            win.insert(String::from("y"), toml::Value::Integer(i64::from(y)));
        }
        win.insert(
            String::from("fullscreen"),
            toml::Value::Boolean(self.window.fullscreen),
        );
        win.insert(
            String::from("scale"),
            toml::Value::Integer(i64::from(self.window.scale)),
        );
        win.insert(
            String::from("gap"),
            toml::Value::Integer(i64::from(self.window.gap)),
        );
        win.insert(
            String::from("vsync"),
            toml::Value::Boolean(self.window.vsync),
        );
        root.insert(String::from("window"), toml::Value::Table(win));

        let mut audio = toml::Table::new();
        audio.insert(
            String::from("master"),
            toml::Value::Float(f64::from(self.audio.master)),
        );
        audio.insert(
            String::from("bgm"),
            toml::Value::Float(f64::from(self.audio.bgm)),
        );
        audio.insert(
            String::from("sfx"),
            toml::Value::Float(f64::from(self.audio.sfx)),
        );
        if let Some(dev) = &self.audio.device {
            audio.insert(String::from("device"), toml::Value::String(dev.clone()));
        }
        root.insert(String::from("audio"), toml::Value::Table(audio));

        let mut keys_table = toml::Table::new();
        for (k, v) in self.input.key_entries() {
            keys_table.insert(k, toml::Value::String(v.to_string()));
        }
        let mut pads_table = toml::Table::new();
        for (p, v) in self.input.pad_entries() {
            pads_table.insert(p, toml::Value::String(v.to_string()));
        }
        let mut input = toml::Table::new();
        input.insert(String::from("keys"), toml::Value::Table(keys_table));
        input.insert(String::from("pads"), toml::Value::Table(pads_table));
        root.insert(String::from("input"), toml::Value::Table(input));

        let mut log = toml::Table::new();
        log.insert(
            String::from("level"),
            toml::Value::String(self.log.level.clone()),
        );
        root.insert(String::from("log"), toml::Value::Table(log));

        let body = toml::to_string_pretty(&root).unwrap_or_default();
        format!("# rescue configuration file\n\n{body}")
    }

    /// Writes `path` atomically via a temporary file in the same directory.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut tmp_name = OsString::from(path.as_os_str());
        tmp_name.push(".tmp");
        let tmp = PathBuf::from(tmp_name);
        std::fs::write(&tmp, self.to_toml_string())?;
        std::fs::rename(&tmp, path)
    }
}

fn backup_broken(path: &Path, warnings: &mut Vec<String>) {
    let mut broken_name = OsString::from(path.as_os_str());
    broken_name.push(".broken");
    let broken = PathBuf::from(broken_name);
    match std::fs::copy(path, &broken) {
        Ok(_) => warnings.push(format!("saved broken config copy to {}", broken.display())),
        Err(e) => warnings.push(format!("could not back up {}: {e}", path.display())),
    }
}

fn parse_window(t: &toml::Table, win: &mut WindowConfig, warnings: &mut Vec<String>) {
    if let Some(v) = t.get("arrangement") {
        match v.as_str().and_then(Arrangement::from_name) {
            Some(a) => win.arrangement = Some(a),
            None => warnings.push(String::from("window.arrangement: invalid value, ignored")),
        }
    }
    let w = parse_u32_field(
        t.get("width"),
        "window.width",
        MIN_SIZE..=MAX_SIZE,
        warnings,
    );
    let h = parse_u32_field(
        t.get("height"),
        "window.height",
        MIN_SIZE..=MAX_SIZE,
        warnings,
    );
    if let (Some(w), Some(h)) = (w, h) {
        win.size = Some((w, h));
    }
    let x = parse_i32_field(t.get("x"), "window.x", warnings);
    let y = parse_i32_field(t.get("y"), "window.y", warnings);
    if let (Some(x), Some(y)) = (x, y) {
        win.position = Some((x, y));
    }
    if let Some(v) = t.get("fullscreen") {
        match v.as_bool() {
            Some(b) => win.fullscreen = b,
            None => warnings.push(String::from("window.fullscreen: expected bool, ignored")),
        }
    }
    if let Some(s) = parse_u32_field(
        t.get("scale"),
        "window.scale",
        MIN_SCALE..=MAX_SCALE,
        warnings,
    ) {
        win.scale = s;
    }
    if let Some(g) = parse_u32_field(t.get("gap"), "window.gap", 0..=MAX_GAP, warnings) {
        win.gap = g;
    }
    if let Some(v) = t.get("vsync") {
        match v.as_bool() {
            Some(b) => win.vsync = b,
            None => warnings.push(String::from("window.vsync: expected bool, ignored")),
        }
    }
}

fn parse_u32_field(
    val: Option<&toml::Value>,
    name: &str,
    range: std::ops::RangeInclusive<u32>,
    warnings: &mut Vec<String>,
) -> Option<u32> {
    let v = val?;
    let Some(i) = v.as_integer() else {
        warnings.push(format!("{name}: expected integer, ignored"));
        return None;
    };
    match u32::try_from(i) {
        Ok(u) if range.contains(&u) => Some(u),
        _ => {
            warnings.push(format!(
                "{name}: {i} out of range {}..={}, ignored",
                range.start(),
                range.end()
            ));
            None
        }
    }
}

fn parse_i32_field(
    val: Option<&toml::Value>,
    name: &str,
    warnings: &mut Vec<String>,
) -> Option<i32> {
    let v = val?;
    let Some(i) = v.as_integer() else {
        warnings.push(format!("{name}: expected integer, ignored"));
        return None;
    };
    match i32::try_from(i) {
        Ok(n) => Some(n),
        Err(_) => {
            warnings.push(format!("{name}: {i} out of i32 range, ignored"));
            None
        }
    }
}

fn parse_audio(t: &toml::Table, audio: &mut AudioConfig, warnings: &mut Vec<String>) {
    if let Some(v) = parse_unit_f32(t.get("master"), "audio.master", warnings) {
        audio.master = v;
    }
    if let Some(v) = parse_unit_f32(t.get("bgm"), "audio.bgm", warnings) {
        audio.bgm = v;
    }
    if let Some(v) = parse_unit_f32(t.get("sfx"), "audio.sfx", warnings) {
        audio.sfx = v;
    }
    if let Some(v) = t.get("device") {
        match v.as_str() {
            Some(s) if !s.trim().is_empty() => audio.device = Some(s.to_string()),
            Some(_) => {}
            None => warnings.push(String::from("audio.device: expected string, ignored")),
        }
    }
}

fn parse_unit_f32(
    val: Option<&toml::Value>,
    name: &str,
    warnings: &mut Vec<String>,
) -> Option<f32> {
    let v = val?;
    let f = match v {
        toml::Value::Float(x) => *x,
        toml::Value::Integer(i) => *i as f64,
        _ => {
            warnings.push(format!("{name}: expected number, ignored"));
            return None;
        }
    };
    if f.is_finite() && (0.0..=1.0).contains(&f) {
        Some(f as f32)
    } else {
        warnings.push(format!("{name}: {f} out of range 0.0..=1.0, ignored"));
        None
    }
}

fn parse_input(t: &toml::Table, input: &mut Bindings, warnings: &mut Vec<String>) {
    let mut keys: Vec<(&str, &str)> = Vec::new();
    let mut pads: Vec<(&str, &str)> = Vec::new();

    if let Some(v) = t.get("keys") {
        match v.as_table() {
            Some(kt) => {
                for (k, val) in kt {
                    match val.as_str() {
                        Some(s) => keys.push((k.as_str(), s)),
                        None => warnings.push(format!("input.keys.{k}: expected string, ignored")),
                    }
                }
            }
            None => warnings.push(String::from("input.keys: expected a table, ignored")),
        }
    }

    if let Some(v) = t.get("pads") {
        match v.as_table() {
            Some(pt) => {
                for (p, val) in pt {
                    match val.as_str() {
                        Some(s) => pads.push((p.as_str(), s)),
                        None => warnings.push(format!("input.pads.{p}: expected string, ignored")),
                    }
                }
            }
            None => warnings.push(String::from("input.pads: expected a table, ignored")),
        }
    }

    let (parsed, entry_warnings) = Bindings::from_entries(keys, pads);
    *input = parsed;
    warnings.extend(entry_warnings);
}

fn parse_log(t: &toml::Table, log: &mut LogConfig, warnings: &mut Vec<String>) {
    if let Some(v) = t.get("level") {
        match v.as_str() {
            Some(s) => {
                let lower = s.trim().to_ascii_lowercase();
                if LOG_LEVELS.contains(&lower.as_str()) {
                    log.level = lower;
                } else {
                    warnings.push(format!("log.level: unknown level {s:?}, using info"));
                }
            }
            None => warnings.push(String::from("log.level: expected string, using info")),
        }
    }
}

/// Default configuration file: `<config dir>/rescue/config.toml`.
pub fn default_path() -> Option<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = var("XDG_CONFIG_HOME")
        .or_else(|| var("APPDATA"))
        .or_else(|| var("HOME").map(|h| h.join(".config")))?;
    Some(base.join("rescue").join("config.toml"))
}

/// If `config_path` does not exist yet and a sibling `window.cfg` does, converts `window.cfg`
/// into `config.toml` and renames `window.cfg` to `window.cfg.old`.
pub fn migrate_legacy(config_path: &Path) -> Vec<String> {
    if config_path.exists() {
        return Vec::new();
    }
    let legacy = config_path.with_file_name("window.cfg");
    if !legacy.exists() {
        return Vec::new();
    }
    let text = match std::fs::read_to_string(&legacy) {
        Ok(t) => t,
        Err(e) => return vec![format!("could not read legacy {}: {e}", legacy.display())],
    };
    let win = WindowSettings::parse(&text);
    let bindings = Bindings::parse(&text);
    let mut cfg = UserConfig::default();
    cfg.window.arrangement = win.arrangement;
    cfg.window.size = win.size;
    cfg.window.position = win.position;
    cfg.window.fullscreen = win.fullscreen;
    cfg.input = bindings;
    if let Err(e) = cfg.save(config_path) {
        return vec![format!(
            "could not save migrated config {}: {e}",
            config_path.display()
        )];
    }
    let old = config_path.with_file_name("window.cfg.old");
    if let Err(e) = std::fs::rename(&legacy, &old) {
        return vec![format!(
            "migrated {} to {}, but could not rename legacy file: {e}",
            legacy.display(),
            config_path.display()
        )];
    }
    vec![format!(
        "migrated legacy {} to {}",
        legacy.display(),
        config_path.display()
    )]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::DsButton;
    use proptest::prelude::*;
    use sdl3::gamepad::Button as PadButton;
    use sdl3::keyboard::Scancode;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rescue-cfg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn round_trips() {
        let mut cfg = UserConfig {
            rom_path: Some(PathBuf::from("C:/roms/blue.nds")),
            window: WindowConfig {
                arrangement: Some(Arrangement::LargeTop),
                size: Some((1280, 720)),
                position: Some((-20, 40)),
                fullscreen: true,
                scale: 4,
                gap: 12,
                vsync: false,
            },
            audio: AudioConfig {
                master: 0.75,
                bgm: 0.5,
                sfx: 0.25,
                device: Some(String::from("Headphones")),
            },
            input: Bindings::default(),
            log: LogConfig {
                level: String::from("debug"),
            },
        };
        let (rebound, w) = Bindings::from_entries([("X", "B")], [("a", "Y")]);
        assert!(w.is_empty(), "{w:?}");
        cfg.input = rebound;

        let text = cfg.to_toml_string();
        let (parsed, warnings) = UserConfig::from_toml_str(&text).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn empty_file_gives_defaults() {
        let (cfg, warnings) = UserConfig::from_toml_str("").unwrap();
        assert!(warnings.is_empty());
        assert_eq!(cfg, UserConfig::default());
    }

    #[test]
    fn invalid_toml_and_binary_write_broken_backup() {
        let dir = temp_dir("broken");
        let path = dir.join("config.toml");

        std::fs::write(&path, "this is = [not valid toml").unwrap();
        let (cfg, warnings) = UserConfig::load(&path);
        assert_eq!(cfg, UserConfig::default());
        assert!(!warnings.is_empty());
        assert!(dir.join("config.toml.broken").exists());

        let _ = std::fs::remove_file(dir.join("config.toml.broken"));
        std::fs::write(&path, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        let (cfg, warnings) = UserConfig::load(&path);
        assert_eq!(cfg, UserConfig::default());
        assert!(!warnings.is_empty());
        assert!(dir.join("config.toml.broken").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_types_and_out_of_range_reset_only_that_field() {
        let text = r#"
rom_path = 123

[window]
arrangement = "diagonal"
width = 10
height = 480
x = 50
y = 60
fullscreen = "yes"
scale = 99
gap = -1
vsync = false

[audio]
master = 2.5
bgm = 0.4
sfx = "loud"

[log]
level = "verbose"
"#;
        let (cfg, warnings) = UserConfig::from_toml_str(text).unwrap();
        assert!(!warnings.is_empty());
        assert_eq!(cfg.rom_path, None);
        assert_eq!(cfg.window.arrangement, None);
        assert_eq!(cfg.window.size, None);
        assert_eq!(cfg.window.position, Some((50, 60)));
        assert!(!cfg.window.fullscreen);
        assert_eq!(cfg.window.scale, 2);
        assert_eq!(cfg.window.gap, 0);
        assert!(!cfg.window.vsync);
        assert_eq!(cfg.audio.master, 1.0);
        assert!((cfg.audio.bgm - 0.4).abs() < 1e-6);
        assert_eq!(cfg.audio.sfx, 1.0);
        assert_eq!(cfg.log.level, "info");
    }

    #[test]
    fn migrates_legacy_window_cfg() {
        let dir = temp_dir("migrate");
        let legacy = dir.join("window.cfg");
        let cfg_path = dir.join("config.toml");
        std::fs::write(
            &legacy,
            "arrangement=side\nwidth=800\nheight=600\nfullscreen=true\nkey.X=B\npad.a=Y\n",
        )
        .unwrap();

        let warnings = migrate_legacy(&cfg_path);
        assert!(!warnings.is_empty());
        assert!(cfg_path.exists());
        assert!(!legacy.exists());
        assert!(dir.join("window.cfg.old").exists());

        let (loaded, w) = UserConfig::load(&cfg_path);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(loaded.window.arrangement, Some(Arrangement::SideBySide));
        assert_eq!(loaded.window.size, Some((800, 600)));
        assert!(loaded.window.fullscreen);
        assert_eq!(
            loaded.input.button_for_scancode(Scancode::X),
            Some(DsButton::B)
        );
        assert_eq!(
            loaded.input.button_for_gamepad(PadButton::South),
            Some(DsButton::Y)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    proptest! {
        #[test]
        fn load_never_panics_on_arbitrary_text(s in ".*") {
            let _ = UserConfig::from_toml_str(&s);
        }
    }
}
