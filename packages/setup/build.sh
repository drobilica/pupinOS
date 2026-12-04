#!/bin/bash
# Build pupinos-setup_<version>_arm64.deb into out/debs/.
set -euo pipefail
cd "$(dirname "$0")/../.."
target=aarch64-unknown-linux-musl
(cd setup && cargo build -q --locked --release --target "$target")
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' setup/Cargo.toml | head -1)-${PUPINOS_SETUP_REV:-1}
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
install -d "$root/DEBIAN" "$root/usr/lib/pupinos" "$root/usr/share/doc/pupinos-setup"
install -m 755 "setup/target/$target/release/pupinos-setup" "$root/usr/lib/pupinos/"
printf 'pupinOS first-boot setup. MIT License, see https://github.com/drobilica/pupinOS\n' > "$root/usr/share/doc/pupinos-setup/copyright"
cat > "$root/DEBIAN/control" <<CTL
Package: pupinos-setup
Version: $ver
Architecture: arm64
Maintainer: drobilica <drobilica@users.noreply.github.com>
Section: admin
Priority: optional
Homepage: https://github.com/drobilica/pupinOS
Description: pupinOS first-boot setup from Raspberry Pi Imager settings
 Applies hostname, timezone, locale, user, SSH and Wi-Fi settings that
 Raspberry Pi Imager writes to the boot partition, without cloud-init.
CTL
mkdir -p out/debs
dpkg-deb --root-owner-group -b "$root" "out/debs/pupinos-setup_${ver}_arm64.deb" >/dev/null
ls -la "out/debs/pupinos-setup_${ver}_arm64.deb"
