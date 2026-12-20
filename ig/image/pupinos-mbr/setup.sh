#!/bin/bash
set -eu

source "${IGconf_image_outputdir}/img_uuids"
SIG=${DISKSIG#0x}
SIG=${SIG,,}

usb_overlay() {
   dtc -@ -I dts -O dtb -o "$2" <<EOF
/dts-v1/;
/plugin/;

&{/soc/usb@7e980000} {
    status = "$1";
};
EOF
}

if [ "$1" = ROOT ]; then
   usb_overlay okay "$IMAGEMOUNTPATH/usr/lib/pupinos/usb-okay.dtbo"
   cat << FSTAB > "$IMAGEMOUNTPATH/etc/fstab"
PARTUUID=${SIG}-02  /  ext4 rw,noatime,errors=remount-ro,commit=30 0 1
PARTUUID=${SIG}-01  /boot/firmware  vfat defaults,rw,noatime,errors=remount-ro 0 0
FSTAB
fi

if [ "$1" = BOOT ]; then
   usb_overlay disabled "$IMAGEMOUNTPATH/overlays/pupin-usb-disabled.dtbo"
   kernel=$IMAGEMOUNTPATH/kernel8.img
   test -s "$kernel"
   if [ "$(od -An -tx1 -N2 "$kernel" | tr -d ' ')" = 1f8b ]; then
      gzip -dc "$kernel" > "$kernel.raw"
      mv "$kernel.raw" "$kernel"
   fi
fi
