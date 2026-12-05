#!/bin/bash
# Build pupinos-firstboot_<version>_arm64.deb into out/debs/.
set -euo pipefail
cd "$(dirname "$0")/../.."
target=aarch64-unknown-linux-musl
(cd firstboot && cargo build -q --locked --release --target "$target")
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' firstboot/Cargo.toml | head -1)-${PUPINOS_FIRSTBOOT_REV:-1}
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
install -d "$root/DEBIAN" "$root/usr/lib/pupinos" "$root/usr/share/doc/pupinos-firstboot"
install -m 755 "firstboot/target/$target/release/pupinos-firstboot" "$root/usr/lib/pupinos/"
printf 'pupinOS first boot. MIT License, see https://github.com/drobilica/pupinOS\n' > "$root/usr/share/doc/pupinos-firstboot/copyright"
cat > "$root/DEBIAN/control" <<CTL
Package: pupinos-firstboot
Version: $ver
Architecture: arm64
Maintainer: drobilica <drobilica@users.noreply.github.com>
Replaces: pupinos-setup
Conflicts: pupinos-setup
Provides: pupinos-setup
Section: admin
Priority: optional
Homepage: https://github.com/drobilica/pupinOS
Description: pupinOS first boot
 Grows the root filesystem, makes SSH host keys and applies the hostname,
 timezone, locale, user, SSH and Wi-Fi settings that Raspberry Pi Imager
 writes to the boot partition, without cloud-init.
CTL
mkdir -p out/debs
dpkg-deb --root-owner-group -b "$root" "out/debs/pupinos-firstboot_${ver}_arm64.deb" >/dev/null
ls -la "out/debs/pupinos-firstboot_${ver}_arm64.deb"
