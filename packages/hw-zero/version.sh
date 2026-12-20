#!/bin/bash
set -euo pipefail
kver=$1 date=$2 sha=$3 rev=$4
[[ $kver =~ ^([0-9]+:)?[0-9][a-zA-Z0-9.+~-]*$ ]]
[[ $date =~ ^[0-9]{8}\.[0-9]{6}$ && $sha =~ ^[0-9a-f]{40}$ && $rev =~ ^[0-9]+$ ]]
epoch=0
if [[ $kver == *:* ]]; then epoch=${kver%%:*}; fi
# Start a new epoch above the historical date-based driver versions.
printf '%s:%s~m5.%s.%s-%s\n' "$((epoch + 1))" "${kver#*:}" "$date" "$sha" "$rev"
