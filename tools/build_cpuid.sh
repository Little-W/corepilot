#!/bin/sh
# Build the read-only identification utility as an unprivileged client component.
set -eu
cd "$(dirname -- "$0")/.."
work="$PWD/build/cpuid"
version=0.8.2
archive="$work/libcpuid-$version.tar.gz"
digest=f23e212e22ca22942cca87b18decdbce8a76d2b004c344a0789d0d26d14930d6
mkdir -p "$work"
if [ ! -f "$archive" ]; then
    curl --fail --location --retry 2 --max-time 80 \
        "https://codeload.github.com/anrieff/libcpuid/tar.gz/refs/tags/v$version" -o "$archive.part"
    mv "$archive.part" "$archive"
fi
printf '%s  %s\n' "$digest" "$archive" | sha256sum --check -
tar -xzf "$archive" -C "$work"
cmake -S "$work/libcpuid-$version" -B "$work/obj" -DCMAKE_BUILD_TYPE=Release \
    -DBUILD_SHARED_LIBS=OFF -DLIBCPUID_BUILD_DRIVERS=OFF -DLIBCPUID_ENABLE_DOCS=OFF
cmake --build "$work/obj" --parallel 3 --target cpuid_tool
install -m755 "$work/obj/cpuid_tool/cpuid_tool" "$work/cpuid_tool"
