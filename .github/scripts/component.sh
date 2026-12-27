#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p build/ci
case "${1:-}" in
    desktop)
        export CARGO_TARGET_DIR="$PWD/build/rust"
        .github/scripts/test.sh
        cargo build --release --locked -p corepilot-app -p corepilot-service
        tools/build_cpuid.sh
        plasma/build.sh build/plasma
        files=(build/rust/release/{corepilot,corepilot-service}
            build/cpuid/cpuid_tool build/plasma/corepilot-plasma)
        ;;
    gpu)
        export CARGO_TARGET_DIR="$PWD/build/gpu"
        gpu/build.sh
        cargo test --manifest-path gpu/Cargo.toml --locked --release
        files=(build/gpu/release/corepilot-gpu)
        ;;
    monitor)
        /usr/bin/python3 -m venv --system-site-packages build/blueprint
        echo 'blueprint-compiler==0.22.2 --hash=sha256:f6107b34ca21daa209e8e26ce518269e2e332e674da6450ba882ca72d33d2f32' \
            | build/blueprint/bin/pip install --only-binary=:all: --no-deps --require-hashes -r /dev/stdin
        export PATH="$PWD/build/blueprint/bin:$PATH"
        monitor/build.sh
        files=(build/gtk/out)
        ;;
    tables)
        monitor/build-tables.sh
        files=(build/gtk/out/tables)
        ;;
    *) echo 'Expected desktop, gpu, monitor or tables' >&2; exit 2 ;;
esac
tar -czf "build/ci/$1.tar.gz" "${files[@]}"
