#!/bin/bash
# Build a pupinOS image: ./build.sh [edition]   (default: zero)
# RIG_DIR=/path/to/rpi-image-gen uses an existing checkout instead of cloning.
set -euo pipefail
cd "$(dirname "$0")"
edition=${1:-zero}
ref=$(cat rpi-image-gen.ref)

if [ -z "${RIG_DIR:-}" ]; then
  RIG_DIR=$PWD/cache/rpi-image-gen
  [ -d "$RIG_DIR/.git" ] || git clone -q https://github.com/raspberrypi/rpi-image-gen "$RIG_DIR"
  git -C "$RIG_DIR" fetch -q origin "$ref" 2>/dev/null || true
  git -C "$RIG_DIR" checkout -q "$ref"
fi
RIG_DIR=$(realpath "$RIG_DIR")
mkdir -p work out
case $(uname -m) in
  x86_64) platform=linux/amd64 ;;
  aarch64) platform=linux/arm64 ;;
  *) echo "unsupported build host $(uname -m)" >&2; exit 1 ;;
esac
engine=$(command -v podman || command -v docker)
mounts=()
if [ "${PUPINOS_BUILD_CACHE:-0}" = 1 ]; then
  mkdir -p cache/builder-apt cache/image-apt
  mounts=(-v "$PWD/cache/builder-apt":/var/cache/apt/archives)
fi
exec "$engine" run --rm --privileged --platform "$platform" -e PUPINOS_VERSION -e PUPINOS_BUILD_CACHE "${mounts[@]}" \
  -v "$PWD":/src -v "$RIG_DIR":/rig \
  docker.io/library/debian:trixie /src/scripts/in-container.sh "$edition"
