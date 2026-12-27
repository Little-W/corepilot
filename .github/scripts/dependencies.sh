#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Ubuntu 26.04 x86_64
set -euo pipefail
packages=(build-essential pkg-config curl git ca-certificates)
case "${1:-}" in
    desktop)
        packages+=(libgtk-4-dev libadwaita-1-dev cmake libwayland-dev
            liblayershellqtinterface-dev libkf6windowsystem-dev qt6-base-dev
            qt6-declarative-dev qt6-declarative-dev-tools qt6-qpa-plugins
            qml6-module-qtqml-workerscript qml6-module-qtquick qml6-module-qtquick-window
            qml6-module-qtquick-controls qml6-module-qtquick-layouts qml6-module-qtquick-shapes
            qml6-module-qtquick-templates qml6-module-qttest qml6-module-org-kde-kirigami
            qml6-module-org-kde-ksvg plasma-desktoptheme fonts-noto-cjk dbus-daemon xvfb xauth)
        ;;
    monitor)
        packages+=(libgtk-4-dev libadwaita-1-dev python3-venv gettext libglib2.0-dev-bin patch
            libglib2.0-dev libxml2-utils python3-gi gir1.2-adw-1
            clang libclang-dev cmake libgbm-dev libudev-dev libdrm-dev libvulkan-dev
            libdbus-1-dev libelf-dev libpci-dev)
        ;;
    gpu)
        packages+=(clang libclang-dev cmake libdrm-dev libdisplay-info-dev libvulkan-dev)
        ;;
    tables)
        sudo tee /etc/apt/sources.list.d/gtk-source.sources <<'EOF'
Types: deb-src
URIs: https://archive.ubuntu.com/ubuntu
Suites: resolute resolute-updates resolute-security
Components: main
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF
        packages+=(libgtk-4-dev libvulkan-dev libdrm-dev libxcursor-dev libxinerama-dev
            libxdamage-dev libjpeg-dev libtiff-dev libpng-dev libxrandr-dev libxi-dev
            libxfixes-dev libepoxy-dev libxkbcommon-dev libwayland-dev wayland-protocols
            libharfbuzz-dev libfribidi-dev libglib2.0-dev meson ninja-build glslc
            gettext patchelf patch dpkg-dev sassc)
        ;;
    package)
        packages+=(libgtk-4-dev libadwaita-1-dev libgbm1 libdisplay-info3
            liblayershellqtinterface6 libkf6windowsystem6 libqt6quick6 libqt6widgets6
            desktop-file-utils dpkg-dev rpm rpm2cpio cpio squashfs-tools patchelf
            libglib2.0-bin adwaita-icon-theme librsvg2-common dbus-daemon xvfb xauth xdotool gsettings-desktop-schemas libgdk-pixbuf2.0-bin
            libgdk-pixbuf-2.0-dev shared-mime-info)
        ;;
    *) echo 'Expected desktop, monitor, gpu, tables or package' >&2; exit 2 ;;
esac
sudo apt-get -o Acquire::Retries=3 update
sudo apt-get -o Acquire::Retries=3 install -y --no-install-recommends "${packages[@]}"
