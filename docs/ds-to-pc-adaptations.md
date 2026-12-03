# DS-to-PC Adaptations

This document summarizes how Pokémon Mystery Dungeon: Blue Rescue Team's Nintendo DS hardware features map to desktop execution in `apps/game` and `crates/render`.

## Dual-Screen Layouts
Blue Rescue Team uses two `256x192` screens (`Screen::Top` and `Screen::Bottom`):
- `rescue-render` (`crates/render/src/screens.rs`) supports five window arrangements selectable via `--layout` on the CLI or `F10` at runtime:
  - `vertical` (default): top screen stacked above bottom screen.
  - `side`: top and bottom screens side-by-side.
  - `top`: top screen only.
  - `overlay`: top screen primary with compact bottom minimap overlay.
  - `large`: upscaled single-focus layout.
- Scale and inter-screen gap are configurable with `--scale <N>` and `--gap <N>`; `F11` toggles fullscreen.

## Input and Touch-Free Navigation
All Nintendo DS inputs map cleanly to keyboard and gamepad bindings without requiring touch/stylus input:
- **D-Pad**: Arrow keys (diagonals via two directions, or holding `R` to lock to diagonals).
- **A / Confirm / Attack**: `X` key.
- **B / Run / Cancel**: `Z` key (`A+B` passes a turn in place).
- **X / Move Menu (and Suspend)**: `S` key (`Select` inside Moves toggles move linking on slots 2–4).
- **Y / Items Menu**: `A` key.
- **L / R**: `Q` / `W` keys.
- **Start / Team Menu (Tactics & IQ)**: `Enter`.
- **Select / Ground & Stairs Prompt**: `Right Shift` or `Backspace`.
- **Debug Controls**: `F5` pause, `F6` single-tick step, `Tab` fast-forward.

Every menu (`Moves`, `Items`, `Ground`, `Give`, `ShopConfirm`, `StairsConfirm`, and `Team/Tactics/IQ`) renders directly onto the bottom screen via `GameText` (`kanji_a`/`fontpal` or ASCII fallback) and is navigable entirely via D-pad and face buttons.

## Saves and Quicksaves
- Native desktop saves use the `RSAV` format (`crates/save/src/lib.rs`), capturing full deterministic simulation snapshots, resume tables, and out-of-dungeon progression (`roster`, `friend_areas`, `storage`, `savings`, `story_vars`, `kecleon_shop`/`wares`, and `suspended_dungeon`).
- Original Nintendo DS `.sav` and DeSmuME `.dsv` images import via `crates/save/src/ds.rs`, decoding Copy A/B fallback, all 8 main save sections, and suspended dungeon quicksaves (Flash sectors 16–20, `0x4800` bytes).
