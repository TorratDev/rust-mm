# Scripts

## Golden-trace capture (`rescue-trace-harness capture`)

Records a golden trace from your own retail dump, in the format of [`docs/golden-traces.md`](../docs/golden-traces.md). It drives the `dust` DS emulator (`dust-headless`) over gRPC through [`crates/emu-probe`](../crates/emu-probe) and reads the input lists in [`verification/v7-trace`](../verification/v7-trace). After writing, it reads the file back with `rescue_trace::read_trace` and fails if the read-back differs. Runtime probes live in [`apps/probes`](../apps/probes).

### Setup

1. Rust, with the toolchain in [`rust-toolchain.toml`](../rust-toolchain.toml).
2. `dust-headless` built from our [`TorratDev/dust`](https://github.com/TorratDev/dust) fork (`cargo build --release -p dust-headless`), either on `PATH` or pointed to by `DUST_HEADLESS`.
3. Your dump, SHA-1 `6f01887356268de39085df01490347bbcc3aa330` (see [`docs/supported-dumps.md`](../docs/supported-dumps.md)). Keep it outside the repository, or in the git-ignored `roms/` folder.
4. Optional `--firmware fw.bin`: firmware dump with the reference MAC (`00:09:BF:12:34:56`) so the boot seed matches historical baselines (keep outside the repository).

### Use

Make a save state at the first dungeon floor (once per ROM):

```sh
export DUST_HEADLESS=/path/to/dust/target/release/dust-headless
cargo run --release -p rescue-trace-harness -- capture /path/to/dump.nds --make-state /work/floor1.state --firmware /work/fw.bin
```

Record a trace from that state (the turn inputs from `verification/v7-trace/turn_inputs.txt`, 3000 frames):

```sh
cargo run --release -p rescue-trace-harness -- capture /path/to/dump.nds /work/run1.jsonl --state /work/floor1.state --firmware /work/fw.bin --scenario turn_inputs_a30
```

Run it again with another output name and compare the two files. They must be identical. Output and states hold decoded state from your dump, so keep them out of the repository. The state file's `.json` sidecar records the boot inputs that reached the dungeon.

Without `--state`, the synced boot replays from power-on each time.

### Probes

All runtime probes are Rust binaries in `apps/probes/src/bin/`:

```sh
cargo run --release -p rescue-probes --bin <probe_name> -- <args...>
```

## Issue creation (`gh-issue.sh`)

Creates an issue with its real GitHub relations, not only mentions in the body: labels, assignee (default `@me`), the parent (sub-issue link) and "blocked by" dependencies. With `--issue N` it adds them to an existing issue instead. Needs `gh`, logged in.

```
scripts/gh-issue.sh --title "sim: wild monster spawn" --body-file body.md --label enhancement --parent 73 --blocked-by 358 --blocked-by 437
scripts/gh-issue.sh --issue 451 --parent 73 --blocked-by 358 --blocked-by 437
```

`--dry-run` prints the `gh` calls without running them.

## Pull requests (`gh-pr.sh`)

Opens a PR with `Closes #N` (`--closes N`) or `Refs #N` (`--refs N`) as the first line of the body, assigned to `@me`, against `main`. For `--refs` it refuses a title or body that says close, fix or resolve next to an issue number, because GitHub would close the issue on merge. `--dry-run` prints the call and the body.

```
scripts/gh-pr.sh --draft --title "sim: wild monster spawn" --body-file body.md --closes 451
```

## Session cut by a usage limit (`session-limit-pr.sh`)

Runs as the `StopFailure` hook in `.claude/settings.json`. When a session stops on a usage or rate limit, it writes the user's prompts and Claude's text replies to `docs/handoff/<session>.md`, commits that file with any uncommitted work (on a new `claude/session-limit-<id>` branch when on `main`), pushes, and opens a draft PR, or comments on the branch's open PR. Other API errors are ignored. Try it with `--dry-run`, which only writes the notes file:

```
echo '{"transcript_path":"<path>.jsonl","cwd":".","session_id":"test","error":"rate_limit"}' | scripts/session-limit-pr.sh --dry-run
```
