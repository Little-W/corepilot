#!/bin/sh
set -eu
cd "$(dirname -- "$0")"
if [ "$(id -u)" -eq 0 ]; then
    echo "请使用桌面账户安装。" >&2
    exit 1
fi
client_only=0
autostart=0
for option in "$@"; do
    case "$option" in
        --client-only) client_only=1 ;;
        --autostart) autostart=1 ;;
        *) echo "用法：./install.sh [--client-only] [--autostart]" >&2; exit 2;;
    esac
done
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
app_dir="$data_dir/corepilot/gtk"
bin_dir="$HOME/.local/bin"
icons="$data_dir/icons/hicolor/scalable/apps"
assets="${COREPILOT_BUILD:-$PWD/build/gtk}/out"
panel="$PWD/build/plasma"
cpuid="$PWD/build/cpuid/cpuid_tool"
if [ ! -x "$cpuid" ] && [ ! -x /usr/bin/cpuid_tool ]; then
    if ! ./tools/build_cpuid.sh; then
        echo "使用内核提供的处理器信息。部分 CPU 代号和工艺可能不可用。" >&2
    fi
fi
if [ ! -x "$panel/corepilot-plasma" ] || [ plasma/placement.h -nt "$panel/corepilot-plasma" ] ||
    [ plasma/main.cpp -nt "$panel/corepilot-plasma" ] ||
    [ plasma/build.sh -nt "$panel/corepilot-plasma" ]; then
    if ! ./plasma/build.sh "$panel"; then
        echo "未构建 KDE 面板，使用 GTK 电源快捷面板。" >&2
        panel=""
    fi
fi
if [ ! -f "$assets/libcorepilot_monitor.so" ] ||
    [ monitor/corepilot.patch -nt "$assets/libcorepilot_monitor.so" ] ||
    [ monitor/scroll.patch -nt "$assets/libcorepilot_monitor.so" ]; then
    ./monitor/build.sh
fi
/usr/bin/python3 -sE - <<'PY'
import gi, cairo
gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Gtk, Adw
if Gtk.get_minor_version() < 22 or Adw.get_minor_version() < 9:
    raise SystemExit("需要 GTK 4.22 和 Libadwaita 1.9 或更高版本。")
import app
PY
for item in libcorepilot_monitor.so missioncenter-magpie missioncenter.gresource gschemas.compiled hw.db locale/zh/LC_MESSAGES/missioncenter.mo; do
    test -f "$assets/$item" || { echo "请先运行 ./monitor/build.sh" >&2; exit 1; }
done
if [ "$client_only" = 0 ]; then ./install-service.sh; fi
install -d "$bin_dir" "$app_dir/monitor" "$data_dir/applications" "$icons"
install -m644 app.py i18n.py service_text.py gtk_*.py hardware.py automation.py dell.py firmware.py memory_ifr.py memory_rom.py ru_guide.py lact_client.py \
    inventory.py cpu_inventory.py gpu_inventory.py board_inventory.py pci_names.py LICENSE.libcpuid \
    recorder.py peripherals.py profiles.py benchmark.py telemetry.py corepilot.svg GUIDE.md GUIDE.en.md \
    LICENSE LICENSE.undervolt LICENSE.waywallen gpu/LICENSE.LACT "$app_dir"
if [ -x "$cpuid" ]; then install -m755 "$cpuid" "$app_dir/"; fi
install -m644 "$assets"/COPYING.MissionCenter "$assets"/LICENSE.* "$assets"/gschemas.compiled \
    "$assets"/hw.db "$assets"/missioncenter.gresource "$app_dir/monitor"
install -m755 "$assets"/libcorepilot_monitor.so "$assets"/missioncenter-magpie "$app_dir/monitor"
cp -R "$assets/locale" "$app_dir/monitor/"
if [ -f "$assets/tables/libgtk-4.so.1" ] && [ -f "$assets/tables/system.sha256" ] &&
    sha256sum --status -c "$assets/tables/system.sha256"; then
    install -d "$app_dir/monitor/tables"
    install -m644 "$assets/tables/COPYING.GTK" "$assets/tables/system.sha256" "$app_dir/monitor/tables/"
    install -m755 "$assets/tables/libgtk-4.so.1" "$app_dir/monitor/tables/libgtk-4.so.1.new"
    mv -f "$app_dir/monitor/tables/libgtk-4.so.1.new" "$app_dir/monitor/tables/libgtk-4.so.1"
fi
if [ -n "$panel" ]; then
    install -d "$app_dir/plasma"
    install -m644 plasma/Main.qml plasma/PowerPanel.qml "$app_dir/plasma"
    install -m755 "$panel/corepilot-plasma" "$app_dir/plasma"
fi
install -m644 corepilot.svg "$icons/io.corepilot.CorePilot.svg"
install -m644 corepilot.svg "$icons/corepilot.svg"
/usr/bin/python3 -I -S - "$app_dir" "$bin_dir/corepilot" "$data_dir/applications" <<'PY'
import shlex,sys
from pathlib import Path
app,launcher,dest=map(Path,sys.argv[1:])
cmd=shlex.join(["/usr/bin/python3","-sE",str(app/"app.py")])
launcher.write_text("#!/bin/sh\nunset PYTHONHOME PYTHONPATH COREPILOT_MONITOR\nexport COREPILOT_BIN="+shlex.quote(str(launcher))+'\nexec '+cmd+' "$@"\n')
launcher.chmod(0o755)
entry=Path("io.corepilot.CorePilot.desktop")
(dest/entry.name).write_text(entry.read_text().replace("Exec=corepilot", f'Exec="{launcher}"'))
PY
"$bin_dir/corepilot" --version
if [ "$autostart" = 1 ]; then
    COREPILOT_BIN="$bin_dir/corepilot" /usr/bin/python3 -sE -c 'from gtk_prefs import _autostart; _autostart(True)'
    echo "CorePilot 将在登录桌面时启动到系统托盘。"
fi
echo "CorePilot 已安装到 $bin_dir/corepilot"
