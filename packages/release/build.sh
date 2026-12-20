#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=${PUPINOS_DEBS:-out/debs}
mkdir -p "$out"
package() {
    local pkg=$1 version=$2 deps=$3 root=$tmp/$1
    mkdir -p "$root/DEBIAN"
    cat > "$root/DEBIAN/control" <<CTL
Package: $pkg
Version: $version
Architecture: all
Maintainer: drobilica <drobilica@users.noreply.github.com>
Depends: $deps
Section: admin
Priority: optional
Description: pupinOS $pkg for CardputerZero
CTL
    rm -f "$out/${pkg}_"*_all.deb
    dpkg-deb --root-owner-group -b "$root" "$out/${pkg}_${version}_all.deb"
}
for file in updates guard; do
    install -Dm755 "packages/release/$file" "$tmp/pupinos-updater/usr/lib/pupinos/$file"
done
package pupinos-updater 0.1.0-2 'apt, dpkg, systemd'
version=$(jq -er '.version | select(test("^[0-9]+[.][0-9]+[.][0-9]+$"))' release.json)
install -Dm644 release.json "$tmp/pupinos-release/usr/lib/pupinos/release.json"
package pupinos-release "$version-2" 'pupinos-updater (>= 0.1.0-2), pupinos-system (>= 0.5.0-1), pupinos-firstboot (>= 0.1.0-1), pupinos-megalink (>= 0.2.1-1), pupinos-kernel-zero (>= 6.18.65+1+rpt1-4), pupinui (>= 0.5.0-1)'
