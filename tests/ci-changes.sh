#!/bin/bash
set -euo pipefail
unset GITHUB_REF GITHUB_EVENT_NAME
script=$(realpath "$(dirname "$0")/../scripts/ci-changes.sh")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
git init -q
git config user.email test@example.invalid
git config user.name Test
mkdir docs
echo docs > docs/readme.md
echo source > source.rs
git add .
git commit -qm initial
base=$(git rev-parse HEAD)
echo change >> docs/readme.md
git commit -qam docs
test "$("$script" "$base")" = full=false
test "$(GITHUB_REF=refs/tags/zero-test "$script" "$base")" = full=true
test "$(GITHUB_EVENT_NAME=workflow_dispatch "$script" "$base")" = full=true
test "$("$script" missing)" = full=true
base=$(git rev-parse HEAD)
git mv source.rs docs/source.md
git commit -qm rename
test "$("$script" "$base")" = full=true
echo "CI change detection tests passed"
