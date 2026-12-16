#!/bin/bash
set -euo pipefail
mkdir -p out/advisories
for project in firstboot megalinkd pupin-system; do
    result=out/advisories/$project.json
    status=0
    cargo-audit audit --target-arch aarch64 --target-os linux --no-yanked \
        --file "$project/Cargo.lock" --json > "$result" || status=$?
    jq -e '.database["advisory-count"] > 0 and (.vulnerabilities.count == (.vulnerabilities.list | length))' "$result" >/dev/null
    count=$(jq -er .vulnerabilities.count "$result")
    if ((status != 0 && (status != 1 || count == 0))); then exit "$status"; fi
    if ((count)); then
        echo "::warning::ARM64 advisory matches for $project: $count. Review before promotion."
    fi
    jq -r --arg project "$project" '
        "### " + $project + " · Linux ARM64",
        (.vulnerabilities.list[] | [.advisory.id,.package.name,.package.version] | join(" ")),
        (.warnings | to_entries[] | .key as $kind | .value[] | [$kind,.advisory.id,.package.name] | join(" ")),
        "Vulnerability matches: \(.vulnerabilities.count)"' "$result"
done
