#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Reuse the tested AppImage desktop tree, keeping the two system services separate.
set -euo pipefail
cd "$(dirname "$0")/.."
dist=$(realpath -e "${1:-build/packages/dist}")
services=$(realpath -e "${2:-build/jammy}")
version=$("$services/corepilot-service" --version)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
grep -Fxq "version = \"$version\"" Cargo.toml
name="CorePilot-$version-linux-x86_64"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
root="$scratch/root"
app="$root/opt/corepilot"
mkdir -p "$app" "$scratch/dist"
tar -xzf "$dist/$name.tar.gz" -C "$root" usr
(
    cd "$scratch"
    "$dist/$name.AppImage" --appimage-extract >/dev/null
)
mv "$scratch/squashfs-root" "$app/desktop"
install -m755 "$services"/{corepilot-service,corepilot-gpu} "$app/"
install -Dm755 "$services/lib/libdisplay-info.so.3" "$app/lib/libdisplay-info.so.3"
install -m644 "$services/LICENSE.libdisplay-info" "$app/"
install -m755 packaging/native/desktop-launcher "$app/corepilot"
[[ $(patchelf --print-rpath "$app/corepilot-gpu") == /opt/corepilot/lib ]]
[[ $(LD_LIBRARY_PATH="$app/lib" "$app/corepilot-gpu" --version) == "CorePilot GPU $version "* ]]
[[ $("$app/corepilot" --version) == "$version" ]]
for binary in "$app/corepilot-service" "$app/corepilot-gpu" "$app/lib/libdisplay-info.so.3"; do
    max=$(readelf -VW "$binary" | sed -n 's/.*Name: GLIBC_\([0-9][0-9.]*\) .*/\1/p' | sort -V | tail -n 1)
    if [[ -z $max ]] || ! dpkg --compare-versions "$max" le 2.35; then
        echo "$binary requires glibc $max" >&2
        exit 1
    fi
done
packaging/native.sh deb-compat "$root" "$scratch/dist" "$version"
packaging/native.sh rpm-compat "$root" "$scratch/dist" "$version"
tar --sort=name --numeric-owner --owner=0 --group=0 -czf "$scratch/dist/$name-compat.tar.gz" -C "$root" opt usr
(
    cd "$scratch/dist"
    deb="corepilot-compat_${version}_amd64.deb"
    rpm="corepilot-compat-$version-1.x86_64.rpm"
    [[ $(dpkg-deb -f "$deb" Version) == "$version" ]]
    [[ $(rpm -qp --qf '%{VERSION}' "$rpm") == "$version" ]]
    rpm -qpR "$rpm" > "$scratch/rpm-requires"
    if grep -E 'lib(display-info|adwaita|gtk-4)|GLIBC_2\.(3[6-9]|[4-9][0-9])' "$scratch/rpm-requires"; then
        echo "Unexpected host dependencies in $rpm" >&2
        exit 1
    fi
    mkdir "$scratch/rpm" "$scratch/deb"
    rpm2cpio "$rpm" | (cd "$scratch/rpm" && cpio -idm --quiet --no-absolute-filenames)
    dpkg-deb -x "$deb" "$scratch/deb"
    for tree in "$scratch/rpm" "$scratch/deb"; do
        for file in corepilot corepilot-service corepilot-gpu lib/libdisplay-info.so.3 desktop/AppRun desktop/usr/lib/corepilot/libgtk-4.so.1; do
            cmp "$tree/opt/corepilot/$file" "$app/$file"
        done
        [[ $("$tree/opt/corepilot/corepilot" --version) == "$version" ]]
    done
)
install -m644 "$scratch/dist"/* "$dist/"
(
    cd "$dist"
    sha256sum ./*.deb ./*.rpm ./*.AppImage ./*.tar.gz > SHA256SUMS
    sha256sum -c SHA256SUMS
)
