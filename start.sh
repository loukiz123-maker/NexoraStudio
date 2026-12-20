#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

if ! command -v git >/dev/null 2>&1; then
    echo "Ошибка: для проверки обновлений необходим Git." >&2
    exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "Ошибка: Rust/Cargo не установлены. Установите пакет rustup или rust." >&2
    exit 1
fi

binary="$ROOT/target/release/kadrix-studio"
updated=0

if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    before="$(git rev-parse HEAD)"
    if ! git pull --ff-only; then
        echo "Ошибка: git pull не выполнен. Проверьте upstream ветки, сеть и локальные изменения." >&2
        exit 1
    fi
    after="$(git rev-parse HEAD)"
    if [[ "$before" != "$after" ]]; then
        updated=1
    fi
else
    echo "Ошибка: запуск ожидает Git-клонирование репозитория." >&2
    exit 1
fi

if [[ "$updated" -eq 1 || ! -x "$binary" ]]; then
    if [[ "$updated" -eq 1 ]]; then
        echo "Получены обновления — собираем KadrixStudio..."
    else
        echo "Готовой сборки ещё нет — выполняем первую сборку..."
    fi
    cargo build --release
fi

ICON_FILE="$HOME/.local/share/icons/kadrix-studio.png"
DESKTOP_FILE="$HOME/.local/share/applications/kadrix-studio.desktop"
mkdir -p "$(dirname -- "$ICON_FILE")"
install -m 644 "$ROOT/assets/icon.png" "$ICON_FILE"
install -Dm644 "$ROOT/assets/kadrix-studio.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/kadrix-studio.svg"
if [[ -f "$DESKTOP_FILE" ]]; then
    sed -i "s|^Icon=.*|Icon=$ICON_FILE|" "$DESKTOP_FILE"
fi

exec "$binary" "$@"
