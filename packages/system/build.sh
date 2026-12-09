#!/bin/bash
# Build pupinos-system_<version>_arm64.deb (the system engines, their sockets and permissions) into out/debs/.
set -euo pipefail
umask 022
cd "$(dirname "$0")/../.."
target=aarch64-unknown-linux-musl
(cd pupin-system && cargo build -q --locked --release --target "$target")
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' pupin-system/Cargo.toml | head -1)-${PUPINOS_SYSTEM_REV:-1}
f=packages/system/files
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"
install -d "$root/DEBIAN" "$root/usr/share/doc/pupinos-system"
install -Dm755 "pupin-system/target/$target/release/pupin-system" "$root/usr/lib/pupinos/pupin-system"
install -Dm755 "pupin-system/target/$target/release/pupin-ble-wake" "$root/usr/lib/pupinos/pupin-ble-wake"
install -Dm755 "$f/ble-wake-config" "$root/usr/lib/pupinos/ble-wake-config"
install -Dm644 "$f/pupinos-ble-wake.service" "$root/usr/lib/systemd/system/pupinos-ble-wake.service"
install -Dm644 "$f/pupin-system.service" "$root/usr/lib/systemd/system/pupin-system.service"
install -Dm644 "$f/pupin-power.socket" "$root/usr/lib/systemd/system/pupin-power.socket"
install -Dm644 "$f/pupin-display.socket" "$root/usr/lib/systemd/system/pupin-display.socket"
install -Dm644 "$f/pupin-wifi.socket" "$root/usr/lib/systemd/system/pupin-wifi.socket"
install -Dm644 "$f/pupin-bluetooth.socket" "$root/usr/lib/systemd/system/pupin-bluetooth.socket"
install -Dm644 "$f/pupin-sound.socket" "$root/usr/lib/systemd/system/pupin-sound.socket"
install -Dm644 "$f/pupin-session.service" "$root/usr/lib/systemd/system/pupin-session.service"
install -Dm644 "$f/pupinos-reboot.service" "$root/usr/lib/systemd/system/pupinos-reboot.service"
install -Dm644 "$f/sysusers.conf" "$root/usr/lib/sysusers.d/pupin-system.conf"
install -Dm644 "$f/polkit.rules" "$root/usr/share/polkit-1/rules.d/50-pupinos-system.rules"
install -m755 "$f/postinst" "$f/prerm" "$f/postrm" "$root/DEBIAN/"
printf 'pupinOS system engines. MIT License, see https://github.com/drobilica/pupinOS\n' > "$root/usr/share/doc/pupinos-system/copyright"
cat > "$root/DEBIAN/control" <<CTL
Package: pupinos-system
Version: $ver
Architecture: arm64
Maintainer: drobilica <drobilica@users.noreply.github.com>
Depends: systemd, polkitd, network-manager, bluez
Recommends: wireplumber, pipewire-pulse, pulseaudio-utils
Section: admin
Priority: optional
Homepage: https://github.com/drobilica/pupinOS
Description: pupinOS system engines
 The battery, power off and reboot, the display (brightness, screen-off
 time, system theme), Wi-Fi (networks, connect, forget, idle-off) and
 Bluetooth (devices, pairing, connect, forget, item trackers) as engines on
 /run/pupin/engine, and sound (volume, mute) in a second host that runs as the
 device user, for the device UI, megaLink and scripts alike. Started on demand.
CTL
mkdir -p out/debs
dpkg-deb --root-owner-group -b "$root" "out/debs/pupinos-system_${ver}_arm64.deb" >/dev/null
ls -la "out/debs/pupinos-system_${ver}_arm64.deb"
