#!/bin/bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
src=$PWD
m5ref=${M5_REF:-$(cat packages/hw-zero/m5.ref)}
rev=${PUPINOS_HW_REV:-5}

install -m 644 keys/raspberrypi-archive-keyring.pgp /usr/share/keyrings/raspberrypi-archive-keyring.pgp
cat > /etc/apt/sources.list.d/raspi.sources <<SRC
Types: deb
URIs: http://archive.raspberrypi.com/debian/
Suites: trixie
Components: main
Signed-By: /usr/share/keyrings/raspberrypi-archive-keyring.pgp
SRC
apt-get update -qq

kabi=${1:-}
if [ -z "$kabi" ]; then
  kabi=$(apt-cache pkgnames linux-image- | sed -n 's/^linux-image-\([0-9.]*+rpt-rpi-v8\)$/\1/p' | sort -V | tail -1)
fi
header="linux-headers-$kabi"
if [ -n "${KERNEL_HEADER_VERSION:-}" ]; then header="$header=$KERNEL_HEADER_VERSION"; fi
apt-get install -y -qq --no-install-recommends "$header" build-essential cpp device-tree-compiler git ca-certificates kmod >/dev/null
kver=$(LC_ALL=C apt-cache policy "linux-image-$kabi" | awk '/Candidate:/{print $2}')
test "$(dpkg-query -W -f='${Version}' "linux-headers-$kabi")" = "$kver"
if [ -n "${KERNEL_IMAGE_VERSION:-}" ]; then
  test "$kver" = "$KERNEL_IMAGE_VERSION"
fi
echo "kernel $kabi ($kver), M5 ${m5ref:0:7}"

work=$(mktemp -d)
git -C "$work" init -q
git -C "$work" fetch -q --depth 1 https://github.com/m5stack/m5stack-linux-dtoverlays "$m5ref"
git -C "$work" checkout -q FETCH_HEAD
m5date=$(TZ=UTC git -C "$work" log -1 --format=%cd --date=format-local:%Y%m%d.%H%M%S)

kdir=/usr/src/linux-headers-$kabi
for d in CardputerZero es8389-1.0 st7789v-1.0 tca8418-1.0 m5ioe1-1.0 bq27220-1.0; do
  make -s -C "$work/modules/$d" KERNELDIR="$kdir" ARCH=arm64 CONFIG_CARDPUTERO_V0_5=y all
done

modules="cardputerzero-audio gpio-forwarder powerfail_suo es8389_m5stack simple-amplifier
  panel-mipi-dbi-m pwm_bl_m5stack tca8418_keypad_m5stack m5ioe1 bq27xxx_battery bq27xxx_battery_i2c"
overlays="cardputerzero-v5-overlay bq27220_v5 spi0-spidev2-gpio22-overlay"

pkg=pupinos-hw-zero-$kabi
rm -f "$src"/out/debs/pupinos-hw-zero-*.deb "$src"/out/debs/pupinos-kernel-zero_*.deb
ver=$(packages/hw-zero/version.sh "$kver" "$m5date" "$(git -C "$work" rev-parse HEAD)" "$rev")
root=$work/pkg
install -d "$root/DEBIAN" "$root/usr/lib/modules/$kabi/updates/pupinos" "$root/usr/lib/modules/$kabi/dtb/overlays" \
  "$root/usr/lib/firmware/$kabi" "$root/usr/lib/udev/rules.d" "$root/usr/lib/tmpfiles.d" "$root/usr/share/doc/$pkg"
for m in $modules; do
  install -m 644 "$(find "$work/modules" -name "$m.ko" | head -1)" "$root/usr/lib/modules/$kabi/updates/pupinos/"
done
for o in $overlays; do
  install -m 644 "$(find "$work/modules" -name "$o.dtbo" | head -1)" "$root/usr/lib/modules/$kabi/dtb/overlays/"
done
# Every path carries the kernel ABI, so driver packages for two kernels install side by side.
install -m 644 "$work/modules/st7789v-1.0/cardputerzero,st7789v_lcd.bin" "$root/usr/lib/firmware/$kabi/"
install -m 644 "$work/modules/st7789v-1.0/99-cardputer-zero-lcd.rules" "$root/usr/lib/udev/rules.d/99-cardputer-zero-lcd-$kabi.rules"
install -m 644 "$work/modules/tca8418-1.0/99-cardputer-zero-keyboard.rules" "$root/usr/lib/udev/rules.d/99-cardputer-zero-keyboard-$kabi.rules"
install -m 644 "$work/modules/CardputerZero/60-cardputerzero-leds.rules" "$root/usr/lib/udev/rules.d/60-cardputerzero-leds-$kabi.rules"
install -m 644 "$work/modules/CardputerZero/cardputerzero-leds.conf" "$root/usr/lib/tmpfiles.d/cardputerzero-leds-$kabi.conf"
echo 'ACTION=="add", SUBSYSTEM=="backlight", RUN+="/bin/chgrp video $sys$devpath/brightness", RUN+="/bin/chmod g+w $sys$devpath/brightness"' \
  > "$root/usr/lib/udev/rules.d/61-pupinos-backlight-$kabi.rules"
# raspberrypi-sys-mods' 99-com.rules access rules, which pupinOS does not install: otherwise these are root-only.
cat > "$root/usr/lib/udev/rules.d/60-pupinos-devices-$kabi.rules" <<'RULES'
SUBSYSTEM=="spidev", GROUP="spi", MODE="0660"
SUBSYSTEM=="i2c-dev", GROUP="i2c", MODE="0660"
SUBSYSTEM=="gpio", KERNEL=="gpiochip*", GROUP="gpio", MODE="0660"
SUBSYSTEM=="*gpiomem*", GROUP="gpio", MODE="0660"
KERNEL=="vchiq|vcio|vc-mem", GROUP="video", MODE="0660"
SUBSYSTEM=="dma_heap", GROUP="video", MODE="0660"
RULES
# The overlay's panel is spi:st7789v_lcd, which no module claims, so udev never loads it.
install -d "$root/usr/lib/modprobe.d"
echo "alias spi:st7789v_lcd panel-mipi-dbi-m" > "$root/usr/lib/modprobe.d/pupinos-hw-zero-$kabi.conf"
cat > "$root/usr/share/doc/$pkg/copyright" <<TXT
Kernel modules, device tree overlays, panel firmware and udev rules for the
M5Stack CardputerZero, built from
https://github.com/m5stack/m5stack-linux-dtoverlays commit $m5ref
against linux-headers-$kabi.

Kernel modules: GPL-2.0, see the source repository.
TXT
cat > "$root/DEBIAN/control" <<CTL
Package: $pkg
Version: $ver
Architecture: arm64
Maintainer: drobilica <drobilica@users.noreply.github.com>
Depends: linux-image-$kabi (= $kver)
Section: kernel
Priority: optional
Homepage: https://github.com/drobilica/pupinOS
X-M5-Commit: $m5ref
Description: M5Stack CardputerZero drivers for kernel $kabi
 Screen, keyboard, battery gauge, audio, IO expander and power-fail modules,
 device tree overlays and panel firmware, built from M5Stack's source.
CTL
cat > "$root/DEBIAN/postinst" <<SH
#!/bin/sh
set -e
depmod -a $kabi
if ! ischroot && [ -d /run/udev ]; then
  udevadm control --reload || true
  udevadm trigger --action=change --subsystem-match=spidev --subsystem-match=i2c-dev --subsystem-match=gpio --subsystem-match=gpiomem --subsystem-match=dma_heap --subsystem-match=misc --subsystem-match=vc-mem || true
fi
if [ -d /boot/firmware/overlays ] && ischroot; then
  cp /usr/lib/modules/$kabi/dtb/overlays/cardputerzero-v5-overlay.dtbo /usr/lib/modules/$kabi/dtb/overlays/bq27220_v5.dtbo /usr/lib/modules/$kabi/dtb/overlays/spi0-spidev2-gpio22-overlay.dtbo /boot/firmware/overlays/
  sync /boot/firmware/overlays
fi
SH
cat > "$root/DEBIAN/postrm" <<SH
#!/bin/sh
set -e
[ ! -d /usr/lib/modules/$kabi ] || depmod -a $kabi
SH
chmod 755 "$root/DEBIAN/postinst" "$root/DEBIAN/postrm"
dpkg-deb --root-owner-group -Zxz -b "$root" "$src/out/debs/${pkg}_${ver/:/+}_arm64.deb" >/dev/null

meta=$work/meta
mver=$ver
install -d "$meta/DEBIAN"
cat > "$meta/DEBIAN/control" <<CTL
Package: pupinos-kernel-zero
Version: $mver
Architecture: all
Maintainer: drobilica <drobilica@users.noreply.github.com>
Depends: linux-image-$kabi (= $kver), $pkg (= $ver)
Provides: linux-initramfs-tool
Section: kernel
Priority: optional
Homepage: https://github.com/drobilica/pupinOS
Description: Kernel for pupinOS zero (M5Stack CardputerZero)
 Pins the Raspberry Pi kernel to the version the CardputerZero drivers are
 built for, so the kernel only moves together with matching drivers.
CTL
dpkg-deb --root-owner-group -b "$meta" "$src/out/debs/pupinos-kernel-zero_${mver/:/+}_all.deb" >/dev/null
echo "$kabi" > "$src/out/debs/KERNEL"
ls -la "$src/out/debs"
