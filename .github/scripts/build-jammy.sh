#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname "$0")/../.."
toolchain=$(rustc --print sysroot)
mkdir -p build/{ci,jammy}
docker run --rm \
    -v "$PWD:/src:ro" -v "$toolchain:/toolchain:ro" -v "$PWD/build/jammy:/out" \
    ubuntu:22.04 bash /src/.github/scripts/jammy-services.sh
tar -czf build/ci/jammy.tar.gz build/jammy
