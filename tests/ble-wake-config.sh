#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
sed "s|^config=/etc/pupinos/ble-wake-peers$|config=$tmp/config/ble-wake-peers|" "$root/packages/system/files/ble-wake-config" > "$tmp/helper"
chmod +x "$tmp/helper"
export WAKE_LOG="$tmp/log"
cat > "$tmp/bin/id" <<'MOCK'
#!/bin/sh
echo 0
MOCK
cat > "$tmp/bin/stat" <<'MOCK'
#!/bin/sh
if [ "$2" = %u ]; then echo 0; else exec /usr/bin/stat "$@"; fi
MOCK
cat > "$tmp/bin/busctl" <<'MOCK'
#!/bin/bash
set -eu
case "$6" in
    Paired|Bonded) if [[ "${UNBONDED:-0}" == 1 ]]; then echo 'b false'; else echo 'b true'; fi;;
    AddressType) printf 's "%s"\n' "${ADDRESS_TYPE:-public}";;
    Address) address=${4##*/dev_}; echo "s \"${address//_/:}\"";;
    *) exit 1;;
esac
MOCK
cat > "$tmp/bin/systemctl" <<'MOCK'
#!/bin/sh
printf '%s\n' "$*" >> "$WAKE_LOG"
case "$1" in
    restart) test "${FAIL_RESTART:-0}" = 0;;
    is-enabled) if [ "$3" = megalinkd.service ]; then exit 0; fi; test "${USB_ENABLED:-0}" = 1;;
    is-active) if [ "${STOPPED:-0}" = 1 ] && ! grep -q '^restart megalinkd.service' "$WAKE_LOG"; then exit 1; fi;;
esac
MOCK
chmod +x "$tmp/bin/"*
export PATH="$tmp/bin:$PATH"
a=AA:BB:CC:DD:EE:FF
b=11:22:33:44:55:66
if UNBONDED=1 "$tmp/helper" enroll "$a" >/dev/null 2>&1; then exit 1; fi
"$tmp/helper" enroll "$a"
"$tmp/helper" enroll "$a"
"$tmp/helper" enroll "$b"
test "$(wc -l < "$tmp/config/ble-wake-peers")" = 2
"$tmp/helper" off
test "$(wc -l < "$tmp/config/ble-wake-peers")" = 2
"$tmp/helper" revoke "$a"
test "$(cat "$tmp/config/ble-wake-peers")" = "$b"
"$tmp/helper" revoke "$b"
test ! -s "$tmp/config/ble-wake-peers"
if "$tmp/helper" on >/dev/null 2>&1; then exit 1; fi
grep -q 'disable --now pupinos-ble-wake.service' "$WAKE_LOG"
chmod 777 "$tmp/config"
if "$tmp/helper" enroll "$a" >/dev/null 2>&1; then exit 1; fi
chmod 755 "$tmp/config"
mv "$tmp/config" "$tmp/other"
ln -s "$tmp/other" "$tmp/config"
if "$tmp/helper" enroll "$a" >/dev/null 2>&1; then exit 1; fi
echo 'BLE wake enrollment tests passed'

sed -e "s|/etc/pupinos|$tmp/ml|g" -e "s|/run/megalink-config.lock|$tmp/ml.lock|g" \
    "$root/packages/megalink/files/megalinkctl" > "$tmp/ctl"
chmod +x "$tmp/ctl"
ctl=$tmp/ctl
test "$("$ctl" ble-status)" = off
if UNBONDED=1 "$ctl" ble-control "$a" 2>/dev/null; then exit 1; fi
if ADDRESS_TYPE=random "$ctl" ble-control "$a" 2>/dev/null; then exit 1; fi
if "$ctl" ble-view invalid 2>/dev/null; then exit 1; fi
"$ctl" ble-view "$a"
test "$("$ctl" ble-status)" = "view $a"
: > "$WAKE_LOG"
"$ctl" ble-view "$a"
if grep -q '^restart' "$WAKE_LOG"; then exit 1; fi
STOPPED=1 "$ctl" ble-view "$a"
grep -q '^restart megalinkd.service' "$WAKE_LOG"
if FAIL_RESTART=1 "$ctl" ble-control "$b"; then exit 1; fi
test "$("$ctl" ble-status)" = "view $a"
"$ctl" ble-control "$b"
test "$("$ctl" ble-status)" = "$(printf 'view %s\ncontrol %s' "$a" "$b")"
"$ctl" ble-control "${a,,}"
"$ctl" ble-control "$a"
test "$("$ctl" ble-status)" = "$(printf 'control %s\ncontrol %s' "$a" "$b")"
if FAIL_RESTART=1 "$ctl" ble-revoke "$a"; then exit 1; fi
test "$("$ctl" ble-status)" = "$(printf 'control %s\ncontrol %s' "$a" "$b")"
UNBONDED=1 "$ctl" ble-revoke "$a"
test "$("$ctl" ble-status)" = "control $b"
"$ctl" ble-revoke "$b"
test "$("$ctl" ble-status)" = off
"$ctl" ble-view "$a"
"$ctl" ble-control "$b"
"$ctl" ble-disable
test "$("$ctl" ble-status)" = off
grep -q 'disable megalinkd.service' "$WAKE_LOG"
echo 'MegaLink BLE grant tests passed'
