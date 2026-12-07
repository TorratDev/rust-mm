//! The run's quicksave file: where it lives, writing with rotating backups, and
//! recovery when the primary save is damaged.
//!
//! The file is `<data dir>/rescue/suspend.sav`, where the data dir is `$XDG_DATA_HOME`, else
//! `~/.local/share` (or `%APPDATA%` on Windows), the user-data counterpart of the config file
//! in the config dir (`rescue_platform::config::default_path`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rescue_sim::state::GameState;

const BACKUP_SLOTS: usize = 3;

/// Result of [`read_with_recovery`].
pub struct Loaded {
    pub game: GameState,
    pub recovered_from: Option<PathBuf>,
    pub kept_as: Option<PathBuf>,
}

/// The `<data dir>/rescue` directory, or `None` if no data dir can be found.
pub fn data_dir() -> Option<PathBuf> {
    dir_in(
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("APPDATA"),
        std::env::var_os("HOME"),
    )
}

/// The save's default path, or `None` if no data dir can be found.
pub fn default_path() -> Option<PathBuf> {
    data_dir().map(|d| d.join("suspend.sav"))
}

fn dir_in(
    xdg: Option<OsString>,
    appdata: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    let set = |v: Option<OsString>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = set(xdg)
        .or_else(|| set(appdata))
        .or_else(|| set(home).map(|h| h.join(".local").join("share")))?;
    Some(base.join("rescue"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = OsString::from(path.as_os_str());
    s.push(suffix);
    PathBuf::from(s)
}

fn backup_path(path: &Path, slot: usize) -> PathBuf {
    with_suffix(path, &format!(".bak{slot}"))
}

fn unique_corrupt_path(path: &Path) -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let candidate = with_suffix(path, &format!(".corrupt-{secs}"));
    if !candidate.exists() {
        return candidate;
    }
    for n in 1u32.. {
        let p = with_suffix(path, &format!(".corrupt-{secs}-{n}"));
        if !p.exists() {
            return p;
        }
    }
    candidate
}

/// Whether the primary save or any backup slot exists on disk.
pub fn exists_any(path: &Path) -> bool {
    path.is_file() || (1..=BACKUP_SLOTS).any(|s| backup_path(path, s).is_file())
}

/// Writes the run to `path` via a temporary file, rotating valid backups (`.bak1`..`.bak3`).
/// If the existing primary file is corrupt, it is moved aside to `.corrupt-<unix>` instead of
/// being overwritten or rotated into the backup chain.
pub fn write(path: &Path, game: &GameState) -> Result<(), String> {
    let bytes = rescue_save::write_run(game);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = with_suffix(path, ".tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;

    if path.exists() {
        if read(path).is_ok() {
            for slot in (1..BACKUP_SLOTS).rev() {
                let src = backup_path(path, slot);
                if src.exists() {
                    let dst = backup_path(path, slot + 1);
                    let _ = std::fs::rename(&src, &dst);
                }
            }
            let bak1 = backup_path(path, 1);
            if let Err(e) = std::fs::rename(path, &bak1) {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("{}: {e}", bak1.display()));
            }
        } else {
            let corrupt = unique_corrupt_path(path);
            if let Err(e) = std::fs::rename(path, &corrupt) {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("{}: {e}", corrupt.display()));
            }
        }
    }

    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Reads the run at `path` without touching backups.
pub fn read(path: &Path) -> Result<GameState, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    rescue_save::load(&bytes).map_err(|e| e.to_string())
}

/// Reads `path`, falling back to `.bak1`..`.bak3` if the primary save is damaged or missing.
/// When a backup loads, any damaged primary file is renamed to `.corrupt-<unix>` so it is
/// never silently overwritten. If every slot fails, returns an error listing all failures and
/// changes no files.
pub fn read_with_recovery(path: &Path) -> Result<Loaded, String> {
    let main_err = match read(path) {
        Ok(game) => {
            return Ok(Loaded {
                game,
                recovered_from: None,
                kept_as: None,
            });
        }
        Err(e) => format!("{}: {e}", path.display()),
    };

    let mut errors = vec![main_err];
    for slot in 1..=BACKUP_SLOTS {
        let bak = backup_path(path, slot);
        match read(&bak) {
            Ok(game) => {
                let kept_as = if path.exists() {
                    let corrupt = unique_corrupt_path(path);
                    std::fs::rename(path, &corrupt)
                        .map_err(|e| format!("{}: {e}", corrupt.display()))?;
                    Some(corrupt)
                } else {
                    None
                };
                return Ok(Loaded {
                    game,
                    recovered_from: Some(bak),
                    kept_as,
                });
            }
            Err(e) => errors.push(format!("{}: {e}", bak.display())),
        }
    }

    Err(errors.join("; "))
}

/// Imports a retail Blue Rescue Team DS `.sav`/`.dsv` image into `camp` via `rescue_save::ds`.
/// Returns the number of unmapped import gaps reported by `DsSave::to_native`.
#[allow(dead_code)]
pub fn apply_ds_save_to_campaign(
    bytes: &[u8],
    camp: &mut crate::campaign::CampaignState,
) -> Result<usize, String> {
    let ds = rescue_save::ds::read(bytes).map_err(|e| format!("{e:?}"))?;
    let report = ds.to_native().map_err(|e| e.to_string())?;
    camp.prog = report.state.progression().clone();
    camp.story = report.state.story().clone();
    camp.bag = *report.state.bag();
    camp.sync_chapter_from_story();
    camp.quiz = None;
    camp.script = None;
    Ok(report.gaps.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rescue_sim::floor::{Floor, TERRAIN_FLOOR};

    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rescue-save-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_state(seed: u32) -> GameState {
        let mut floor = Floor::new();
        for y in 2..6 {
            for x in 2..6 {
                floor.tile_mut(x, y).unwrap().terrain = TERRAIN_FLOOR;
            }
        }
        let leader = crate::app::leader_monster((3, 3), 25);
        GameState::in_dungeon(seed, floor, vec![leader], 4).unwrap()
    }

    #[test]
    fn the_path_follows_the_data_dir_order() {
        assert_eq!(
            dir_in(os("/x"), os("/a"), os("/h")).map(|d| d.join("suspend.sav")),
            Some(PathBuf::from("/x/rescue/suspend.sav"))
        );
        assert_eq!(
            dir_in(None, os("/a"), os("/h")).map(|d| d.join("suspend.sav")),
            Some(PathBuf::from("/a/rescue/suspend.sav"))
        );
        assert_eq!(
            dir_in(os(""), None, os("/h")).map(|d| d.join("suspend.sav")),
            Some(PathBuf::from("/h/.local/share/rescue/suspend.sav"))
        );
        assert_eq!(dir_in(None, None, None), None);
    }

    #[test]
    fn recovery_loads_backup_and_keeps_corrupt_primary() {
        let dir = temp_dir("recover");
        let path = dir.join("suspend.sav");
        let state_a = sample_state(0x1111_1111);
        let state_b = sample_state(0x2222_2222);

        write(&path, &state_a).unwrap();
        write(&path, &state_b).unwrap();
        assert!(backup_path(&path, 1).exists());

        // Corrupt primary file.
        std::fs::write(&path, b"corrupt-primary").unwrap();
        assert!(exists_any(&path));

        let loaded = read_with_recovery(&path).unwrap();
        assert_eq!(loaded.game.snapshot(), state_a.snapshot());
        assert_eq!(loaded.recovered_from, Some(backup_path(&path, 1)));
        let kept = loaded.kept_as.expect("corrupt primary should be kept");
        assert!(kept.exists());
        assert_eq!(std::fs::read(&kept).unwrap(), b"corrupt-primary");
        assert!(!path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_over_corrupt_primary_quarantines_instead_of_rotating() {
        let dir = temp_dir("quarantine");
        let path = dir.join("suspend.sav");
        let state_a = sample_state(0xAAAA_0001);
        let state_c = sample_state(0xCCCC_0003);

        write(&path, &state_a).unwrap();
        // Corrupt primary, then write C over it.
        std::fs::write(&path, b"bad-main").unwrap();
        write(&path, &state_c).unwrap();

        // Main has C, no .bak1 was overwritten with bad-main, and a .corrupt-* file exists.
        assert_eq!(read(&path).unwrap().snapshot(), state_c.snapshot());
        assert!(!backup_path(&path, 1).exists());
        let has_corrupt = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(has_corrupt);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_corrupt_returns_err_and_leaves_files_untouched() {
        let dir = temp_dir("all-bad");
        let path = dir.join("suspend.sav");
        std::fs::write(&path, b"bad0").unwrap();
        std::fs::write(backup_path(&path, 1), b"bad1").unwrap();

        let err = read_with_recovery(&path).err().expect("must fail");
        assert!(err.contains("suspend.sav"));
        assert!(err.contains("bak1"));
        assert_eq!(std::fs::read(&path).unwrap(), b"bad0");
        assert_eq!(std::fs::read(backup_path(&path, 1)).unwrap(), b"bad1");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ds_save_import_rejects_malformed_bytes_without_panicking() {
        let mut camp = crate::campaign::CampaignState::new_game(0x1234);
        assert!(apply_ds_save_to_campaign(&[], &mut camp).is_err());
        assert!(apply_ds_save_to_campaign(&[0xFF; 512], &mut camp).is_err());
    }
}
