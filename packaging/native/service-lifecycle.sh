# SPDX-License-Identifier: GPL-3.0-only

manager_running() {
    [ "${DPKG_ROOT:-/}" = / ] && [ -d /run/systemd/system ]
}

refresh_services() {
    if manager_running && command -v systemctl >/dev/null 2>&1 &&
        systemctl daemon-reload; then
        if command -v deb-systemd-invoke >/dev/null 2>&1; then
            deb-systemd-invoke try-restart corepilot-gpu.service corepilot.service || :
        else
            systemctl try-restart corepilot-gpu.service corepilot.service || :
        fi
    fi
}

remove_services() {
    if command -v systemctl >/dev/null 2>&1; then
        if manager_running; then
            systemctl stop corepilot.service corepilot-gpu.service || :
        fi
        systemctl --root="${DPKG_ROOT:-/}" disable corepilot.service corepilot-gpu.service || :
    fi
}

reload_services() {
    if manager_running && command -v systemctl >/dev/null 2>&1; then
        systemctl daemon-reload || :
    fi
}
