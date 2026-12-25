#!/bin/sh
set -eu
cd "$(dirname -- "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/build/gpu}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
cargo build --release --locked --manifest-path gpu/Cargo.toml
"$CARGO_TARGET_DIR/release/corepilot-gpu" --version
