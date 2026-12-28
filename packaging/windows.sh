#!/usr/bin/env bash
# Run in MSYS2 UCRT64. A prebuilt EXE can be passed as the first argument.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${MSYSTEM:-} != UCRT64 ]]; then
    echo "Open an MSYS2 UCRT64 shell." >&2
    exit 1
fi
if [[ $# == 0 ]]; then
    cargo build --release --locked
fi
python packaging/windows.py "${1:-${CARGO_TARGET_DIR:-target}/release/cloudwave.exe}" "$(cygpath -w "$MINGW_PREFIX")"
