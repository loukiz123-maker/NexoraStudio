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

exec "$binary" "$@"
