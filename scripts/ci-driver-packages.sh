#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
kabi=$1 kver=$2 hver=$3
m5=$(cat packages/hw-zero/m5.ref)
mkdir -p out/debs cache/driver-packages
if [ ! -f cache/driver-packages/KERNEL ]; then
    KERNEL_IMAGE_VERSION="$kver" KERNEL_HEADER_VERSION="$hver" packages/hw-zero/build.sh "$kabi"
    cp out/debs/pupinos-hw-zero-*.deb out/debs/pupinos-kernel-zero_*.deb out/debs/KERNEL cache/driver-packages/
fi
hw=(cache/driver-packages/pupinos-hw-zero-*.deb)
meta=(cache/driver-packages/pupinos-kernel-zero_*.deb)
test "${#hw[@]}" -eq 1
test "${#meta[@]}" -eq 1
test "$(cat cache/driver-packages/KERNEL)" = "$kabi"
test "$(dpkg-deb -f "${hw[0]}" Package)" = "pupinos-hw-zero-$kabi"
test "$(dpkg-deb -f "${hw[0]}" X-M5-Commit)" = "$m5"
test "$(dpkg-deb -f "${meta[0]}" Package)" = pupinos-kernel-zero
test "$(dpkg-deb -f "${hw[0]}" Depends)" = "linux-image-$kabi (= $kver)"
version=$(dpkg-deb -f "${hw[0]}" Version)
test "$(dpkg-deb -f "${meta[0]}" Version)" = "$version"
test "$(dpkg-deb -f "${meta[0]}" Depends)" = "linux-image-$kabi (= $kver), pupinos-hw-zero-$kabi (= $version)"
cp cache/driver-packages/* out/debs/
