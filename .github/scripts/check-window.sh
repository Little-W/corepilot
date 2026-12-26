#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
if [[ -S /run/corepilot/control.sock ]]; then
    echo 'Run this check in an isolated environment without a hardware service.' >&2
    exit 1
fi
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export HOME="$scratch"
export XDG_RUNTIME_DIR="$HOME/run" XDG_CONFIG_HOME="$HOME/config"
export XDG_CACHE_HOME="$HOME/cache" XDG_DATA_HOME="$HOME/data"
export GTK_A11Y=none GDK_BACKEND=x11 GSK_RENDERER=cairo GSETTINGS_BACKEND=memory
export GIO_USE_VFS=local GIO_USE_VOLUME_MONITOR=unix
export XDG_CURRENT_DESKTOP=GNOME
unset WAYLAND_DISPLAY COREPILOT_MONITOR COREPILOT_BIN
mkdir -m700 "$XDG_RUNTIME_DIR"
timeout 45 xvfb-run -a -s '-screen 0 1280x960x24' dbus-run-session -- bash -euc '
    "$@" &
    pid=$!
    for attempt in {1..100}; do
        kill -0 "$pid"
        window=$(xdotool search --onlyvisible --class ".*CorePilot.*" | head -1)
        if [[ -n $window ]]; then
            xdotool windowfocus "$window"
            sleep 1
            xdotool key ctrl+b
            sleep 1
            xdotool getwindowgeometry "$window"
            xdotool key ctrl+q
            wait "$pid"
            exit 0
        fi
        sleep 0.25
    done
    echo "The CorePilot window did not open" >&2
    exit 1
' check-window "$@"
