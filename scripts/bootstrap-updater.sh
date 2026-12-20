#!/bin/bash
# Install only the updater from an independently verified candidate.
set -euo pipefail
deb=$(realpath "${1:?updater deb}")
expected=${2:?approved SHA-256}
[[ $expected =~ ^[a-f0-9]{64}$ ]]
[[ $EUID == 0 ]] || { echo 'run on the target as root' >&2; exit 1; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp "$deb" "$tmp/updater.deb"
cd "$tmp"
echo "$expected  updater.deb" | sha256sum -c -
test "$(dpkg-deb -f updater.deb Package)" = pupinos-updater
test "$(dpkg --print-architecture)" = arm64
audit=$(dpkg --audit)
test -z "$audit"
case $(systemctl is-active pupinos-updates) in inactive | failed) ;; *) exit 1 ;; esac
old=$(dpkg-query -W -f='${Version}' pupinos-updater 2>/dev/null || true)
if [[ -n $old ]]; then
    dpkg --compare-versions "$(dpkg-deb -f updater.deb Version)" gt "$old"
fi
dpkg --no-triggers --install ./updater.deb
dpkg-deb -x updater.deb check
for file in updates guard; do
    cmp "check/usr/lib/pupinos/$file" "/usr/lib/pupinos/$file"
done
if echo 'raspi-firmware 1' | /usr/lib/pupinos/guard plan; then exit 1; fi
echo 'Updater installed. Run a new Settings check before installing packages.'
