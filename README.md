# rescue: a native Rust port of Blue Rescue Team

`rescue` is a project to rebuild **Pokémon Mystery Dungeon: Blue Rescue Team** (Nintendo DS, EUR) as a native Windows and Linux program written in Rust, with SDL3 for the platform layer.

It does not emulate the DS, and it does not run the original ARM code. The approach is:

1. **Reverse engineer** the original ARM9 binary and its overlays (with Ghidra, driven by `ghidra-cli`) to learn the data formats, the execution model, and the game rules.
2. **Parse** the game's own files from the user's dump (`formats`, `data`, `nds`).
3. **Reimplement** the rules in a deterministic, headless simulation (`sim`), and check the results against traces from the original game.
4. **Draw and play** the result with a renderer and platform layer (`render`, `audio`, `platform`, `apps/game`).

The project never ships game data. You supply your own dump of a cartridge you own.

**Status:** tracked in the [epic issues](https://github.com/TorratDev/rust-mm/issues?q=label%3Aepic) and [GitHub Releases](https://github.com/TorratDev/rust-mm/releases).

## For players

If you want to run a build with your own Blue Rescue Team (EUR, NDS) dump:

- [User setup guide](docs/setup.md) — installation, `config.toml`, controls, Options menu, saves, logs, and troubleshooting
- [Supported dumps](docs/supported-dumps.md) — required SHA-1 and how to verify your dump
- [Known limitations](docs/limitations.md) — what is adapted, placeholder, or not yet implemented

## Legal

- **You supply the dump.** The repository never contains a ROM, a patch against one, or a link to one. Extracted assets, screenshots of game graphics, save files, and ROM-derived tables are never committed. See [`docs/legal.md`](docs/legal.md).
- **Dumps are identified by SHA-1.** Tools accept only supported dumps and refuse anything else with a message printing the computed hash. See [`docs/supported-dumps.md`](docs/supported-dumps.md).
- **Neutral naming.** Crates, binaries, and packages use the `rescue` prefix. "Pokémon" and Nintendo trademarks do not appear in names. The game's title appears only in documentation, to say which game a fact describes.
- **Red is read-only.** The `pret/pmd-red` decompilation (Red Rescue Team, GBA) has no license file. It is used as a reference for logic only; its code and data are never copied. It is fetched into the ignored `reference/` folder with [`tools/fetch_pmd_red.sh`](tools/fetch_pmd_red.sh).

| ID (`rescue_nds::rom::RomId`) | Game | Platform | Region | Size (bytes) | SHA-1 |
|-------------------------------|------|----------|--------|--------------|-------|
| `BlueRescueTeamEur` | Blue Rescue Team | NDS | EUR | 33,554,432 | `6f01887356268de39085df01490347bbcc3aa330` |

Check your dump with `sha1sum your-dump.nds`.

## Getting started

### Prerequisites

- **Rust 1.97.0**, pinned in [`rust-toolchain.toml`](rust-toolchain.toml). Components `rustfmt` and `clippy` are installed by rustup automatically.
- **A C toolchain and CMake.** SDL3 is built from source (`sdl3` with `build-from-source-static`), so no system SDL binary is needed.
- **Linux:** the system packages required by the SDL and GL build.
- **Windows:** MSVC. CI builds both `x86_64-pc-windows-msvc` and `x86_64-unknown-linux-gnu`.
- **Optional:** `cargo-nextest` for the test runner, `cargo-fuzz` (Linux, with the nightly toolchain in `fuzz/`) for the fuzz targets.

### Build and run

```bash
cargo build --workspace
cargo run -p rescue-game
cargo run -p rescue-game -- --frames 120    # stop after N ticks (or set RESCUE_FRAMES)
```

### Point the tools at your dump

Tools that need game data read the dump from one of these, in order:

1. the `RESCUE_ROM` environment variable, or
2. `rom_path = "..."` in a `rescue.toml` file in the working directory (git-ignored). Use single quotes for Windows paths: `rom_path = 'C:\roms\my-dump.nds'`.

```bash
export RESCUE_ROM=~/roms/my-dump.nds
cargo run -p rescue-asset-viewer              # browse the dump
cargo run -p rescue-asset-viewer -- index build -o rescue-index.tsv
cargo run -p rescue-asset-viewer -- index search kao025
```

Exports from the viewer go to `extracted/png/`, which is git-ignored and for local use only.

## Checks

Run all local checks (formatting, dependency rule, determinism, clippy, workspace tests, and doctests) with one command:

```bash
scripts/check.sh
scripts/check.sh --require-rom               # fails if no dump is configured
```

You can also run tests directly:

```bash
cargo test --workspace                       # or: cargo nextest run --workspace
RESCUE_ROM=~/roms/my-dump.nds cargo nextest run --workspace --no-capture
RESCUE_REQUIRE_ROM=1 RESCUE_ROM=~/roms/my-dump.nds cargo nextest run --workspace
```

- Without a dump, ROM-gated tests print `SKIPPED <test>: no ROM configured` and pass.
- `RESCUE_REQUIRE_ROM=1` turns a missing dump into a failure, so a local run cannot skip silently.
- See [`docs/rom-tests.md`](docs/rom-tests.md) for how ROM-gated tests work.

Fuzz targets live in `fuzz/` (nightly Rust on Unix-like systems):

```bash
cd fuzz && cargo fuzz run formats_gfx
```

## Documentation and contributing

All design docs, format specs, reverse-engineering notes, the roadmap, verification log, and progress maps live in [`docs/index.md`](docs/index.md).

Read [`CONTRIBUTING.md`](CONTRIBUTING.md) and [`CLAUDE.md`](CLAUDE.md) before contributing.
