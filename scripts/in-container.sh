#!/bin/bash
set -euo pipefail
edition=$1
src=/src
rig=/rig

export DEBIAN_FRONTEND=noninteractive
if ! command -v mmdebstrap >/dev/null; then
  apt-get update -qq
  apt-get install -y -qq sudo git ca-certificates zstd >/dev/null
  (cd "$rig" && ./install_deps.sh >/dev/null)
fi

cd "$rig"
./rpi-image-gen build -S "$src/ig" -c "$edition.yaml" -B "$src/work"

img=$(ls -t "$src"/work/image-*/*.img | head -1)
name=$(basename "$img" .img)-${PUPINOS_VERSION:-$(date -u +%Y%m%d)}
zstd -q -f -T0 "$img" -o "$src/out/$name.img.zst"
(cd "$src/out" && sha256sum "$name.img.zst" > "$name.img.zst.sha256")
ls -la "$src/out/$name.img.zst"
