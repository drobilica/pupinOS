#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export IGconf_image_outputdir=$tmp IMAGEMOUNTPATH=$tmp
echo DISKSIG=0x12345678 > "$tmp/img_uuids"
overlay=ig/device/cardputerzero/cardputerzero.d/customize.overlay
panel_order() {
    awk '$1 == "powerfail_suo" { power = NR }
         $1 == "panel_mipi_dbi_m" { panel = NR }
         END { exit !(power && panel && power < panel) }'
}
panel_order < "$overlay/etc/modules-load.d/pupinos.conf"
sed -n 's|^ */sbin/modprobe -a ||p' "$overlay/usr/lib/pupinos/early-init" | tr ' ' '\n' | panel_order

sed -n '/^        level=/,/^        \/sbin\/modprobe -a powerfail_suo/p' "$overlay/usr/lib/pupinos/early-init" |
    sed -e "s|/var/lib/pupin-system|$tmp|g" -e "s|/sys/class/backlight/backlight|$tmp|g" \
        -e 's|/sbin/modprobe .*pwm_bl_m5stack$|echo 75 > "$tmp/brightness"|' \
        -e 's|/sbin/modprobe .*panel_mipi_dbi_m.*|cat "$tmp/brightness"|' > "$tmp/panel"
if grep -q /sbin/modprobe "$tmp/panel"; then exit 1; fi
test "$(tmp="$tmp" sh "$tmp/panel")" = 60
for pair in 40:40 0:10 10:10 100:100 invalid:60; do
    printf 'theme: Console\nbrightness: %s\nscreen_off: 60\n' "${pair%:*}" > "$tmp/display.conf"
    test "$(tmp="$tmp" sh "$tmp/panel")" = "${pair#*:}"
done

trial=$overlay/usr/lib/pupinos/kernel-trial
sed -e "s|/boot/|$tmp/|g" -e '/^case /,$d' "$trial" > "$tmp/trial"
source "$tmp/trial"
mkdir -p "$tmp/overlays" "$tmp/usr/lib/pupinos" "$tmp/etc"
ig/image/pupinos-mbr/setup.sh ROOT
test "$(fdtget "$tmp/usr/lib/pupinos/usb-okay.dtbo" /fragment@0/__overlay__ status)" = okay
echo kernel > "$tmp/expected"
for format in raw gzip; do
    if [ "$format" = raw ]; then
        cp "$tmp/expected" "$tmp/vmlinuz-test"
    else
        gzip -c "$tmp/expected" > "$tmp/vmlinuz-test"
    fi
    cp "$tmp/vmlinuz-test" "$tmp/kernel8.img"
    ig/image/pupinos-mbr/setup.sh BOOT
    test "$(fdtget "$tmp/overlays/pupin-usb-disabled.dtbo" /fragment@0/__overlay__ status)" = disabled
    cmp "$tmp/expected" "$tmp/kernel8.img"
    kernel_image test | cmp - "$tmp/kernel8.img"
done
cp "$tmp/vmlinuz-test" "$tmp/kernel8.img"
truncate -s -5 "$tmp/kernel8.img"
if ig/image/pupinos-mbr/setup.sh BOOT 2>/dev/null; then exit 1; fi
truncate -s -5 "$tmp/vmlinuz-test"
if kernel_image test >/dev/null 2>&1; then exit 1; fi

mkdir -p "$tmp/firmware/trial/overlays" "$tmp/state" "$tmp/bin"
touch "$tmp/ready" "$tmp/firmware/trial/overlays/pupin-usb-disabled.dtbo"
echo 'test 1234' > "$tmp/state/pending"
echo 'pupinos.trial=1234' > "$tmp/cmdline"
printf '#!/bin/sh\ntest "$1" = reboot\n' > "$tmp/bin/systemctl"
chmod +x "$tmp/bin/systemctl"
sed -e "s|^FW=.*|FW=$tmp/firmware|" -e "s|^S=.*|S=$tmp/state|" \
    -e "s|^READY=.*|READY=$tmp/ready|" -e 's|^tryboot() .*|tryboot() { return 0; }|' \
    -e "s|/proc/cmdline|$tmp/cmdline|" -e "s|/sys/bus|$tmp/bus|" "$trial" > "$tmp/check"
PATH="$tmp/bin:$PATH" sh "$tmp/check" boot
grep -qx '1234 1' "$tmp/state/tries"
test ! -e "$tmp/state/pending"
