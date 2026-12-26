#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Run only in the disposable Ubuntu test container.
set -euo pipefail
[[ -f /.dockerenv && -d /packages && -f /checks/check-window.sh ]]
source /etc/os-release
[[ $ID == ubuntu && $VERSION_ID == "${1:?Ubuntu version required}" ]]
getconf GNU_LIBC_VERSION
cd /packages
sha256sum -c SHA256SUMS
deb=(./corepilot-compat_*_amd64.deb)
image=(./CorePilot-*-linux-x86_64.AppImage)
[[ ${#deb[@]} == 1 && ${#image[@]} == 1 ]]
export DEBIAN_FRONTEND=noninteractive
apt-get -o Acquire::Retries=3 update
apt-get -o Acquire::Retries=3 install -y --no-install-recommends \
    "${deb[0]}" dbus-daemon xvfb xauth xdotool fonts-dejavu-core
version=$(dpkg-deb -f "${deb[0]}" Version)
app=/opt/corepilot
[[ $(corepilot --version) == "$version" ]]
[[ $("$app/corepilot-service" --version) == "$version" ]]
[[ $("$app/corepilot-gpu" --version) == "CorePilot GPU $version "* ]]
ldd "$app/corepilot-gpu" | grep -F 'libdisplay-info.so.3 => /opt/corepilot/lib/libdisplay-info.so.3'
"$app/corepilot-service" init-lock
test -f /run/corepilot.lock
corepilot-setup --help >/dev/null
useradd -m -s /bin/bash tester
runuser -u tester -- /checks/check-window.sh /usr/bin/corepilot
install -m755 "${image[0]}" /tmp/CorePilot.AppImage
runuser -u tester -- /checks/check-window.sh /tmp/CorePilot.AppImage --appimage-extract-and-run
apt-get remove --purge -y corepilot
test ! -e "$app/corepilot"
