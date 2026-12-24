pkgname=kadrix-studio
pkgver=0.1.0
pkgrel=3
pkgdesc='NexoraStudio — native Linux video editor built with Rust and egui'
arch=('x86_64')
url='https://github.com/loukiz123-maker/NexoraStudio'
license=('MIT')
depends=('ffmpeg')
makedepends=('cargo' 'rust' 'pkgconf' 'libx11' 'libxkbcommon' 'wayland' 'libxcb' 'libglvnd')
# Бинарник и desktop-entry сохраняют легаси-имя kadrix-studio: это
# идентификаторы, от которых зависят пользовательские настройки и
# проекты; переименование без миграции потеряло бы данные (см.
# docs/MASTER_AUDIT_RU.md, Linux Integration).
source=("git+https://github.com/loukiz123-maker/NexoraStudio.git#branch=arena/e94b1e65-nexorastudio")
sha256sums=('SKIP')

build() {
  cd "$srcdir/NexoraStudio"
  cargo build --release
}

package() {
  cd "$srcdir/KadrixStudio"
  install -Dm755 target/release/kadrix-studio "$pkgdir/usr/bin/kadrix-studio"
  install -Dm644 assets/icon.png "$pkgdir/usr/share/icons/hicolor/512x512/apps/kadrix-studio.png"  # legacy id, see source note
  install -Dm644 assets/kadrix-studio.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/kadrix-studio.svg"
  install -Dm644 packaging/kadrix-studio.desktop "$pkgdir/usr/share/applications/kadrix-studio.desktop"
}
