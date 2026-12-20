#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

if ! command -v cargo >/dev/null 2>&1; then
    echo "Ошибка: Rust/Cargo не установлены. Установите Rust и повторите запуск." >&2
    exit 1
fi

binary="$ROOT/target/release/kadrix-studio"
if [[ ! -x "$binary" ]]; then
    echo "Готовой сборки нет — выполняем первую сборку KadrixStudio..."
    cargo build --release
fi

exec "$binary" "$@"
