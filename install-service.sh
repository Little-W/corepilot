#!/bin/sh
set -eu
cd "$(dirname -- "$0")"
owner="$(id -u)"
if [ "$owner" -eq 0 ]; then
    echo "请用需要管理硬件的桌面用户安装，安装过程会使用 sudo。" >&2
    exit 1
fi
lib=/opt/corepilot
/usr/bin/python3 -I -S - "$lib" <<'PY'
from pathlib import Path
import sys
root = Path(sys.argv[1])
for directory in [*reversed(root.parents), root]:
    if directory.is_symlink() or (directory.exists() and (
            not directory.is_dir() or directory.stat().st_uid or directory.stat().st_mode & 0o022)):
        raise SystemExit(f"系统服务目录需要由 root 管理，无法安装到 {directory}")
PY
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/build/gpu}"
./gpu/build.sh
unit="$(mktemp)"
trap 'unlink "$unit"' EXIT
/usr/bin/python3 -I -S -B -c 'import sys; sys.path.insert(0, "."); import service'
sudo install -d -m 755 -o root -g root "$lib"
sudo install -m 755 -o root -g root "$CARGO_TARGET_DIR/release/corepilot-gpu" "$lib/"
sudo install -m 644 -o root -g root gpu/LICENSE.LACT "$lib/"
sudo install -m 644 -o root -g root gpu/io.corepilot.CorePilot.gpu.policy /usr/share/polkit-1/actions/
sed "s/@uid@/$owner/g" corepilot-gpu.service > "$unit"
sudo install -m 644 -o root -g root "$unit" /etc/systemd/system/corepilot-gpu.service
sudo systemctl daemon-reload

# Only import a trusted, root-managed configuration on the first installation.
sudo /usr/bin/python3 -I -S - <<'PYGPU'
import os, shutil
from pathlib import Path
source = Path("/etc/lact/config.yaml")
target = Path("/etc/corepilot/gpu/config.yaml")
for item in (target.parent.parent, target.parent, target):
    if item.is_symlink() or (item.exists() and (item.stat().st_uid or item.stat().st_mode & 0o022)):
        raise SystemExit(f"显卡服务配置必须由 root 管理，无法使用 {item}")
if not target.exists() and source.is_file():
    for item in (source.parent, source):
        if item.is_symlink() or item.stat().st_uid or item.stat().st_mode & 0o022:
            raise SystemExit(f"无法从 {item} 安全导入显卡方案")
    os.umask(0o077)
    target.parent.mkdir(parents=True, exist_ok=True)
    with source.open("rb") as src, target.with_suffix(".tmp").open("wb") as dest:
        shutil.copyfileobj(src, dest)
    target.with_suffix(".tmp").replace(target)
    print("已导入显卡方案")
PYGPU

previous=0
if systemctl is-active --quiet lactd.service; then
    previous=1
fi
if ! sudo systemctl restart corepilot-gpu.service ||
    ! /usr/bin/python3 -I -S -B -c 'import sys; sys.path.insert(0, "."); import lact_client; lact_client.list_profiles()'; then
    sudo systemctl stop corepilot-gpu.service
    if [ "$previous" = 1 ]; then sudo systemctl start lactd.service; fi
    echo "显卡服务未能启动，请查看 journalctl -u corepilot-gpu.service" >&2
    exit 1
fi
if systemctl is-enabled --quiet lactd.service 2>/dev/null; then
    sudo systemctl disable lactd.service
fi
sudo systemctl enable corepilot-gpu.service
sudo install -m 644 -o root -g root i18n.py service.py power_owner.py helper.py controller.py gpu_target.py gpu_boost.py hardware.py \
    telemetry.py peripherals.py profiles.py automation.py dell.py firmware.py memory_ifr.py memory_rom.py board_inventory.py pci_names.py lact_client.py "$lib/"
sed "s/@uid@/$owner/g" corepilot.service > "$unit"
sudo install -m 644 -o root -g root "$unit" /etc/systemd/system/corepilot.service
sudo systemctl daemon-reload
sudo systemctl enable corepilot.service
sudo systemctl restart corepilot.service
/usr/bin/python3 -I - <<'PY'
import json, socket, time
for attempt in range(60):
    try:
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(3)
            sock.connect("/run/corepilot/control.sock")
            msg = json.loads(sock.makefile("rb").readline())
            if msg.get("protocol") == 2:
                print("已连接 CorePilot 系统服务")
                break
    except (OSError,ValueError):
        time.sleep(.1)
else:
    raise SystemExit("连接服务失败。请查看 journalctl -u corepilot.service")
PY
