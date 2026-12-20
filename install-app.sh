#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

for tool in cargo ffmpeg ffprobe ffplay; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Не найдена команда: $tool" >&2
        echo "Установите Rust/Cargo и пакет ffmpeg, затем повторите ./install-app.sh" >&2
        exit 1
    fi
done

cd "$ROOT"
cargo build --release

BIN_DIR="$HOME/.local/bin"
APP_DIR="$HOME/.local/share/applications"
ICON_ROOT="$HOME/.local/share/icons/hicolor"
mkdir -p "$BIN_DIR" "$APP_DIR"

# Install the actual executable: menu launch no longer depends on this checkout,
# Cargo, Git, or a self-updating wrapper script.
install -Dm755 "$ROOT/target/release/kadrix-studio" "$BIN_DIR/kadrix-studio"
install -Dm644 "$ROOT/assets/icon.png" "$ICON_ROOT/512x512/apps/kadrix-studio.png"
install -Dm644 "$ROOT/assets/kadrix-studio.svg" "$ICON_ROOT/scalable/apps/kadrix-studio.svg"

DESKTOP_FILE="$APP_DIR/kadrix-studio.desktop"
sed \
    -e "s|^Exec=.*|Exec=\"$BIN_DIR/kadrix-studio\"|" \
    -e "s|^TryExec=.*|TryExec=\"$BIN_DIR/kadrix-studio\"|" \
    "$ROOT/packaging/kadrix-studio.desktop" > "$DESKTOP_FILE"
chmod 644 "$DESKTOP_FILE"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" || true
fi

printf 'KadrixStudio установлен как отдельное приложение.\nИсполняемый файл: %s/kadrix-studio\nЯрлык: %s\n' "$BIN_DIR" "$DESKTOP_FILE"
