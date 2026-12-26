#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
export LC_ALL=C

die() {
    printf 'AppImage: %s\n' "$*" >&2
    exit 1
}

[[ $# == 2 && $2 == *.AppImage ]] ||
    die 'Usage: packaging/appimage.sh <stage-root> <output.AppImage>'
[[ $(uname -m) == x86_64 ]] || die 'An x86_64 Linux build host is required.'
for tool in mksquashfs readelf patchelf sha256sum glib-compile-schemas realpath; do
    command -v "$tool" >/dev/null || die "Required build tool is missing: $tool"
done

stage=$(realpath -e -- "$1")
[[ ! -L $2 ]] || die "Output is a symbolic link: $2"
output=$(realpath -m -- "$2")
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
desktop_id=io.corepilot.CorePilot
client="$stage/opt/corepilot"
desktop="$stage/usr/share/applications/$desktop_id.desktop"
icons="$stage/usr/share/icons/hicolor/scalable/apps"

for executable in corepilot cpuid_tool monitor/missioncenter-magpie; do
    [[ -f $client/$executable && -x $client/$executable ]] ||
        die "Missing staged executable: $client/$executable"
done
for asset in corepilot.svg monitor/libcorepilot_monitor.so monitor/gschemas.compiled \
    monitor/hw.db monitor/missioncenter.gresource; do
    [[ -f $client/$asset ]] || die "Missing staged client asset: $client/$asset"
done
[[ -f $desktop && -f $icons/$desktop_id.svg ]] ||
    die "Missing staged desktop entry or application icon for $desktop_id"
[[ ! -e $output || -f $output ]] || die "Expected a file for the output: $output"

work=$(mktemp -d "${TMPDIR:-/tmp}/corepilot-appimage.XXXXXXXX")
output_temp=
cleanup() {
    find "$work" -type d -exec chmod u+w -- {} +
    rm -rf -- "$work"
    if [[ -n $output_temp ]]; then rm -f -- "$output_temp"; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# AppImage Type 2 upstream release and its published asset digest.
runtime_url=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
runtime_sha256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
runtime="$work/runtime-x86_64"
if [[ -n ${COREPILOT_APPIMAGE_RUNTIME:-} ]]; then
    cp -- "$COREPILOT_APPIMAGE_RUNTIME" "$runtime"
else
    command -v curl >/dev/null || die 'curl is required to fetch the AppImage runtime.'
    curl --fail --silent --show-error --location --retry 3 \
        --proto '=https' --proto-redir '=https' --output "$runtime" "$runtime_url"
fi
printf '%s  %s\n' "$runtime_sha256" "$runtime" | sha256sum --check --status ||
    die 'AppImage runtime SHA-256 verification failed.'

appdir="$work/CorePilot.AppDir"
payload="$appdir/opt/corepilot"
libdir="$appdir/usr/lib/corepilot"
share="$appdir/usr/share"
mkdir -p -- "$payload" "$libdir" "$share/applications" "$share/icons/hicolor/scalable/apps"

# Stage only desktop-client files. The patched host GTK selector is unnecessary here.
cp -a -- "$client/corepilot" "$client/cpuid_tool" "$client/corepilot.svg" "$payload/"
for doc in "$client"/GUIDE*.md "$client"/LICENSE* "$client"/COPYING*; do
    if [[ -f $doc ]]; then cp -a -- "$doc" "$payload/"; fi
done
asset_dirs=(monitor)
if [[ -d $client/plasma ]]; then asset_dirs+=(plasma); fi
tar -C "$client" --exclude=corepilot-service --exclude=corepilot-gpu \
    --exclude=monitor/tables -cf - "${asset_dirs[@]}" | tar -C "$payload" -xf -
while IFS= read -r -d '' link; do
    target=$(realpath -e -- "$link") || die "Broken client resource link: $link"
    [[ $(readlink -- "$link") != /* && $target == "$payload"/* ]] ||
        die "Client resource link leaves the bundle: $link"
done < <(find "$payload" -type l -print0)

for name in "$desktop_id.svg" corepilot.svg; do
    if [[ -f $icons/$name ]]; then
        install -m 644 -- "$icons/$name" "$share/icons/hicolor/scalable/apps/$name"
    fi
done
sed -E '/^TryExec=/d; s#^Exec=("[^"]+"|[^[:space:]]+)#Exec=corepilot#; s/^Icon=.*/Icon=io.corepilot.CorePilot/' \
    "$desktop" > "$share/applications/$desktop_id.desktop"
ln -s -- "usr/share/applications/$desktop_id.desktop" "$appdir/$desktop_id.desktop"
ln -s -- "usr/share/icons/hicolor/scalable/apps/$desktop_id.svg" "$appdir/$desktop_id.svg"
ln -s -- "$desktop_id.svg" "$appdir/.DirIcon"

install -m 755 -- "$script_dir/appimage/AppRun" "$appdir/AppRun"
install -m 644 -- "$script_dir/appimage/LICENSE.AppImage-runtime" "$payload/LICENSE.AppImage-runtime"
# Use the host loader for dependency discovery, with the generic x86_64 library variants.
loader=/lib64/ld-linux-x86-64.so.2
[[ -x $loader ]] || die "Missing GNU dynamic loader: $loader"
source "$script_dir/appimage/gtk-runtime.sh"
bundle_gtk_runtime

# Both entry points share the client assets. The compatibility loader lives
# next to the GTK entry point so /proc/self/exe still identifies this directory.
gtk_client="$appdir/opt/corepilot-gtk"
mkdir -p -- "$gtk_client/plasma"
ln -- "$payload/corepilot" "$gtk_client/corepilot"
for item in "$payload"/*; do
    name=${item##*/}
    case $name in corepilot|plasma) continue ;; esac
    ln -s -- "../corepilot/$name" "$gtk_client/$name"
done
# A non-executable file prevents discovery of a separately installed Qt panel.
install -m 644 /dev/null "$gtk_client/plasma/corepilot-plasma"

bundle_private_glibc
install -m 644 -- "$script_dir/appimage/loader-env.sh" "$libdir/loader-env.sh"
for helper in "$payload/cpuid_tool" "$payload/monitor/missioncenter-magpie"; do
    if readelf -l -- "$helper" | grep -F INTERP >/dev/null; then
        mv -- "$helper" "$helper.elf"
        install -m 755 -- "$script_dir/appimage/helper" "$helper"
    fi
done

find "$appdir" -type d -exec chmod 0755 -- {} +
mkdir -p -- "$(dirname -- "$output")"
output_temp=$(mktemp -- "$(dirname -- "$output")/.corepilot.AppImage.XXXXXXXX")
mksquashfs "$appdir" "$work/payload.squashfs" -noappend -all-root -no-xattrs \
    -comp gzip -processors "${COREPILOT_APPIMAGE_JOBS:-2}" -no-progress -quiet
cat -- "$runtime" "$work/payload.squashfs" > "$output_temp"
chmod 755 -- "$output_temp"
mv -fT -- "$output_temp" "$output"
output_temp=
printf '%s\n' "$output"
