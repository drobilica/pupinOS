#!/bin/bash
set -euo pipefail
base=$1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cargo-audit audit update-db
scan() {
    local status=0
    cargo-audit audit --no-fetch --no-yanked --target-arch aarch64 --target-os linux \
        --file "$1" --json > "$2.json" || status=$?
    jq -e '.database["advisory-count"] > 0 and (.vulnerabilities.count == (.vulnerabilities.list | length))' "$2.json" >/dev/null
    if ((status != 0)); then
        test "$status" = 1
        jq -e '.vulnerabilities.count > 0' "$2.json" >/dev/null
    fi
    jq -r '(.vulnerabilities.list[],.warnings[][]) | [.advisory.id,.package.name,.package.version] | @tsv' "$2.json" | LC_ALL=C sort > "$2"
}
for project in firstboot megalinkd pupin-system; do
    timeout 10 git show "$base:$project/Cargo.lock" > "$tmp/Cargo.lock"
    scan "$tmp/Cargo.lock" "$tmp/old"
    scan "$project/Cargo.lock" "$tmp/new"
    LC_ALL=C comm -13 "$tmp/old" "$tmp/new" > "$tmp/added"
    if [[ -s "$tmp/added" ]]; then
        echo "New ARM64 advisories in $project"
        cat "$tmp/added"
        exit 1
    fi
done
