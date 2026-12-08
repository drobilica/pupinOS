#!/bin/bash
set -euo pipefail
if [[ ${GITHUB_REF:-} == refs/tags/* || ${GITHUB_EVENT_NAME:-} == workflow_dispatch ]]; then
    echo 'full=true'
    exit
fi
base=${1:-}
if [[ -z "$base" ]] || ! timeout 30 git cat-file -e "$base^{commit}" 2>/dev/null; then
    echo 'full=true'
    exit
fi
changed=$(timeout 30 git diff --no-renames --name-only "$base" HEAD)
while IFS= read -r path; do
    case "$path" in
        ''|README.md|CLAUDE.md|AGENTS.md|docs/*.md) ;;
        *) echo 'full=true'; exit ;;
    esac
done <<< "$changed"
echo 'full=false'
