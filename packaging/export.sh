#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo 'Linux x86_64 is required.' >&2; exit 1; }
out=$(realpath -m "${1:-build/packages/dist}")
mkdir -p "$out"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
root="$scratch/root"
dist="$scratch/dist"
mkdir "$dist"
packaging/stage.sh "$root"
version=$("$root/opt/corepilot/corepilot" --version)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
grep -Fxq "version = \"$version\"" Cargo.toml
desktop-file-validate "$root/usr/share/applications/io.corepilot.CorePilot.desktop"
packaging/native.sh deb "$root" "$dist" "$version"
packaging/native.sh rpm "$root" "$dist" "$version"
name="CorePilot-$version-linux-x86_64"
tar --sort=name --numeric-owner --owner=0 --group=0 -czf "$dist/$name.tar.gz" -C "$root" opt usr
packaging/appimage.sh "$root" "$dist/$name.AppImage"
(
    cd "$dist"
    sha256sum ./*.deb ./*.rpm ./*.AppImage ./*.tar.gz > SHA256SUMS
)
packaging/verify.sh "$dist" "$version"
install -m644 "$dist"/*.{deb,rpm,tar.gz} "$dist/SHA256SUMS" "$out/"
install -m755 "$dist/$name.AppImage" "$out/"
printf 'CorePilot %s packages in %s\n' "$version" "$out"
