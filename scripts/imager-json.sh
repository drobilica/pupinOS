#!/bin/bash
# Writes out/imager.json, the Raspberry Pi Imager list for a released image.
#   scripts/imager-json.sh <tag>    e.g. zero-2026.12.1
set -euo pipefail
cd "$(dirname "$0")/.."
tag=$1
img=out/pupinOS-zero-${tag#zero-}.img.zst
[ -f "$img" ] || { echo "missing $img" >&2; exit 1; }
file=$(basename "$img")
extract_size=$(zstd -dc "$img" | wc -c)
extract_sha256=$(zstd -dc "$img" | sha256sum | cut -d' ' -f1)
cat > out/imager.json <<JSON
{
  "imager": {
    "devices": [
      {
        "name": "M5Stack CardputerZero",
        "tags": ["cardputerzero"],
        "icon": "https://drobilica.com/apt/cardputerzero.png",
        "description": "Handheld with a Raspberry Pi CM0",
        "matching_type": "exclusive",
        "default": true
      }
    ]
  },
  "os_list": [
    {
      "name": "pupinOS ${tag#zero-}",
      "description": "Small, fast Linux for the CardputerZero: home screen, Settings, apt updates.",
      "url": "https://github.com/drobilica/pupinOS/releases/download/$tag/$file",
      "icon": "https://drobilica.com/apt/pupinos.png",
      "website": "https://github.com/drobilica/pupinOS",
      "release_date": "$(date -u +%Y-%m-%d)",
      "extract_size": $extract_size,
      "extract_sha256": "$extract_sha256",
      "image_download_size": $(stat -c %s "$img"),
      "image_download_sha256": "$(sha256sum "$img" | cut -d' ' -f1)",
      "init_format": "cloudinit",
      "architecture": "armv8",
      "devices": ["cardputerzero"]
    }
  ]
}
JSON
jq -e . out/imager.json >/dev/null
echo out/imager.json
