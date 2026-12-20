pkgname=kadrix-studio
pkgver=0.1.0
pkgrel=1
pkgdesc='Native Linux video editor built with Rust and egui'
arch=('x86_64')
url='https://github.com/loukiz123-maker/KadrixStudio'
license=('MIT')
depends=('ffmpeg')
makedepends=('cargo' 'rust' 'pkgconf' 'libx11' 'libxkbcommon' 'wayland' 'libxcb' 'libglvnd')
source=("git+https://github.com/loukiz123-maker/KadrixStudio.git#branch=main")
sha256sums=('SKIP')

build() {
  cd "$srcdir/KadrixStudio"
  cargo build --release
}

package() {
  cd "$srcdir/KadrixStudio"
  install -Dm755 target/release/kadrix-studio "$pkgdir/usr/bin/kadrix-studio"
  install -Dm644 assets/icon.png "$pkgdir/usr/share/icons/hicolor/512x512/apps/kadrix-studio.png"
  install -Dm644 assets/kadrix-studio.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/kadrix-studio.svg"
  install -Dm644 packaging/kadrix-studio.desktop "$pkgdir/usr/share/applications/kadrix-studio.desktop"
}
