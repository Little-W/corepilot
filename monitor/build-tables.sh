#!/bin/sh
# Build a client-local GTK for the native process and service tables.
set -eu
cd "$(dirname -- "$0")/.."
base=${COREPILOT_BUILD:-"$PWD/build/gtk"}
dest="$base/out/tables"
version=4.24.2
test "$(pkg-config --modversion gtk4)" = "$version" || {
    echo "此构建适用于 GTK $version，当前客户端可直接使用系统 GTK。" >&2
    exit 1
}
host="$(pkg-config --variable=libdir gtk4)/libgtk-4.so.1"
test -f "$host"
mkdir -p "$dest"
work=$(mktemp -d "$base/tables.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
archive="$base/gtk-$version.tar.xz"
if [ ! -f "$archive" ]; then
    curl -q -fsSL --retry 3 "https://download.gnome.org/sources/gtk/4.24/gtk-$version.tar.xz" -o "$work/src.tar.xz"
    mv "$work/src.tar.xz" "$archive"
fi
echo "05561abc25d1b1400136bf79ab68830cb4b053d1922ae97e551b3f19755bf3cb  $archive" | sha256sum -c -
tar -xf "$archive" -C "$work"
src="$work/gtk-$version"
patch -d "$src" -p1 < monitor/gtk-tables.patch
meson setup "$work/out" "$src" --prefix=/usr --libdir=lib64 --buildtype=release \
    -Doptimization=2 -Dintrospection=disabled -Dmedia-gstreamer=disabled -Dprint-cups=disabled \
    -Dbuild-demos=false -Dbuild-tests=false -Dbuild-testsuite=false -Dbuild-examples=false \
    --wrap-mode=nofallback
ninja -C "$work/out" -j "${COREPILOT_JOBS:-4}" gtk/libgtk-4.so.1.2400.2
install -m755 "$work/out/gtk/libgtk-4.so.1.2400.2" "$work/libgtk-4.so.1"
patchelf --remove-rpath "$work/libgtk-4.so.1"
strip --strip-unneeded "$work/libgtk-4.so.1"
install -m644 "$src/COPYING" "$dest/COPYING.GTK"
sha256sum "$host" > "$work/system.sha256"
mv "$work/libgtk-4.so.1" "$dest/"
mv "$work/system.sha256" "$dest/"
