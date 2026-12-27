#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "${1:?usage: verify.sh PACKAGE_DIRECTORY VERSION}"
version=${2:?missing version}
sha256sum --check SHA256SUMS
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir "$scratch"/{deb,rpm,archive}
deb="corepilot_${version}_amd64.deb"
rpm="corepilot-$version-1.x86_64.rpm"
name="CorePilot-$version-linux-x86_64"
[[ $(dpkg-deb -f "$deb" Version) == "$version" ]]
[[ $(rpm -qp --qf '%{VERSION}' "$rpm") == "$version" ]]
dpkg-deb -x "$deb" "$scratch/deb"
rpm2cpio "$rpm" | (cd "$scratch/rpm" && cpio -idm --quiet --no-absolute-filenames)
tar -xzf "$name.tar.gz" -C "$scratch/archive"
tables="$scratch/archive/opt/corepilot/monitor/tables"
for root in "$scratch"/{archive,rpm,deb}; do
    app="$root/opt/corepilot"
    [[ $(readlink "$root/usr/bin/corepilot") == /opt/corepilot/corepilot ]]
    [[ $("$app/corepilot" --version) == "$version" ]]
    [[ $("$app/corepilot-service" --version) == "$version" ]]
    gpu_version=$("$app/corepilot-gpu" --version)
    [[ $gpu_version == "CorePilot GPU $version "* ]] || {
        echo "Expected CorePilot GPU $version, found $gpu_version" >&2
        exit 1
    }
    "$root/usr/bin/corepilot-setup" --help >/dev/null
    for f in corepilot-service plasma/corepilot-plasma monitor/missioncenter-magpie cpuid_tool; do
        test -x "$app/$f"
    done
    for f in monitor/{libcorepilot_monitor.so,hw.db,missioncenter.gresource,gschemas.compiled,locale/zh/LC_MESSAGES/missioncenter.mo}; do
        test -s "$app/$f"
    done
    runtime="$app/monitor/tables"
    if [[ -d $tables || -d $runtime ]]; then
        test -s "$runtime/COPYING.GTK"
        grep -Eq '^[0-9a-f]{64}  /[^ ]+/libgtk-4\.so\.1$' "$runtime/system.sha256"
        grep -aFq corepilot-table "$runtime/libgtk-4.so.1"
        if [[ $root == "$scratch/deb" ]]; then
            cmp "$tables/libgtk-4.so.1" "$runtime/libgtk-4.so.1"
            cmp "$tables/system.sha256" "$runtime/system.sha256"
        fi
        [[ $(COREPILOT_SYSTEM_GTK=1 "$app/corepilot" --version) == "$version" ]]
    fi
    for service in corepilot corepilot-gpu; do
        unit="$root/usr/lib/systemd/system/$service.service"
        grep -Fxq 'EnvironmentFile=/etc/corepilot/owner' "$unit"
        grep -Fxq 'ConditionPathExists=/etc/corepilot/owner' "$unit"
        if grep -q '@uid@' "$unit"; then exit 1; fi
    done
    test ! -e "$root/etc/corepilot/owner"
done
image="$PWD/$name.AppImage"
[[ $("$image" --appimage-extract-and-run --version) == "$version" ]]
(
    cd "$scratch"
    "$image" --appimage-extract >/dev/null
    test -x squashfs-root/AppRun
    test -s squashfs-root/opt/corepilot/monitor/libcorepilot_monitor.so
    test ! -e squashfs-root/opt/corepilot/corepilot-service
    test ! -e squashfs-root/opt/corepilot/corepilot-gpu
    test ! -e squashfs-root/opt/corepilot/monitor/tables
    if [[ -d $tables ]]; then
        grep -aFq corepilot-table squashfs-root/usr/lib/corepilot/libgtk-4.so.1
        cmp "$tables/COPYING.GTK" squashfs-root/usr/share/licenses/gtk/COPYING
    fi
)
