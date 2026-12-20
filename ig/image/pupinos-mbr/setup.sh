#!/bin/bash
set -eu

source "${IGconf_image_outputdir}/img_uuids"
SIG=${DISKSIG#0x}
SIG=${SIG,,}

if [ "$1" = ROOT ]; then
   cat << FSTAB > "$IMAGEMOUNTPATH/etc/fstab"
PARTUUID=${SIG}-02  /  ext4 rw,noatime,errors=remount-ro,commit=30 0 1
PARTUUID=${SIG}-01  /boot/firmware  vfat defaults,rw,noatime,errors=remount-ro 0 0
FSTAB
fi

if [ "$1" = BOOT ]; then
   kernel=$IMAGEMOUNTPATH/kernel8.img
   test -s "$kernel"
   if [ "$(od -An -tx1 -N2 "$kernel" | tr -d ' ')" = 1f8b ]; then
      gzip -dc "$kernel" > "$kernel.raw"
      mv "$kernel.raw" "$kernel"
   fi
fi
