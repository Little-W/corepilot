#!/bin/sh
# Build a client-local GTK for the native process and service tables.
set -eu
cd "$(dirname -- "$0")/.."
base=${COREPILOT_BUILD:-"$PWD/build/gtk"}
dest="$base/out/tables"
version=$(pkg-config --modversion gtk4)
host="$(pkg-config --variable=libdir gtk4)/libgtk-4.so.1"
test -f "$host"
mkdir -p "$dest"
work=$(mktemp -d "$base/tables.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
case "$version" in
    4.22.*)
        # Use the distribution's source package with its GTK updates applied.
        package=$(dpkg-query -W -f='${source:Package}=${source:Version}' libgtk-4-1)
        (cd "$work" && apt-get -o Acquire::Retries=3 source --only-source "$package")
        set -- "$work"/gtk4-*/
        test "$#" -eq 1 && test -f "$1/meson.build" || exit 1
        src=$1
        library=gtk/libgtk-4.so.1.2200.${version##*.}
        ;;
    4.24.2)
        archive="$base/gtk-$version.tar.xz"
        if [ ! -f "$archive" ]; then
            curl -q -fsSL --retry 3 "https://download.gnome.org/sources/gtk/4.24/gtk-$version.tar.xz" -o "$work/src.tar.xz"
            mv "$work/src.tar.xz" "$archive"
        fi
        echo "05561abc25d1b1400136bf79ab68830cb4b053d1922ae97e551b3f19755bf3cb  $archive" | sha256sum -c -
        tar -xf "$archive" -C "$work"
        src="$work/gtk-$version"
        library=gtk/libgtk-4.so.1.2400.2
        ;;
    *) echo "Unsupported GTK version: $version" >&2; exit 1 ;;
esac
patch -d "$src" -p1 --batch --fuzz=0 < monitor/gtk-tables.patch
meson setup "$work/out" "$src" --prefix=/usr --libdir=lib64 --buildtype=release \
    -Doptimization=2 -Dintrospection=disabled -Dmedia-gstreamer=disabled -Dprint-cups=disabled \
    -Dbuild-demos=false -Dbuild-tests=false -Dbuild-testsuite=false -Dbuild-examples=false \
    --wrap-mode=nofallback
ninja -C "$work/out" -j "${COREPILOT_JOBS:-4}" "$library"
install -m755 "$work/out/$library" "$work/libgtk-4.so.1"
patchelf --remove-rpath "$work/libgtk-4.so.1"
strip --strip-unneeded "$work/libgtk-4.so.1"
install -m644 "$src/COPYING" "$dest/COPYING.GTK"
sha256sum "$host" > "$work/system.sha256"
mv "$work/libgtk-4.so.1" "$dest/"
mv "$work/system.sha256" "$dest/"
