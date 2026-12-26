#!/bin/sh
set -eu
cd "$(dirname -- "$0")"
owner="$(id -u)"
if [ "$owner" -eq 0 ]; then
    echo "请用需要管理硬件的桌面用户安装，安装过程会使用 sudo。" >&2
    exit 1
fi
lib=/opt/corepilot
check_root_dir() {
    dir="$1"
    while :; do
        if [ -L "$dir" ]; then
            echo "系统服务目录需要由 root 管理，无法安装到 $dir" >&2
            exit 1
        fi
        if [ -e "$dir" ]; then
            if [ ! -d "$dir" ]; then
                echo "系统服务目录需要由 root 管理，无法安装到 $dir" >&2
                exit 1
            fi
            uid="$(stat -c '%u' "$dir")"
            mode="$(stat -c '%a' "$dir")"
            if [ "$uid" -ne 0 ] || [ $((0$mode & 022)) -ne 0 ]; then
                echo "系统服务目录需要由 root 管理，无法安装到 $dir" >&2
                exit 1
            fi
        fi
        [ "$dir" = "/" ] && break
        dir="$(dirname -- "$dir")"
    done
}
check_root_dir "$lib"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/build/gpu}"
./gpu/build.sh
rust_target="${COREPILOT_RUST_TARGET_DIR:-$PWD/build/rust}"
CARGO_TARGET_DIR="$rust_target" cargo build --release --locked -p corepilot-service
unit="$(mktemp)"
trap 'unlink "$unit"' EXIT
sudo install -d -m 755 -o root -g root "$lib"
sudo install -m 755 -o root -g root "$CARGO_TARGET_DIR/release/corepilot-gpu" "$lib/"
sudo install -m 755 -o root -g root "$rust_target/release/corepilot-service" "$lib/"
sudo install -m 644 -o root -g root gpu/LICENSE.LACT "$lib/"
sudo install -m 644 -o root -g root gpu/io.corepilot.CorePilot.gpu.policy /usr/share/polkit-1/actions/
sed "s/@uid@/$owner/g" corepilot-gpu.service > "$unit"
sudo install -m 644 -o root -g root "$unit" /etc/systemd/system/corepilot-gpu.service
sudo systemctl daemon-reload

# Only import a trusted, root-managed configuration on the first installation.
sudo sh -eu <<'SHGPU'
check_root_path() {
    p="$1"
    if [ -L "$p" ]; then
        echo "显卡服务配置必须由 root 管理，无法使用 $p" >&2
        exit 1
    fi
    if [ -e "$p" ]; then
        uid="$(stat -c '%u' "$p")"
        mode="$(stat -c '%a' "$p")"
        if [ "$uid" -ne 0 ] || [ $((8#$mode & 022)) -ne 0 ]; then
            echo "显卡服务配置必须由 root 管理，无法使用 $p" >&2
            exit 1
        fi
    fi
}
source="/etc/lact/config.yaml"
target="/etc/corepilot/gpu/config.yaml"
for item in /etc/corepilot /etc/corepilot/gpu "$target"; do
    check_root_path "$item"
done
if [ ! -e "$target" ] && [ -f "$source" ]; then
    for item in /etc/lact "$source"; do
        check_root_path "$item"
    done
    umask 077
    mkdir -p /etc/corepilot/gpu
    install -m 600 -o root -g root "$source" "$target.tmp"
    mv -f "$target.tmp" "$target"
    echo "已导入显卡方案"
fi
SHGPU

previous=0
if systemctl is-active --quiet lactd.service; then
    previous=1
fi
if ! sudo systemctl restart corepilot-gpu.service ||
    ! "$lib/corepilot-service" check-lact; then
    sudo systemctl stop corepilot-gpu.service
    if [ "$previous" = 1 ]; then sudo systemctl start lactd.service; fi
    echo "显卡服务未能启动，请查看 journalctl -u corepilot-gpu.service" >&2
    exit 1
fi
if systemctl is-enabled --quiet lactd.service 2>/dev/null; then
    sudo systemctl disable lactd.service
fi
sudo systemctl enable corepilot-gpu.service
sudo rm -rf "$lib"/__pycache__ "$lib"/*.py
sed "s/@uid@/$owner/g" corepilot.service > "$unit"
sudo install -m 644 -o root -g root "$unit" /etc/systemd/system/corepilot.service
sudo systemctl daemon-reload
sudo systemctl enable corepilot.service
sudo systemctl restart corepilot.service
"$lib/corepilot-service" wait-ready
