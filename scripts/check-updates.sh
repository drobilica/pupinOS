#!/bin/bash
# Prints GitHub step outputs: the newest Raspberry Pi kernel (kabi, kver), M5's newest driver
# commit (m5), and build=true when drobilica.com/apt has no packages for that combination.
set -euo pipefail
idx=$(curl -fsSL http://archive.raspberrypi.com/debian/dists/trixie/main/binary-arm64/Packages.gz | gzip -dc)
kabi=$(sed -n 's/^Package: linux-image-\([0-9.]*+rpt-rpi-v8\)$/\1/p' <<< "$idx" | sort -uV | tail -1)
kver=$(awk -v p="linux-image-$kabi" '$1=="Package:"{m=($2==p)} m&&$1=="Version:"{print $2}' <<< "$idx" | sort -V | tail -1)
m5=$(gh api 'repos/m5stack/m5stack-linux-dtoverlays/commits?path=modules&per_page=1' --jq '.[0].sha')
[ -n "$kabi" ] && [ -n "$kver" ] && [ -n "$m5" ] || { echo "could not read kernel or M5 state" >&2; exit 1; }
published=$(curl -fsSL https://drobilica.com/apt/dists/trixie/main/binary-arm64/Packages || true)
rev=$(sed -n 's/^rev=${PUPINOS_HW_REV:-\([0-9]*\)}$/\1/p' "$(dirname "$0")/../packages/hw-zero/inside.sh")
[ -n "$rev" ] || { echo "could not read the driver package revision" >&2; exit 1; }
hw=$(awk -v p="pupinos-hw-zero-$kabi" -v c="$m5" -v r="-$rev" '
  $1=="Package:" { m=($2==p); okc=0; okv=0 }
  m && $1=="X-M5-Commit:" && $2==c { okc=1 }
  m && $1=="Version:" && substr($2, length($2)-length(r)+1)==r { okv=1 }
  m && okc && okv { print "yes"; m=0 }' <<< "$published")
meta=$(awk -v d="linux-image-$kabi (= $kver)" '$1=="Package:"{m=($2=="pupinos-kernel-zero")} m&&$1=="Depends:"&&index($0,d){print "yes"}' <<< "$published")
build=false
[ -n "$hw" ] && [ -n "$meta" ] || build=true
printf 'kabi=%s\nkver=%s\nm5=%s\nbuild=%s\n' "$kabi" "$kver" "$m5" "$build"
