# SPDX-License-Identifier: GPL-3.0-only

corepilot_runtime="$appdir/usr/lib/corepilot"
corepilot_glibc="$corepilot_runtime/glibc"
corepilot_loader="$appdir/opt/corepilot-gtk/ld-linux-x86-64.so.2"

corepilot_use_private_glibc() {
    [ "${COREPILOT_APPIMAGE_FORCE_GLIBC:-0}" != 1 ] || return 0
    min_version=$(cat "$corepilot_runtime/min-glibc") || return 0
    host=$(getconf GNU_LIBC_VERSION 2>/dev/null) || return 0
    case $host in
        'glibc '*) host_version=${host#glibc } ;;
        *) return 0 ;;
    esac
    [ "$(printf '%s\n' "$min_version" "$host_version" | LC_ALL=C sort -V | head -n 1)" != "$min_version" ]
}

corepilot_exec_private() {
    if [ ! -x "$corepilot_loader" ] || [ ! -f "$corepilot_glibc/libc.so.6" ]; then
        printf '%s\n' 'CorePilot: the private glibc runtime is missing.' >&2
        exit 1
    fi
    # The loader option applies to this ELF only. Keep build-machine library
    # overrides out of the private process and its children.
    unset LD_LIBRARY_PATH LD_PRELOAD LD_AUDIT
    exec "$corepilot_loader" --library-path "$corepilot_glibc:$corepilot_runtime" "$@"
}
