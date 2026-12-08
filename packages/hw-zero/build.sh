#!/bin/bash
# Build pupinos-hw-zero-<abi> and pupinos-kernel-zero into out/debs/.
#   packages/hw-zero/build.sh [kernel-abi]   (default: newest *-rpi-v8 in the Raspberry Pi archive)
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p out/debs cache

engine=$(command -v podman || command -v docker)
exec "$engine" run --rm --platform linux/arm64 -e M5_REF -e KERNEL_IMAGE_VERSION -e KERNEL_HEADER_VERSION \
  -v "$PWD":/src -w /src \
  docker.io/library/debian:trixie packages/hw-zero/inside.sh "${1:-}"
