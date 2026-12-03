# User setup guide

This guide walks you through installing `rescue`, pointing it at your own legally acquired Blue Rescue Team (EUR, NDS) dump, configuring controls and display, and troubleshooting common issues.

## 1. Download and extract

1. Download the release archive for your system (Windows `.zip`, Linux `.tar.gz`, or Linux `.AppImage`) from the repository's Releases or GitHub Actions workflow artifacts.
2. Extract the `.zip` or `.tar.gz` to a folder of your choice (or `chmod +x rescue-*.AppImage` on Linux).
3. **Windows prerequisite:** `rescue.exe` links dynamically against the MSVC runtime (`/MD`). If it fails to start with a missing `VCRUNTIME140.dll` / `MSVCP140.dll` error, install the **Microsoft Visual C++ Redistributable (x64)**.

## 2. Supply your own dump

`rescue` ships without any game ROM or copyrighted assets. You must supply a dump of a Blue Rescue Team (EUR, NDS) cartridge you own.

`rescue` verifies the dump's SHA-1 hash at startup (`6f01887356268de39085df01490347bbcc3aa330`). See [`supported-dumps.md`](supported-dumps.md) for how to check your dump's hash.

## 3. Configure `rom_path`

Create the user configuration file (or let `rescue` create it when you save options in-game):

- **Windows:** `%APPDATA%\rescue\config.toml`
- **Linux:** `$XDG_CONFIG_HOME/rescue/config.toml` (defaults to `~/.config/rescue/config.toml`)

Add `rom_path` at the top of `config.toml`:

```toml
# Windows (use single quotes for backslashes, or forward slashes)
rom_path = 'C:\path\to\blue-rescue-team.nds'

# Linux
# rom_path = "/home/you/roms/blue-rescue-team.nds"
```

Alternatively, set the `RESCUE_ROM` environment variable to the dump path. `RESCUE_ROM` takes precedence over `config.toml`.

## 4. Run and controls

Run `rescue.exe` (Windows) or `./rescue` (Linux).

### Default controls

| DS button | Keyboard | Gamepad |
|-----------|----------|---------|
| D-Pad | Arrow keys | D-Pad |
| A (Confirm / Attack) | `X` | East face button |
| B (Run / Cancel) | `Z` | South face button |
| X (Move Menu / Suspend) | `S` | North face button |
| Y (Items Menu) | `A` | West face button |
| L / R | `Q` / `W` | Left / Right Shoulder |
| Start (Team Menu) | `Enter` / Numpad Enter | Start |
| Select (Options / Stairs) | `Right Shift` / `Backspace` | Back |

### Platform hotkeys (reserved)

- `Esc`: quit
- `F10`: cycle screen layout (`vertical`, `side`, `top`, `overlay`, `large`)
- `F11`: toggle fullscreen
- `F5` / `F6` / `Tab`: pause / step one tick / hold to fast-forward

### In-game Options menu

Press **Select** (`Right Shift` or `Backspace`) on the title screen or main menu to open the Options menu:

- Use **Up / Down** to choose a row, **Left / Right** to change Layout, Scale (`1x`–`6x`), Fullscreen, VSync, or Master/BGM/SFX volumes (`0/10`–`10/10`).
- Select **Save and back** with `A` or `Enter` to apply and write `config.toml`, or press `B` (`Z`) to discard changes.

## 5. `config.toml` reference

```toml
rom_path = "/path/to/dump.nds"

[window]
arrangement = "vertical" # vertical | side | top | overlay | large
scale = 2                # 1..=16
gap = 0                  # 0..=64 DS pixels between screens
fullscreen = false       # true | false
vsync = true             # true | false
# width, height, x, y are saved automatically on exit

[audio]
master = 1.0             # 0.0..=1.0
bgm = 1.0                # 0.0..=1.0
sfx = 1.0                # 0.0..=1.0
# device = "Speakers"    # optional SDL playback device name

[input.keys]
X = "A"                  # SDL scancode name = DS button name
Z = "B"

[input.pads]
east = "A"               # SDL gamepad button name = DS button name

[log]
level = "info"           # error | warn | info | debug | trace
```

- Any invalid or out-of-range field resets only that field to its default with a warning.
- If `config.toml` is invalid TOML or non-UTF-8, `rescue` copies it to `config.toml.broken`, logs a warning, and starts with defaults.
- If an older `window.cfg` exists without `config.toml`, `rescue` migrates it automatically and renames `window.cfg` to `window.cfg.old`.

## 6. Saves, logs, and crash reports

User data is stored in:

- **Windows:** `%APPDATA%\rescue\`
- **Linux:** `$XDG_DATA_HOME/rescue/` (defaults to `~/.local/share/rescue/`)

| File / Folder | Purpose |
|---------------|---------|
| `suspend.sav` | Primary suspend save |
| `suspend.sav.bak1`–`.bak3` | Rotating backup saves (written when a valid save is replaced) |
| `suspend.sav.corrupt-<unix>` | Quarantined damaged save (never overwritten silently) |
| `logs/rescue.YYYY-MM-DD.log` | Daily rotating log files (up to 7 kept); override filter with `RESCUE_LOG` |
| `crashes/crash-<unix>.txt` | Panic crash reports (version, OS/arch, ROM SHA-1, backtrace, last 200 log lines) |

## 7. Troubleshooting

- **"ROM refused" or "no ROM configured":** verify `rom_path` in `config.toml` (or `RESCUE_ROM`) and check the file's SHA-1 against [`supported-dumps.md`](supported-dumps.md).
- **Broken `config.toml`:** `rescue` never fails to start on a damaged config; check `config.toml.broken` next to `config.toml` and fix or delete it.
- **Damaged save:** if `suspend.sav` is corrupted, `rescue` automatically tries `.bak1`–`.bak3`, renames the damaged file to `.corrupt-<unix>`, and shows a notice on screen.
- **Audio / GPU / controller issues:** check `logs/rescue.*.log` for SDL warnings; run with `RESCUE_LOG=debug` to log every input event and frame-time sample.
- **Windows console window:** `rescue.exe` currently opens with a console subsystem so startup diagnostics and crash-report paths are immediately visible.

## 8. Reporting bugs

If `rescue` panics, attach the generated `crashes/crash-<unix>.txt` file. Home directories and OS usernames are automatically scrubbed (`~` and `<user>`), and no ROM data is included.
