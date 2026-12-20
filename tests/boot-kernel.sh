#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export IGconf_image_outputdir=$tmp IMAGEMOUNTPATH=$tmp
echo DISKSIG=0x12345678 > "$tmp/img_uuids"
trial=ig/device/cardputerzero/cardputerzero.d/customize.overlay/usr/lib/pupinos/kernel-trial
sed -e "s|/boot/|$tmp/|g" -e '/^case /,$d' "$trial" > "$tmp/trial"
source "$tmp/trial"
echo kernel > "$tmp/expected"
for format in raw gzip; do
    if [ "$format" = raw ]; then
        cp "$tmp/expected" "$tmp/vmlinuz-test"
    else
        gzip -c "$tmp/expected" > "$tmp/vmlinuz-test"
    fi
    cp "$tmp/vmlinuz-test" "$tmp/kernel8.img"
    ig/image/pupinos-mbr/setup.sh BOOT
    cmp "$tmp/expected" "$tmp/kernel8.img"
    kernel_image test | cmp - "$tmp/kernel8.img"
done
cp "$tmp/vmlinuz-test" "$tmp/kernel8.img"
truncate -s -5 "$tmp/kernel8.img"
if ig/image/pupinos-mbr/setup.sh BOOT 2>/dev/null; then exit 1; fi
truncate -s -5 "$tmp/vmlinuz-test"
if kernel_image test >/dev/null 2>&1; then exit 1; fi
