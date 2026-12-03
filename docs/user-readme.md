# rescue

`rescue` is a native PC reimplementation of Blue Rescue Team (NDS).

This package contains no game ROM or copyrighted assets. You must supply your
own legally acquired Blue Rescue Team (EUR, NDS) dump (SHA-1
`6f01887356268de39085df01490347bbcc3aa330`).

## Quick start

1. Extract this archive to any folder.
2. Create or edit `config.toml` in your user config directory:
   - Windows: `%APPDATA%\rescue\config.toml`
   - Linux:   `$XDG_CONFIG_HOME/rescue/config.toml` (default `~/.config/rescue/config.toml`)
   Add a line pointing to your `.nds` dump:
   ```toml
   rom_path = 'C:\path\to\your-dump.nds'   # use forward slashes on Linux
   ```
   (Alternatively, set the `RESCUE_ROM` environment variable.)
3. Run `rescue.exe` (Windows) or `./rescue` (Linux).
   On Windows, the Microsoft Visual C++ Redistributable (x64) is required.

## Controls

- D-Pad: Arrow keys
- A (Confirm / Attack): X
- B (Run / Cancel): Z
- X (Move Menu / Suspend): S
- Y (Items Menu): A
- L / R: Q / W
- Start (Team Menu): Enter
- Select (Options on Title/Menu, Stairs/Stairs prompt): Right Shift or Backspace
- Fullscreen: F11 | Next screen layout: F10 | Quit: Esc

## Documentation

Full setup, config reference, save/log/crash locations, and troubleshooting are
in `docs/setup.md`, `docs/supported-dumps.md`, and `docs/limitations.md` in the
repository.
