#!/bin/bash
# Build a .deb with plain dpkg-deb from already-built release binaries.
set -euo pipefail
cd "$(dirname "$0")/../.."
VERSION=${VERSION:?}
ARCH=$(dpkg --print-architecture)
PKG=build/deb/flipside_${VERSION}_${ARCH}
rm -rf "$PKG"
make --no-print-directory install DESTDIR="$PWD/$PKG" PREFIX=/usr >/dev/null
mkdir -p "$PKG/DEBIAN"
SIZE=$(du -sk "$PKG" | cut -f1)
# Shared-library deps of the applet, resolved to package names.
SHLIBS=$(for lib in $(ldd "$PKG/usr/bin/cosmic-applet-flipside" | awk '/=> \//{print $3}'); do
           dpkg -S "$(readlink -f "$lib")" 2>/dev/null || dpkg -S "$lib" 2>/dev/null; done |
         cut -d: -f1 | sort -u | grep -v '^libc6$' | paste -sd, | sed 's/,/, /g')
sed -e "s/@VERSION@/$VERSION/" -e "s/@SIZE@/$SIZE/" -e "s/@ARCH@/$ARCH/" \
    -e "s/@SHLIBS@/${SHLIBS:+, $SHLIBS}/" packaging/debian/control > "$PKG/DEBIAN/control"
install -m755 packaging/debian/postinst packaging/debian/postrm "$PKG/DEBIAN/"
mkdir -p dist
dpkg-deb --root-owner-group --build "$PKG" "dist/flipside_${VERSION}_${ARCH}.deb"
echo "-> dist/flipside_${VERSION}_${ARCH}.deb"
