#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
    printf '%s\n' 'Usage: plasma/build.sh OUTPUT_DIRECTORY' >&2
    exit 2
fi

source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mkdir -p -- "$1"
output_dir=$(CDPATH= cd -- "$1" && pwd)
staging=$(mktemp -d "$output_dir/.corepilot-plasma.XXXXXX")
trap 'rm -rf -- "$staging"' EXIT

qt_packages='Qt6Quick Qt6Qml Qt6Widgets Qt6Gui Qt6Core wayland-client'
pkg-config --exists $qt_packages
moc=$(pkg-config --variable=libexecdir Qt6Core)/moc
qt_cflags=$(pkg-config --cflags $qt_packages)
qt_libs=$(pkg-config --libs $qt_packages)
kf_include=$(pkg-config --variable=prefix Qt6Core)/include/KF6/KWindowSystem
"$moc" $qt_cflags "$source_dir/main.cpp" -o "$staging/main.moc"
"${CXX:-c++}" -std=c++17 -fPIC -O2 -Wall -Wextra $qt_cflags -I"$staging" -I"$kf_include" \
    "$source_dir/main.cpp" -o "$staging/corepilot-plasma" -lLayerShellQtInterface -lKF6WindowSystem $qt_libs
for qml in Main.qml PowerPanel.qml; do
    if [ "$source_dir" != "$output_dir" ]; then
        cp -- "$source_dir/$qml" "$output_dir/$qml"
    fi
done
mv -f -- "$staging/corepilot-plasma" "$output_dir/corepilot-plasma"
