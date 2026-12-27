#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
set -eu
export LC_ALL=C
umask 022

usage() {
    echo "Usage: packaging/native.sh deb|rpm|deb-compat|rpm-compat STAGE OUTPUT VERSION" >&2
    exit 2
}

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

[ "$#" -eq 4 ] || usage
format=${1%-compat}
variant=${1#"$format"}
case "$format" in
    deb) builder=dpkg-deb ;;
    rpm) builder=rpmbuild ;;
    *) usage ;;
esac
case "$4" in
    ''|[!0-9]*|*[!a-zA-Z0-9.+~]*)
        fail 'Use a DEB/RPM version such as 3.8.1 or 3.8.1~rc1.' ;;
esac
version=$4
command -v "$builder" >/dev/null 2>&1 || fail "Missing build tool: $builder"
command -v readelf >/dev/null 2>&1 || fail 'Missing binutils tool: readelf'
stage=$(realpath -e -- "$2") || fail "Cannot open stage: $2"
[ -d "$stage" ] && [ "$stage" != / ] || fail 'Use a staging directory.'

[ -n "$3" ] || usage
out=$(realpath -m -- "$3") || fail "Cannot resolve output directory: $3"
case "$out/" in
    "$stage/"*) fail 'Use an output directory outside the stage.' ;;
esac
mkdir -p -- "$out"
templates=$(CDPATH= cd -- "$(dirname -- "$0")/native" && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/corepilot-native.XXXXXXXX")
partial=
cleanup() {
    if [ -n "$partial" ]; then rm -f -- "$partial"; fi
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

payload=$work/payload
for dir in \
    opt opt/corepilot usr usr/bin usr/lib usr/lib/systemd usr/lib/systemd/system \
    usr/share usr/share/applications usr/share/icons usr/share/icons/hicolor \
    usr/share/icons/hicolor/scalable usr/share/icons/hicolor/scalable/apps \
    usr/share/polkit-1 usr/share/polkit-1/actions
do
    [ -d "$stage/$dir" ] && [ ! -L "$stage/$dir" ] || fail "Expected a staged directory: /$dir"
    install -d -m 0755 "$payload/$dir"
done
cp -a --no-preserve=ownership,xattr,context -- "$stage/opt/corepilot/." "$payload/opt/corepilot/"
if [ "$format$variant" = rpm ] && [ -n "${COREPILOT_RPM_TABLES:-}" ]; then
    tables="$payload/opt/corepilot/monitor/tables"
    install -d -m 0755 "$tables"
    install -m 0755 "$COREPILOT_RPM_TABLES/libgtk-4.so.1" "$tables/"
    install -m 0644 "$COREPILOT_RPM_TABLES/system.sha256" "$COREPILOT_RPM_TABLES/COPYING.GTK" "$tables/"
fi
case "$variant" in
    -compat)
        client=desktop/opt/corepilot
        [ -x "$payload/opt/corepilot/desktop/AppRun" ] && [ -x "$payload/opt/corepilot/corepilot" ] ||
            fail 'Missing desktop launcher.'
        ;;
    '') client=. ;;
esac
[ -d "$payload/opt/corepilot/$client/monitor" ] && [ ! -L "$payload/opt/corepilot/$client/monitor" ] ||
    fail 'Missing monitor directory.'

[ -L "$stage/usr/bin/corepilot" ] &&
    [ "$(readlink -- "$stage/usr/bin/corepilot")" = /opt/corepilot/corepilot ] ||
    fail 'Expected /usr/bin/corepilot to link to /opt/corepilot/corepilot.'
cp -P -- "$stage/usr/bin/corepilot" "$payload/usr/bin/corepilot"

copy_file() {
    [ -f "$stage/$2" ] && [ ! -L "$stage/$2" ] || fail "Expected a staged file: /$2"
    install -m "$1" -- "$stage/$2" "$payload/$2"
}
[ -x "$stage/usr/bin/corepilot-setup" ] || fail 'Expected an executable /usr/bin/corepilot-setup.'
copy_file 0755 usr/bin/corepilot-setup
for file in \
    usr/lib/systemd/system/corepilot.service \
    usr/lib/systemd/system/corepilot-gpu.service \
    usr/share/applications/io.corepilot.CorePilot.desktop \
    usr/share/icons/hicolor/scalable/apps/corepilot.svg \
    usr/share/icons/hicolor/scalable/apps/io.corepilot.CorePilot.svg \
    usr/share/polkit-1/actions/io.corepilot.CorePilot.gpu.policy
do
    copy_file 0644 "$file"
done

# The portable desktop has its own launchers for the private runtime.
if [ -n "$variant" ]; then
    set -- lib/libdisplay-info.so.3
else
    set -- corepilot monitor/missioncenter-magpie
fi
for file in \
    corepilot-service corepilot-gpu \
    "$client/monitor/libcorepilot_monitor.so" "$@"
do
    binary="$payload/opt/corepilot/$file"
    [ -f "$binary" ] && [ ! -L "$binary" ] && [ -x "$binary" ] ||
        fail "Expected an executable staged ELF file: /opt/corepilot/$file"
    header=$(readelf -hW "$binary") || fail "Cannot read ELF header: $file"
    printf '%s\n' "$header" | grep -q 'Class:.*ELF64' &&
        printf '%s\n' "$header" | grep -q 'Machine:.*Advanced Micro Devices X86-64' ||
        fail "Expected a Linux x86_64 payload: $file"
    readelf -VW "$binary" >> "$work/elf-versions"
done
if [ -f "$payload/opt/corepilot/cpuid_tool" ]; then
    readelf -VW "$payload/opt/corepilot/cpuid_tool" >> "$work/elf-versions"
fi
display_info_abi=$(
    readelf -dW "$payload/opt/corepilot/corepilot-gpu" |
        sed -n 's/.*(NEEDED).*\[libdisplay-info\.so\.\([0-9][0-9]*\)\].*/\1/p'
)
case "$display_info_abi" in
    ''|*[!0-9]*) fail 'Cannot determine the libdisplay-info ABI required by corepilot-gpu.' ;;
esac

# Files under /opt/corepilot are traversed by privileged services.
find "$payload/opt/corepilot" -type d -exec chmod 0755 {} +
find "$payload/opt/corepilot" -type f -exec chmod a-s,go-w {} +

write_deb_script() {
    {
        printf '#!/bin/sh\n'
        cat "$templates/service-lifecycle.sh"
        printf '\n%s\n' "$2"
    } > "$payload/DEBIAN/$1"
    chmod 0755 "$payload/DEBIAN/$1"
}

case "$format" in
    deb)
        installed_size=$(du -sk -- "$payload" | awk '{print $1}')
        glibc_min=$(
            sed -n 's/.*Name: GLIBC_\([0-9][0-9.]*\) .*/\1/p' "$work/elf-versions" |
                sort -V | tail -n 1
        )
        libc=libc6
        if [ -n "$glibc_min" ]; then libc="libc6 (>= $glibc_min)"; fi
        install -d -m 0755 "$payload/DEBIAN"
        sed -e "s|@VERSION@|$version|g" \
            -e "s|@LIBC@|$libc|g" \
            -e "s|@DISPLAY_INFO_ABI@|$display_info_abi|g" \
            -e "s|@INSTALLED_SIZE@|$installed_size|g" \
            "$templates/deb$variant.control" > "$payload/DEBIAN/control"
        write_deb_script postinst 'if [ "${1:-}" = configure ]; then refresh_services; fi'
        write_deb_script prerm 'if [ "${1:-}" = remove ]; then remove_services; fi'
        write_deb_script postrm 'if [ "${1:-}" = remove ]; then reload_services; fi'
        artifact="corepilot${variant}_${version}_amd64.deb"
        dpkg-deb --root-owner-group --build "$payload" "$work/$artifact"
        result="$work/$artifact"
        ;;
    rpm)
        compat=0
        if [ -n "$variant" ]; then compat=1; fi
        topdir=$work/rpm
        install -d -m 0755 "$topdir"
        {
            sed -e "s|@VERSION@|$version|g" \
                -e "s|@DISPLAY_INFO_ABI@|$display_info_abi|g" "$templates/corepilot.spec"
            printf '\n%%posttrans\n'
            cat "$templates/service-lifecycle.sh"
            printf '\nrefresh_services\n\n%%preun\n'
            cat "$templates/service-lifecycle.sh"
            printf '\nif [ "$1" -eq 0 ]; then remove_services; fi\n\n%%postun\n'
            cat "$templates/service-lifecycle.sh"
            printf '\nif [ "$1" -eq 0 ]; then reload_services; fi\n'
        } > "$topdir/corepilot.spec"
        COREPILOT_PACKAGE_PAYLOAD=$payload rpmbuild --target x86_64 --nodeps \
            --define "corepilot_compat $compat" \
            --define "_topdir $topdir" --define "_tmppath $work" -bb "$topdir/corepilot.spec"
        artifact="corepilot$variant-$version-1.x86_64.rpm"
        result="$topdir/RPMS/x86_64/corepilot-$version-1.x86_64.rpm"
        ;;
esac

partial=$(mktemp "$out/.$artifact.XXXXXXXX")
install -m 0644 -- "$result" "$partial"
mv -fT -- "$partial" "$out/$artifact"
partial=
printf '%s\n' "$out/$artifact"
