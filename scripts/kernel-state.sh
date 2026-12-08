#!/bin/bash
set -euo pipefail
idx=$(timeout 30 curl -fsSL https://archive.raspberrypi.com/debian/dists/trixie/main/binary-arm64/Packages.gz | gzip -dc)
kabi=$(sed -n 's/^Package: linux-image-\([0-9.]*+rpt-rpi-v8\)$/\1/p' <<< "$idx" | sort -uV | tail -1)
kver=$(awk -v p="linux-image-$kabi" '$1=="Package:"{m=($2==p)} m&&$1=="Version:"{print $2}' <<< "$idx" | sort -V | tail -1)
hver=$(awk -v p="linux-headers-$kabi" '$1=="Package:"{m=($2==p)} m&&$1=="Version:"{print $2}' <<< "$idx" | sort -V | tail -1)
[ -n "$kabi" ] && [ -n "$kver" ] && [ -n "$hver" ]
printf 'kabi=%s\nkver=%s\nhver=%s\n' "$kabi" "$kver" "$hver"
