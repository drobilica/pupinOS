#!/bin/bash
set -eu

genimg_in=$2

BOOT_LABEL=$(uuidgen | sed 's/-.*//' | tr 'a-f' 'A-F')
ROOT_UUID=$(uuidgen)
DISKSIG=$IGconf_image_disksig
if [[ $DISKSIG == random ]]; then
   DISKSIG=0x$(uuidgen | cut -c1-8)
fi
printf 'BOOT_LABEL=%s\nROOT_UUID=%s\nDISKSIG=%s\n' "$BOOT_LABEL" "$ROOT_UUID" "$DISKSIG" > "${IGconf_image_outputdir}/img_uuids"

SIG=${DISKSIG#0x}
mkdir -p "$LAYER_WORKDIR/for/linux-base/cmdline.d"
echo "-root=* root=PARTUUID=${SIG,,}-02" > "$LAYER_WORKDIR/for/linux-base/cmdline.d/50-root"

sed \
   -e "s|<IMAGE_DIR>|$IGconf_image_outputdir|g" \
   -e "s|<IMAGE_NAME>|$IGconf_image_name|g" \
   -e "s|<IMAGE_SUFFIX>|$IGconf_image_suffix|g" \
   -e "s|<FW_SIZE>|$IGconf_image_boot_part_size|g" \
   -e "s|<ROOT_SIZE>|$IGconf_image_root_part_size|g" \
   -e "s|<SETUP>|'$(readlink -ef "$LAYER_DIR/setup.sh")'|g" \
   -e "s|<MKE2FS_CONF>|'$(readlink -ef "$LAYER_DIR/mke2fs.conf")'|g" \
   -e "s|<MKE2FS_EXTRAARGS>|-U $ROOT_UUID ${IGconf_fs_ext4_mkfs_args:-}|g" \
   -e "s|<VFAT_EXTRAARGS>|-S $IGconf_device_sector_size -i $BOOT_LABEL ${IGconf_fs_vfat_mkfs_args:-}|g" \
   -e "s|<DISK_SIGNATURE>|$DISKSIG|g" \
   "$LAYER_DIR/genimage.cfg.in" > "${genimg_in}/genimage.cfg"
