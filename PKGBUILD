# Maintainer: kxxzo

pkgname=halo
pkgver=0.1.0
pkgrel=1
pkgdesc="Native SCTK + tiny-skia desktop island for Hyprland"
arch=('x86_64')
license=('MIT')
depends=('gcc-libs' 'glibc' 'libxkbcommon' 'wayland')
makedepends=('cargo')
options=('!debug')
optdepends=(
  'wl-clipboard: clipboard history and image paste'
  'hyprland: workspace and window integration'
  'fontconfig: font lookup'
  'wireplumber: volume control via wpctl'
  'mpd: MPD media source'
  'curl: web search fallback'
  'xdg-utils: open links and files'
)
source=()

build() {
  cd "$startdir"
  cargo build --release --locked
}

package() {
  install -Dm755 "$startdir/target/release/halo" "$pkgdir/usr/bin/halo"
  install -Dm644 "$startdir/README.md" "$pkgdir/usr/share/doc/$pkgname/README.md"
}
