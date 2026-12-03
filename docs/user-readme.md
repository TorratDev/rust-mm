# rescue

`rescue` is a native PC reimplementation of Blue Rescue Team (NDS).

This package contains no game ROM or copyrighted assets. You must supply your
own legally acquired Blue Rescue Team (EUR, NDS) dump (SHA-1
`6f01887356268de39085df01490347bbcc3aa330`).

## Quick start

1. Set `rom_path` in your `config.toml` (or set the `RESCUE_ROM` environment
   variable) to point to your `.nds` dump:
   - Windows: `%APPDATA%\rescue\config.toml`
   - Linux: `~/.config/rescue/config.toml`
2. Run `rescue` (or `rescue.exe`).
3. Press `Select` (Right Shift or Backspace) on the title screen or main menu
   to open the in-game Options menu.

See `docs/setup.md` in the repository for the full user guide, controls, and
troubleshooting.
