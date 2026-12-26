#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
export LC_ALL=C
umask 022

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

source /etc/os-release
[[ $EUID == 0 && $ID == ubuntu && $VERSION_ID == 22.04 ]] ||
    fail 'Run this script as root in an Ubuntu 22.04 container.'
[[ $(getconf GNU_LIBC_VERSION) == 'glibc 2.35' ]] ||
    fail 'Expected the Ubuntu 22.04 glibc 2.35 build environment.'
[[ -f /src/Cargo.lock && -f /src/gpu/Cargo.lock ]] ||
    fail 'Mount the CorePilot source tree at /src.'
[[ -x /toolchain/bin/cargo && -x /toolchain/bin/rustc ]] ||
    fail 'Mount the Rust toolchain at /toolchain.'
[[ -d /out && -w /out ]] || fail 'Mount a writable output directory at /out.'
cd /src

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export DEBIAN_FRONTEND=noninteractive
apt-get -o Acquire::Retries=3 update
apt-get -o Acquire::Retries=3 install -y --no-install-recommends \
    build-essential binutils ca-certificates curl git pkg-config \
    clang libclang-dev cmake libdrm-dev libvulkan-dev \
    bzip2 hwdata ninja-build patchelf python3-venv

# Use a fixed Meson release without changing the container's system Python.
python3 -m venv "$work/meson"
"$work/meson/bin/python" -m pip --isolated install --disable-pip-version-check \
    --no-deps --only-binary=:all: meson==1.7.2
meson="$work/meson/bin/meson"

archive=libdisplay-info_0.3.0.orig.tar.bz2
archive_sha256=915cc6713b7b2e173a90f9db248fb8994f9668171fecc1e9fded5e36bb34d890
curl -q --fail --silent --show-error --location --retry 3 \
    "https://deb.debian.org/debian/pool/main/libd/libdisplay-info/$archive" -o "$work/$archive"
printf '%s  %s\n' "$archive_sha256" "$work/$archive" | sha256sum --check -
tar -xjf "$work/$archive" -C "$work"

display_src="$work/libdisplay-info-0.3.0"
display_prefix="$work/display-info"
"$meson" setup "$work/display-build" "$display_src" \
    --prefix="$display_prefix" --libdir=lib --buildtype=release \
    --default-library=shared --wrap-mode=nodownload
"$meson" compile -C "$work/display-build"
"$meson" install -C "$work/display-build" --no-rebuild

export PATH="/toolchain/bin:$PATH"
export RUSTC=/toolchain/bin/rustc
export CARGO_HOME="$work/cargo"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"
export CARGO_NET_GIT_FETCH_WITH_CLI=true
export CARGO_NET_RETRY="${CARGO_NET_RETRY:-3}"
export PKG_CONFIG_PATH="$display_prefix/lib/pkgconfig"
pkg-config --exact-version=0.3.0 libdisplay-info
/toolchain/bin/cargo --version
/toolchain/bin/rustc --version

CARGO_TARGET_DIR="$work/service-target" /toolchain/bin/cargo build --locked --release \
    -p corepilot-service
CARGO_TARGET_DIR="$work/gpu-target" /toolchain/bin/cargo build --locked --release \
    --manifest-path gpu/Cargo.toml

service="$work/service-target/release/corepilot-service"
gpu="$work/gpu-target/release/corepilot-gpu"
display_lib="$display_prefix/lib/libdisplay-info.so.3"
patchelf --set-rpath /opt/corepilot/lib "$gpu"

gpu_dynamic=$(readelf --wide --dynamic "$gpu")
display_dynamic=$(readelf --wide --dynamic "$display_lib")
[[ $(patchelf --print-rpath "$gpu") == /opt/corepilot/lib &&
    $gpu_dynamic == *'(RUNPATH)'* &&
    $gpu_dynamic != *'(RPATH)'* ]] || fail 'Unexpected GPU ELF search path.'
[[ $gpu_dynamic == *'(NEEDED)'*'[libdisplay-info.so.3]'* &&
    $display_dynamic == *'(SONAME)'*'[libdisplay-info.so.3]'* ]] ||
    fail 'GPU binary and display library must use libdisplay-info.so.3.'

check_glibc() {
    local file=$1 versions required latest
    versions=$(readelf --wide --version-info "$file" |
        awk '/^Version needs section/ { needs = 1; next }
             needs {
                 for (i = 1; i < NF; i++)
                     if ($i == "Name:" && $(i+1) ~ /^GLIBC_/) print $(i+1)
             }' | sort -Vu)
    latest=none
    while IFS= read -r required; do
        [[ -n $required ]] || continue
        [[ $required =~ ^GLIBC_([0-9]+(\.[0-9]+)+)$ ]] ||
            fail "$file requires unsupported $required."
        dpkg --compare-versions "${BASH_REMATCH[1]}" le 2.35 ||
            fail "$file requires $required, above Ubuntu 22.04 glibc 2.35."
        latest=$required
    done <<< "$versions"
    printf '%s maximum GLIBC requirement: %s\n' "${file##*/}" "$latest"
}

check_glibc "$service"
check_glibc "$gpu"
check_glibc "$display_lib"

"$service" --version
LD_LIBRARY_PATH="$display_prefix/lib" "$gpu" --version

install -d -m 0755 /out/lib
install -m 0755 "$service" /out/corepilot-service
install -m 0755 "$gpu" /out/corepilot-gpu
install -m 0644 "$display_lib" /out/lib/libdisplay-info.so.3
install -m 0644 "$display_src/LICENSE" /out/LICENSE.libdisplay-info
