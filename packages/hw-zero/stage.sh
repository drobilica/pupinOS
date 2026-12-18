#!/bin/bash
set -euo pipefail
cd "$1"
lib=$2/usr/lib
kabi=$3
drivers=$lib/modules/$kabi/updates/pupinos
overlays=$lib/modules/$kabi/dtb/overlays

select_one() {
  local file matches=()
  for file in "$@"; do
    if [[ -e $file || -L $file ]]; then matches+=("$file"); fi
  done
  if (( ${#matches[@]} != 1 )); then
    printf 'Expected exactly one of [%s], found [%s]\n' "$*" "${matches[*]}" >&2
    return 1
  fi
  printf '%s\n' "${matches[0]}"
}

stage() {
  local file=$1 target=$2
  if [[ ! -f $file || ! -s $file || -L $file ]]; then
    printf 'Missing, empty or invalid M5 output: %s\n' "$file" >&2
    return 1
  fi
  install -D -m 644 "$file" "$target"
}

battery=$(select_one bq27220-1.0/{,m5_}bq27xxx_battery.ko)
bus=$(select_one bq27220-1.0/{,m5_}bq27xxx_battery_i2c.ko)
if [[ $bus != "${battery%.ko}_i2c.ko" ]]; then
  printf 'Mismatched M5 battery modules: %s and %s\n' "$battery" "$bus" >&2
  exit 1
fi
keyboard=$(select_one tca8418-1.0/99-cardputer{,-zero}-keyboard.rules)
printf 'Selected M5 outputs: %s %s %s\n' "$battery" "$bus" "$keyboard"

for file in CardputerZero/{cardputerzero-audio,gpio-forwarder,powerfail_suo}.ko \
    es8389-1.0/{es8389_m5stack,simple-amplifier}.ko st7789v-1.0/{panel-mipi-dbi-m,pwm_bl_m5stack}.ko \
    tca8418-1.0/tca8418_keypad_m5stack.ko m5ioe1-1.0/m5ioe1.ko "$battery" "$bus"; do
  stage "$file" "$drivers/${file##*/}"
done
for file in CardputerZero/{cardputerzero-v5-overlay,spi0-spidev2-gpio22-overlay}.dtbo bq27220-1.0/bq27220_v5.dtbo; do
  stage "$file" "$overlays/${file##*/}"
done
stage st7789v-1.0/cardputerzero,st7789v_lcd.bin "$lib/firmware/$kabi/cardputerzero,st7789v_lcd.bin"
stage st7789v-1.0/99-cardputer-zero-lcd.rules "$lib/udev/rules.d/99-cardputer-zero-lcd-$kabi.rules"
stage "$keyboard" "$lib/udev/rules.d/99-cardputer-zero-keyboard-$kabi.rules"
stage CardputerZero/60-cardputerzero-leds.rules "$lib/udev/rules.d/60-cardputerzero-leds-$kabi.rules"
stage CardputerZero/cardputerzero-leds.conf "$lib/tmpfiles.d/cardputerzero-leds-$kabi.conf"
