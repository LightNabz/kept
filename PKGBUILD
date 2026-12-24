pkgname=kept-git
pkgver=r5.bbb9548
pkgrel=1
pkgdesc="A diary for the packages on your Arch box"
arch=('any')
url="https://github.com/LightNabz/kept"
license=('unknown')
depends=('pacman' 'python')
makedepends=('git')
provides=('kept')
conflicts=('kept')
source=("git+$url.git")
sha256sums=('SKIP')

pkgver() {
  cd kept
  printf 'r%s.%s' "$(git rev-list --count HEAD)" "$(git rev-parse --short HEAD)"
}

package() {
  cd kept
  install -Dm755 kept "$pkgdir/usr/bin/kept"
  install -Dm644 kept.hook "$pkgdir/usr/share/libalpm/hooks/90-kept.hook"
}
