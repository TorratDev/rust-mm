#!/usr/bin/env bash
# Runtime probe and golden-trace repeatability check on dust (replaces the Phase 0 V7 script, #666).
#
# Without arguments, runs the Rust probe toolkit and trace-harness unit tests.
# With ROM [STATE] [WORKDIR], builds rescue-trace-harness and verifies that two golden-trace
# captures from the same state and inputs produce identical traces.
#
# Needs: Rust toolchain (rust-toolchain.toml) and dust-headless on PATH or in $DUST_HEADLESS.
# Usage: verification/v7-trace/run_v7.sh [ROM [STATE [WORKDIR]]]
set -euo pipefail

repo="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$repo"

if [ $# -eq 0 ]; then
  cargo test --locked -p rescue-emu-probe -p rescue-trace-harness
  exit 0
fi

rom="$1"
state="${2:-}"
work="${3:-$(mktemp -d)}"
mkdir -p "$work"

cargo build --locked --release -p rescue-trace-harness
bin="$repo/target/release/rescue-trace-harness"

if [ -z "$state" ]; then
  state="$work/floor1.state"
  "$bin" capture "$rom" --make-state "$state"
fi

echo "== golden-trace capture repeatability (x2)"
for i in 1 2; do
  "$bin" capture "$rom" "$work/run$i.jsonl" --state "$state" \
    --turn-inputs "$repo/verification/v7-trace/turn_inputs.txt" --frames 600 --scenario v7_check
done

if cmp -s "$work/run1.jsonl" "$work/run2.jsonl"; then
  echo "PASS golden-trace captures identical"
else
  echo "FAIL golden-trace captures differ"
  exit 1
fi
