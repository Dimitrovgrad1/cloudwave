#!/usr/bin/env bash
# Package the executable and the exact assets required by install.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $# == 0 ]]; then
    cargo build --release --locked
fi
binary="${1:-${CARGO_TARGET_DIR:-target}/release/cloudwave}"
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')
mkdir -p dist
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
install -m 755 "$binary" "$stage/cloudwave"
install -m 755 install.sh "$stage/"
install -m 644 README.md "$stage/"
mkdir -p "$stage/assets/icons"
install -m 644 assets/io.github.cloudwave.desktop "$stage/assets/"
install -m 644 assets/icons/cloudwave-*.png assets/icons/cloudwave.svg "$stage/assets/icons/"
archive="dist/CloudWave_${version}_linux_x64.tar.gz"
tar --owner=0 --group=0 -czf "$stage/package.tar.gz" -C "$stage" cloudwave install.sh README.md assets
mv -f "$stage/package.tar.gz" "$archive"
printf '%s\n' "$archive"
