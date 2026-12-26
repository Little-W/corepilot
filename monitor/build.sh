#!/bin/sh
set -eu
cd "$(dirname -- "$0")/.."
root="$PWD"
work="${COREPILOT_BUILD:-$root/build/gtk}"
source="$work/mission"
export BUILD_ROOT="$work/out" CARGO_HOME="${CARGO_HOME:-$work/cargo}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" CARGO_NET_GIT_FETCH_WITH_CLI=true
export CARGO_PROFILE_RELEASE_OPT_LEVEL=1 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=32 CARGO_PROFILE_RELEASE_STRIP=symbols
version=985880706f6cc917ebc64ca17aa812db6f2bc0a1
if [ ! -d "$source/.git" ]; then
    mkdir -p "$work"
    git init -q "$source"
    git -C "$source" remote add origin https://gitlab.com/mission-center-devs/mission-center.git
fi
if ! git -C "$source" rev-parse --verify HEAD >/dev/null 2>&1; then
    git -C "$source" fetch --depth=1 origin "$version"
    git -C "$source" checkout -q --detach "$version"
fi
test "$(git -C "$source" rev-parse HEAD)" = "$version"
git -C "$source" submodule update --init --recursive --jobs 3
for patch in "$root/monitor/corepilot.patch" "$root/monitor/scroll.patch" "$root/monitor/processes.patch" "$root/monitor/gpu-env.patch"; do
    if ! git -C "$source" apply --check --reverse "$patch" 2>/dev/null; then
        git -C "$source" apply "$patch"
    fi
done
if ! git -C "$source/subprojects/graph-widget" apply --check --reverse "$root/monitor/graph-resize.patch" 2>/dev/null; then
    git -C "$source/subprojects/graph-widget" apply "$root/monitor/graph-resize.patch"
fi
./monitor/assets.sh "$source" "$BUILD_ROOT"
cd "$source"
cargo build --lib --release --locked --target-dir "$work/target"
cd subprojects/magpie
native="$work/magpie-target/release/build/native"
mkdir -p "$native"
nv=d189acfae5d9a14d2c5522f417c35038a5a86443
if [ ! -f "$native/$nv.tar.gz" ]; then
    curl -q -fsSL --retry 3 "https://codeload.github.com/Syllo/nvtop/tar.gz/$nv" -o "$native/$nv.tar.gz.tmp"
    mv "$native/$nv.tar.gz.tmp" "$native/$nv.tar.gz"
fi
echo "4b9a706b0cb78d0039b59fa1bd6c9ab21b180e3439929a8358e274c7e693b6c6  $native/$nv.tar.gz" | sha256sum -c -
cargo rustc --release --locked --target-dir "$work/magpie-target" --bin magpie -- -Cstrip=none
install -m755 "$work/magpie-target/release/magpie" "$BUILD_ROOT/missioncenter-magpie"
install -m755 "$work/target/release/libcorepilot_monitor.so" "$BUILD_ROOT/"
