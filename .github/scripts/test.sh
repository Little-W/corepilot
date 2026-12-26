#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname "$0")/../.."
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export XDG_RUNTIME_DIR="$scratch/run" XDG_CONFIG_HOME="$scratch/config"
export XDG_CACHE_HOME="$scratch/cache" XDG_DATA_HOME="$scratch/data"
mkdir -m700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$XDG_DATA_HOME"
unset WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS
export GTK_A11Y=none GDK_BACKEND=x11 GSK_RENDERER=cairo GSETTINGS_BACKEND=memory
export GNOTIFICATION_BACKEND=gtk COREPILOT_TEST_PRIVATE_BUS=1
session=(xvfb-run -a -s '-screen 0 1450x1800x24' dbus-run-session --)
"${session[@]}" cargo test --locked --workspace -- --test-threads=1
cargo test --locked -p corepilot-app -- --ignored --list > "$scratch/list"
sed -n 's/: test$//p' "$scratch/list" > "$scratch/ui-tests"
test -s "$scratch/ui-tests"
while read -r name; do
    "${session[@]}" cargo test --locked -p corepilot-app -- --ignored --exact "$name" --test-threads=1
done < "$scratch/ui-tests"
"${session[@]}" env QT_QPA_PLATFORM=xcb QT_QUICK_BACKEND=software \
    "$(pkg-config --variable=bindir Qt6Core)/qmltestrunner" -input tests/tst_powerpanel.qml
