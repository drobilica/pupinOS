#!/bin/bash
# Build pupinos-megalink_<version>_arm64.deb (megalinkd, its units and permissions) into out/debs/.
set -euo pipefail
umask 022
cd "$(dirname "$0")/../.."
target=aarch64-unknown-linux-musl
(cd megalinkd && cargo build -q --locked --release --target "$target")
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' megalinkd/Cargo.toml | head -1)-${PUPINOS_MEGALINK_REV:-2}
f=packages/megalink/files
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"
install -d "$root/DEBIAN" "$root/usr/share/doc/pupinos-megalink"
install -Dm755 "megalinkd/target/$target/release/megalinkd" "$root/usr/lib/pupinos/megalinkd"
install -Dm755 "$f/megalinkctl" "$root/usr/lib/pupinos/megalinkctl"
ln -s megalinkctl "$root/usr/lib/pupinos/megalink"
install -Dm644 "$f/megalinkd.socket" "$root/usr/lib/systemd/system/megalinkd.socket"
for socket in megalink-wifi megalink-pair; do
    install -Dm644 "$f/$socket.socket" "$root/usr/lib/systemd/system/$socket.socket"
done
install -Dm644 "$f/tmpfiles.conf" "$root/usr/lib/tmpfiles.d/pupin-megalink.conf"
install -Dm644 "$f/70-pupin-megalink.preset" "$root/usr/lib/systemd/system-preset/70-pupin-megalink.preset"
install -Dm644 "$f/megalinkd.service" "$root/usr/lib/systemd/system/megalinkd.service"
install -Dm644 "$f/sysusers.conf" "$root/usr/lib/sysusers.d/megalink.conf"
install -Dm644 "$f/udev.rules" "$root/usr/lib/udev/rules.d/70-megalink.rules"
install -Dm644 "$f/modules.conf" "$root/usr/lib/modules-load.d/megalink.conf"
install -m755 "$f/postinst" "$f/prerm" "$f/postrm" "$root/DEBIAN/"
printf 'megaLink device service for pupinOS. MIT License, see https://github.com/drobilica/pupinOS\n' > "$root/usr/share/doc/pupinos-megalink/copyright"
cat > "$root/DEBIAN/control" <<CTL
Package: pupinos-megalink
Version: $ver
Architecture: arm64
Maintainer: drobilica <drobilica@users.noreply.github.com>
Depends: systemd
Section: admin
Priority: optional
Homepage: https://github.com/drobilica/pupinOS
Description: megaLink device service for pupinOS
 Mirrors the screen, types keys and starts apps for the megalink tools on a PC,
 phones and scripts. Off until enabled with /usr/lib/pupinos/megalinkctl enable.
CTL
mkdir -p out/debs
SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-0} dpkg-deb --root-owner-group -b "$root" "out/debs/pupinos-megalink_${ver}_arm64.deb" >/dev/null
ls -la "out/debs/pupinos-megalink_${ver}_arm64.deb"
