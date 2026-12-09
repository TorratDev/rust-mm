#!/usr/bin/env bash
# Reproducible release build of `rescue` for a target triple.
#
# Usage: scripts/release-build.sh <target-triple>
set -euo pipefail

target="${1:?usage: scripts/release-build.sh <target-triple>}"

SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)"
CARGO_INCREMENTAL=0
RESCUE_BUILD_ID="$(git rev-parse --short=12 HEAD)"
export SOURCE_DATE_EPOCH CARGO_INCREMENTAL RESCUE_BUILD_ID

cargo_home="${CARGO_HOME:-$HOME/.cargo}"
remap="--remap-path-prefix=$PWD=/build/rescue --remap-path-prefix=$cargo_home=/cargo"

case "$target" in
  *-msvc)
    extra="-C link-arg=/Brepro"
    ;;
  *)
    extra=""
    c_remap="-ffile-prefix-map=$PWD=/build/rescue -ffile-prefix-map=$cargo_home=/cargo"
    export CFLAGS="${c_remap}${CFLAGS:+ $CFLAGS}"
    export CXXFLAGS="${c_remap}${CXXFLAGS:+ $CXXFLAGS}"
    ;;
esac

export RUSTFLAGS="${remap} ${extra} ${RUSTFLAGS:-}"
echo "Building rescue for ${target} (SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH}, RESCUE_BUILD_ID=${RESCUE_BUILD_ID})"
cargo build --locked --release -p rescue-game --target "$target"
