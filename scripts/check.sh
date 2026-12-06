#!/usr/bin/env bash
# Local gate script: runs all CI checks (fmt, deps, determinism, clippy, tests, doctests).
#
# Usage: scripts/check.sh [--require-rom] [DIR]
#   --require-rom  Fail if no ROM dump is configured (RESCUE_ROM or rescue.toml) and set
#                  RESCUE_REQUIRE_ROM=1 so ROM-gated tests cannot skip silently.
set -uo pipefail

require_rom=0
dir="."
while [ $# -gt 0 ]; do
  case "$1" in
    --require-rom) require_rom=1; shift ;;
    -h|--help) sed -n '2,6p' "$0"; exit 0 ;;
    *) dir="$1"; shift ;;
  esac
done

wt=$(cd "$dir" && pwd) || exit 2

if [ "$require_rom" = 1 ]; then
  if [ -z "${RESCUE_ROM:-}" ] && [ ! -f "$wt/rescue.toml" ]; then
    echo "check: FAIL (--require-rom: no ROM configured; set RESCUE_ROM or add $wt/rescue.toml)" >&2
    exit 1
  fi
  export RESCUE_REQUIRE_ROM=1
fi

if cargo nextest --version >/dev/null 2>&1; then
  tests="cargo nextest run --locked --workspace --no-tests=pass"
else
  tests="cargo test --locked --workspace"
fi

steps=(
  "fmt|cargo fmt --all --check"
  "deps|scripts/check-deps.sh"
  "determinism|scripts/check-determinism.sh"
  "clippy|cargo clippy --locked --workspace --all-targets -- -D warnings"
  "test|$tests"
  "doctest|cargo test --locked --workspace --doc"
)

failed=()
for s in "${steps[@]}"; do
  name=${s%%|*} cmd=${s#*|} t0=$SECONDS
  echo "==> $name: $cmd"
  if (cd "$wt" && bash -c "$cmd"); then
    echo "$name PASS $((SECONDS - t0))s"
  else
    echo "$name FAIL $((SECONDS - t0))s: $cmd"
    failed+=("$name")
  fi
done

if [ ${#failed[@]} -eq 0 ]; then
  echo "check: PASS (${#steps[@]}/${#steps[@]})"
else
  echo "check: FAIL (${failed[*]})"
  exit 1
fi
