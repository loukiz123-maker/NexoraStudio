#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

for tool in cargo git ffmpeg ffprobe ffplay; do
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
ICON_DIR="$HOME/.local/share/icons"
ICON_FILE="$ICON_DIR/kadrix-studio.png"
mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"

cat > "$BIN_DIR/kadrix-studio" <<EOF
#!/usr/bin/env bash
exec "$ROOT/start.sh" "\$@"
EOF
chmod 755 "$BIN_DIR/kadrix-studio"
install -m 644 "$ROOT/assets/icon.png" "$ICON_FILE"
install -Dm644 "$ROOT/assets/kadrix-studio.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/kadrix-studio.svg"

cat > "$APP_DIR/kadrix-studio.desktop" <<EOF
[Desktop Entry]
Version=1.0
Type=Application
Name=Kadrix Hub
GenericName=Creative Suite and Video Editor
Comment=Творческая среда Kadrix для Linux
Exec="$BIN_DIR/kadrix-studio"
TryExec=$BIN_DIR/kadrix-studio
Icon=$ICON_FILE
Terminal=false
Categories=AudioVideo;Video;AudioVideoEditing;
StartupNotify=true
EOF
chmod 644 "$APP_DIR/kadrix-studio.desktop"
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" || true
fi

echo "KadrixStudio добавлен в меню приложений. Запуск: $BIN_DIR/kadrix-studio"
