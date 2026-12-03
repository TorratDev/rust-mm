# Profiling and frame-time diagnostics

## Built-in frame timing

`rescue` measures `tick + draw` time for every presented frame in a fixed microsecond histogram (100 us buckets up to 50 ms, plus overflow):

- Every 600 frames, `rescue_platform` logs `avg_frame_us`, `p99_frame_us`, and `max_frame_us` at `debug` level (enable with `RESCUE_LOG=debug` or `log.level = "debug"` in `config.toml`).
- On exit, `rescue` logs the summary for the full run at `info` level.

## Profiling build

`Cargo.toml` defines a `profiling` profile that keeps release optimizations while retaining full debug symbols:

```sh
cargo build --profile profiling -p rescue-game
```

### CPU profiling

- **Cross-platform (`samply`)**:
  ```sh
  cargo install samply
  samply record target/profiling/rescue --frames 3600 --campaign
  ```
- **Linux (`perf`)**:
  ```sh
  perf record -g --call-graph dwarf target/profiling/rescue --frames 3600 --campaign
  perf report
  ```
- **Windows (WPA / Superluminal)**: run `target/profiling/rescue.exe` under Windows Performance Recorder (WPR) and open the trace in Windows Performance Analyzer (WPA), or attach Superluminal directly to `rescue.exe`.

### Memory profiling

- **Linux (`heaptrack`)**:
  ```sh
  heaptrack target/profiling/rescue --frames 3600 --campaign
  heaptrack_gui heaptrack.rescue.*.zst
  ```
- **Windows**: use the Visual Studio Diagnostic Tools Heap Profiler or `samply` / ETW heap tracing against the `profiling` binary.

## Baseline (2026-12-03)

Measured headless on the development machine (Windows x86_64, `SDL_VIDEO_DRIVER=offscreen`, `SDL_AUDIO_DRIVER=dummy`, local EUR dump via `rescue.toml`):

```sh
cargo run --release -p rescue-game -- --frames 3600 --campaign
```

| Metric | Value |
|--------|-------|
| Ticks / Frames | 3600 / 3600 |
| `avg_frame_us` | 2,772 us (~2.77 ms) |
| `p99_frame_us` | 3,100 us (~3.10 ms) |
| `max_frame_us` | 6,162 us (~6.16 ms) |

Target frame budget at the DS rate (59.83 Hz) is ~16.7 ms (16,715 us); average frame time is ~16.6% of budget.

> [!NOTE]
> Verification on low-end / target player hardware (Steam Deck, older integrated GPUs, non-developer Windows/Linux installs) is an owner check tracked under #85.
