#!/bin/bash
set -euo pipefail
grep -Fxq 'gpio=4=op,dl' "$(dirname "$0")/../ig/device/cardputerzero/cardputerzero.d/for/rpi-boot-firmware/config.txt.d/50-cardputerzero"
stage=$(realpath "$(dirname "$0")/../packages/hw-zero/stage.sh")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
kabi=6.18.65+rpt-rpi-v8
for file in CardputerZero/{powerfail_suo.ko,cardputerzero-audio.ko,gpio-forwarder.ko,60-cardputerzero-leds.rules,cardputerzero-leds.conf} \
    CardputerZero/{spi0-spidev2-gpio22-overlay,cardputerzero-v5-overlay}.dtbo \
    es8389-1.0/{es8389_m5stack,simple-amplifier}.ko m5ioe1-1.0/m5ioe1.ko \
    st7789v-1.0/{pwm_bl_m5stack.ko,panel-mipi-dbi-m.ko,99-cardputer-zero-lcd.rules} \
    st7789v-1.0/cardputerzero,st7789v_lcd.bin bq27220-1.0/bq27220_v5.dtbo \
    tca8418-1.0/{tca8418_keypad_m5stack.ko,99-cardputerq-keyboard.rules} CardputerQ/powerfail_suo.ko; do
  mkdir -p "base/${file%/*}"
  echo "$file" > "base/$file"
done
for prefix in '' m5_; do
  for board in '-zero' ''; do
    src="$tmp/src-$prefix$board"
    root="$tmp/pkg-$prefix$board"
    cp -r base "$src"
    battery="$src/bq27220-1.0/${prefix}bq27xxx_battery"
    echo core > "$battery.ko"
    echo bus > "${battery}_i2c.ko"
    rule="$src/tca8418-1.0/99-cardputer$board-keyboard.rules"
    echo keyboard > "$rule"
    "$stage" "$src" "$root" "$kabi"
    lib="$root/usr/lib"
    drivers="$lib/modules/$kabi/updates/pupinos"
    cmp "$battery.ko" "$drivers/${prefix}bq27xxx_battery.ko"
    cmp "${battery}_i2c.ko" "$drivers/${prefix}bq27xxx_battery_i2c.ko"
    cmp "$rule" "$lib/udev/rules.d/99-cardputer-zero-keyboard-$kabi.rules"
    cmp base/CardputerZero/powerfail_suo.ko "$drivers/powerfail_suo.ko"
    test "$(find "$lib" -name '*.ko' | wc -l)" -eq 11
    test "$(find "$lib" -name '*.dtbo' | wc -l)" -eq 3
    test "$(find "$lib" -type f | wc -l)" -eq 19
  done
done

reject() {
  if "$stage" "$src" "$tmp/rejected" "$kabi" >log 2>&1; then
    echo "Unexpected success for $1" >&2
    exit 1
  fi
  grep -Fq "$1" log || { cat log >&2; exit 1; }
}

mv "$rule" saved
reject 99-cardputer-keyboard.rules
cp saved "$src/tca8418-1.0/99-cardputer-zero-keyboard.rules"
mv saved "$rule"
reject 'Expected exactly one'
mv "$src/tca8418-1.0/99-cardputer-zero-keyboard.rules" saved
mv "$battery.ko" saved
reject m5_bq27xxx_battery.ko
cp saved "$src/bq27220-1.0/bq27xxx_battery.ko"
reject 'Mismatched M5 battery modules'
mv saved "$battery.ko"
reject 'Expected exactly one'
mv "$src/bq27220-1.0/bq27xxx_battery.ko" saved
: > "$src/CardputerZero/powerfail_suo.ko"
reject CardputerZero/powerfail_suo.ko
echo 'Hardware staging tests passed'
