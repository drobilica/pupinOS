#!/bin/bash
set -euo pipefail
edition=$1
src=/src
rig=/rig

export DEBIAN_FRONTEND=noninteractive
version=${PUPINOS_VERSION:-$(date -u +%Y%m%d)}
overrides=(-- "IGconf_artefact_version=$version")
if [ "${PUPINOS_BUILD_CACHE:-0}" = 1 ]; then
  rm -f /etc/apt/apt.conf.d/docker-clean
  overrides+=(IGconf_sys_apt_cachedir=/src/cache/image-apt)
fi
if ! command -v mmdebstrap >/dev/null; then
  apt-get update -qq
  apt-get install -y -qq sudo git ca-certificates zstd device-tree-compiler >/dev/null
  (cd "$rig" && ./install_deps.sh >/dev/null)
fi

cd "$rig"
./rpi-image-gen build -S "$src/ig" -c "$edition.yaml" -B "$src/work" "${overrides[@]}"

name=pupinOS-$edition-$version
img="$src/work/image-$name/pupinOS-$edition.img"
test -s "$img"
zstd -q -f -T0 "$img" -o "$src/out/$name.img.zst"
(cd "$src/out" && sha256sum "$name.img.zst" > "$name.img.zst.sha256")
ls -la "$src/out/$name.img.zst"
