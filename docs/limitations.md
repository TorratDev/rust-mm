# Known limitations and deviations

This document lists what `rescue` currently adapts, omits, or leaves incomplete compared to Blue Rescue Team (NDS).

## Graphics and UI

- When a supported ROM is configured, title art, dialogue font/text, dungeon tilesets, and monster/item sprites load from the dump.
- Without a ROM (or if an asset fails to load), colored placeholder blocks are drawn (`apps/game/src/draw.rs`).
- Some menus (such as the in-game Options menu) use the port's dialogue text box renderer rather than original ROM menu layouts.

## Audio

- Native playback of Blue's DS sound format (`rescue-audio` SDAT sequencer and synthesizer, #66) is implemented: when a supported ROM is configured, `sound.sbin` is loaded into the mixer for BGM and UI SFX playback. Blue's `sound.sbin` contains 0 `STRM` entries (`INFO STRM` has 0 slots).
- Without a ROM (or if audio fails to initialize), playback stays silent.
- Master, BGM, and SFX volume levels and `audio.device` selection (by SDL playback device name) are wired in `config.toml` and the Options menu; if a configured `audio.device` is not found, `rescue` logs a warning and falls back to the default playback device.

## DS-only and link features

- **Friend Rescue** and **Trade Items** require the DS wireless link and are not available (selecting them in the main menu displays an unavailable notice).
- **Wonder Mail** (rescue password system) is not ported yet and displays an unavailable notice.
- **Adventure Log** shows what the port's suspend save holds (the suspended run's floors and team) rather than Blue's full career record.

## Dual screens and input

- The DS's two `256x192` screens are composited into a single window with five selectable layouts (`vertical`, `side`, `top`, `overlay`, `large`), configurable in `config.toml`, the Options menu, `--layout`, or `F10`. See [`ds-to-pc-adaptations.md`](ds-to-pc-adaptations.md).
- Left-clicking the bottom screen sends DS touch coordinates (`on_touch`), while all menus and dungeon/ground gameplay are also navigable via keyboard and gamepad.
- **Rebinding controls** is file-only: edit `[input.keys]` and `[input.pads]` in `config.toml`. The in-game Options menu shows `Controls: config.toml`. Reserved platform keys (`Esc`, `F5`, `F6`, `Tab`, `F10`, `F11`) cannot be rebound.

## Saves

- Native desktop gameplay uses a single `RSAV` suspend save slot (`suspend.sav`) with three rotating backups (`.bak1`–`.bak3`) and `.corrupt-<unix>` quarantine on damage.
- Original DS `.sav` / `.dsv` save reading is implemented in `crates/save/src/ds.rs` for import/verification.

## Platform support

- Verified in CI headless containers (`ubuntu:22.04` and `fedora:latest`) and on the Windows development machine.
- Clean-machine testing on real Windows 10/11 and Linux desktop installs, GPU/driver variety, and physical controller hot-plugging remain open under #85 (tracked in [`release.md`](release.md)).
