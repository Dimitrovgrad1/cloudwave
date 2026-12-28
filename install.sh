#!/bin/sh
set -eu
cd "$(dirname "$0")"
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
apps="$data/applications"
icons="$data/icons/hicolor/scalable/apps"
id=io.github.cloudwave
mkdir -p "$bin" "$apps" "$icons"
install -m 755 "${1:-./cloudwave}" "$bin/cloudwave.new"
install -m 644 assets/icons/cloudwave.svg "$icons/$id.svg"
for n in 16 24 32 48 64 96 128 192 256 512; do
    dir="$data/icons/hicolor/${n}x${n}/apps"
    mkdir -p "$dir"
    install -m 644 "assets/icons/cloudwave-$n.png" "$dir/$id.png"
done
mv -f "$bin/cloudwave.new" "$bin/cloudwave"
while IFS= read -r line; do
    case "$line" in
        Exec=*) printf 'Exec="%s/cloudwave" %%u\n' "$bin" ;;
        *) printf '%s\n' "$line" ;;
    esac
done < "assets/$id.desktop" > "$apps/$id.desktop"
if command -v update-desktop-database >/dev/null; then update-desktop-database "$apps" >/dev/null 2>&1 || true; fi
if command -v xdg-mime >/dev/null; then
    xdg-mime default "$id.desktop" x-scheme-handler/cloudwave || true
fi
printf 'CloudWave установлена. Открой её в меню приложений.\n'
