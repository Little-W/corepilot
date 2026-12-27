#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname "$0")/.."
root=${1:?usage: packaging/stage.sh EMPTY_DIRECTORY}
mkdir -p "$root"
if [[ -n $(ls -A "$root") ]]; then
    echo "Expected an empty package directory: $root" >&2
    exit 1
fi
app=$root/opt/corepilot
monitor=${COREPILOT_BUILD:-build/gtk}/out
rust=${COREPILOT_RUST_TARGET_DIR:-build/rust}/release
gpu=${COREPILOT_GPU_TARGET_DIR:-build/gpu}/release
install -d "$app"/{monitor,plasma} "$root/usr/bin" "$root/usr/lib/systemd/system"
install -m755 "$rust"/{corepilot,corepilot-service} "$gpu/corepilot-gpu" build/cpuid/cpuid_tool "$app/"
install -m644 corepilot.svg GUIDE.md GUIDE.en.md LICENSE LICENSE.libcpuid LICENSE.undervolt gpu/LICENSE.LACT "$app/"
install -m755 build/plasma/corepilot-plasma "$app/plasma/"
install -m644 plasma/{Main,PowerPanel}.qml "$app/plasma/"
install -m755 "$monitor"/{libcorepilot_monitor.so,missioncenter-magpie} "$app/monitor/"
install -m644 "$monitor"/{COPYING.MissionCenter,LICENSE.*,gschemas.compiled,hw.db,missioncenter.gresource} "$app/monitor/"
if [[ -d "$monitor/tables" ]]; then
    sha256sum -c "$monitor/tables/system.sha256"
    install -Dm755 "$monitor/tables/libgtk-4.so.1" -t "$app/monitor/tables"
    install -m644 "$monitor/tables"/{system.sha256,COPYING.GTK} "$app/monitor/tables/"
fi
for mo in "$monitor"/locale/*/LC_MESSAGES/missioncenter.mo; do
    install -Dm644 "$mo" "$app/monitor/${mo#"$monitor/"}"
done
ln -s /opt/corepilot/corepilot "$root/usr/bin/corepilot"
install -m755 packaging/corepilot-setup "$root/usr/bin/"
for service in corepilot corepilot-gpu; do
    sed -e '/^\[Unit\]$/a ConditionPathExists=/etc/corepilot/owner' \
        -e 's|^Environment=COREPILOT_UID=@uid@$|EnvironmentFile=/etc/corepilot/owner|' \
        "$service.service" > "$root/usr/lib/systemd/system/$service.service"
done
install -Dm644 gpu/io.corepilot.CorePilot.gpu.policy -t "$root/usr/share/polkit-1/actions"
install -Dm644 io.corepilot.CorePilot.desktop -t "$root/usr/share/applications"
for name in io.corepilot.CorePilot corepilot; do
    install -Dm644 corepilot.svg "$root/usr/share/icons/hicolor/scalable/apps/$name.svg"
done
