#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p out/maintenance
report=out/maintenance
state=$report/hardware.txt
scripts/check-updates.sh | tee "$state"
{
  for repo in drobilica/pupin-sdk raspberrypi/rpi-image-gen actions/checkout actions/cache actions/upload-artifact Swatinem/rust-cache; do
    latest=$(timeout 30 gh api "repos/$repo/releases/latest" --jq .tag_name)
    echo "$repo $latest"
  done
  echo "Builder pin $(cat rpi-image-gen.ref)"
  grep -h 'tag = ' */Cargo.toml | sort -u
  grep -h 'uses: ' .github/workflows/*.yml | sort -u
} | tee "$report/tools.txt"
for project in firstboot megalinkd pupin-system; do
  timeout 120 cargo update --manifest-path "$project/Cargo.toml" --dry-run 2>&1 | tee "$report/$project.txt"
done
if [[ -n ${GITHUB_STEP_SUMMARY:-} ]]; then
  { echo '### Upstream inventory'; echo '~~~'; cat "$report"/*.txt; echo '~~~'; } >> "$GITHUB_STEP_SUMMARY"
fi
