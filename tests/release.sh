#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
export GNUPGHOME=$tmp/keys
mkdir -m 700 "$GNUPGHOME"
trap 'gpgconf --kill gpg-agent; rm -rf "$tmp"' EXIT
version=packages/hw-zero/version.sh
a=$(printf 'a%.0s' {1..40})
b=$(printf 'b%.0s' {1..40})
old=$("$version" 1:6.18.65-1+rpt1 20261119.064347 "$a" 5)
dpkg --compare-versions "$("$version" 1:6.18.65-1+rpt1+b1 20261119.064347 "$a" 5)" gt "$old"
dpkg --compare-versions "$old" gt 20261119.064347-4
dpkg --compare-versions "$old" gt 6.18.65+1+rpt1-4
dpkg --compare-versions "$("$version" 1:6.18.65-2+rpt1 20261119.064347 "$a" 5)" gt "$old"
dpkg --compare-versions "$("$version" 1:6.18.65-1+rpt1 20261211.064347 "$b" 5)" gt "$old"
dpkg --compare-versions "$("$version" 1:6.18.65-1+rpt1 20261119.064347 "$a" 6)" gt "$old"
PUPINOS_DEBS="$tmp/debs" packages/release/build.sh
dpkg-deb -x "$tmp/debs"/pupinos-updater_*.deb "$tmp"
dpkg-deb -x "$tmp/debs"/pupinos-release_*.deb "$tmp"
cmp release.json "$tmp/usr/lib/pupinos/release.json"
cd "$tmp"
mkdir -p empty state repo pkg/DEBIAN lists/partial archives/partial root/var/lib/dpkg/{updates,info,triggers} prefs
touch root/var/lib/dpkg/status
for name in example-app raspi-firmware; do
    for ver in 1 2; do
        cat > pkg/DEBIAN/control <<CTL
Package: $name
Architecture: all
Version: $ver
Maintainer: Test <test@example.invalid>
Description: Upgrade fixture
CTL
        dpkg-deb -b pkg "$name-$ver.deb" >/dev/null
    done
    mv "$name-2.deb" repo/
    dpkg --log="$tmp/dpkg.log" --force-not-root --root="$tmp/root" -i "$name-1.deb" >/dev/null
done
(cd repo && apt-ftparchive packages . > Packages)
gpg --batch --passphrase '' --quick-generate-key 'Test <test@example.invalid>' ed25519 sign 1d
gpg --export > "$tmp/key.gpg"
(cd repo && apt-ftparchive release . > Release && gpg --batch --clearsign -o InRelease Release)
echo "deb [signed-by=$tmp/key.gpg] file:$tmp/repo ./" > sources.list
cat > apt.conf <<CONF
Dir::Etc::parts "$tmp/empty";
Dir::Etc::main "/dev/null";
Dir::Etc::sourcelist "$tmp/sources.list";
Dir::Etc::sourceparts "$tmp/empty";
Dir::Etc::preferencesparts "$tmp/prefs";
Dir::Etc::preferences "/dev/null";
Acquire::Languages "none";
Dir::State "$tmp";
Dir::State::status "$tmp/root/var/lib/dpkg/status";
Dir::Cache "$tmp";
Dir::Log "$tmp";
Dir::Bin::dpkg "$tmp/dpkg";
APT::Sandbox::User "$(id -un)";
CONF
cat > dpkg <<SH
#!/bin/sh
exec /usr/bin/dpkg --log="$tmp/dpkg.log" --force-not-root --root="$tmp/root" "\$@"
SH
chmod +x dpkg
export APT_CONFIG=$tmp/apt.conf
sed -i "s|/etc/apt/sources.list.d/pupinos.sources|$tmp/sources.list|;s|dpkg --audit|$tmp/dpkg --audit|;s|D=/run/pupinos-updates|D=$tmp/state|;s|GUARD=/usr/lib|GUARD=$tmp/usr/lib|;s|/etc/apt/preferences.d|$tmp/prefs|" usr/lib/pupinos/{updates,guard}
updates=$tmp/usr/lib/pupinos/updates
guard=$tmp/usr/lib/pupinos/guard
query() { dpkg-query --admindir="$tmp/root/var/lib/dpkg" -W -f='${Version}' "$1"; }
# Install the targeted updater with firmware pending in the disposable root.
mkdir -p root/usr/lib/pupinos
echo legacy > root/usr/lib/pupinos/updates
"$tmp/dpkg" --no-triggers --unpack debs/pupinos-updater_*.deb
cmp root/usr/lib/pupinos/guard <(dpkg-deb --fsys-tarfile debs/pupinos-updater_*.deb | tar -xOf - ./usr/lib/pupinos/guard)
test "$(query raspi-firmware)" = 1

fixture() {
    cat > pkg/DEBIAN/control <<CTL
Package: $1
Architecture: all
Version: $2
Maintainer: Test <test@example.invalid>
Description: Installed baseline
CTL
    dpkg-deb -b pkg "$1.deb" >/dev/null
    "$tmp/dpkg" --install "$1.deb" >/dev/null
}
fixture apt 2
fixture systemd 1
fixture dpkg 1
fixture pupinos-system 0.5.0-1
fixture pupinos-firstboot 0.1.0-1
fixture pupinos-megalink 0.2.1-1
fixture pupinos-kernel-zero 6.18.65+1+rpt1-4
fixture pupinui 0.5.0-1
"$tmp/dpkg" --configure pupinos-updater
"$updates" run check
grep -qx 'state=failed' state/result
test ! -e state/approved
cp debs/pupinos-release_*.deb repo/
sed -i 's/^Package: .*/Package: pupinos-kernel-zero/; s/^Version: .*/Version: 99/' pkg/DEBIAN/control
dpkg-deb -b pkg repo/kernel.deb >/dev/null
(cd repo && apt-ftparchive packages . > Packages && apt-ftparchive release . > Release && gpg --batch --yes --clearsign -o InRelease Release)
"$updates" run check
cat state/result
grep -qx 'count=2' state/result
grep -q '^pupinos-release ' state/approved
grep -q '^example-app 2 ' state/approved
cp root/var/lib/dpkg/status clean
sed -i 's/install ok installed/install ok unpacked/g' root/var/lib/dpkg/status
"$updates" run install
grep -qx 'state=failed' state/result
mv clean root/var/lib/dpkg/status
if echo "$tmp/repo/raspi-firmware-2.deb" | "$guard"; then exit 1; fi
cp repo/example-app-2.deb altered.deb
echo 'altered' >> altered.deb
if echo "$tmp/altered.deb" | "$guard"; then exit 1; fi
echo stale >> state/approved
"$updates" run install
grep -qx 'state=failed' state/result
"$updates" run check
cp repo/pupinos-release_*.deb altered.deb
echo altered >> altered.deb
if echo "$tmp/altered.deb" | "$guard"; then exit 1; fi
"$updates" run install
cat state/result
grep -qx 'state=installed' state/result
grep -qx 'count=0' state/result
test "$(query example-app)" = 2
cmp root/usr/lib/pupinos/release.json usr/lib/pupinos/release.json
test "$(query pupinos-kernel-zero)" = 6.18.65+1+rpt1-4
test "$(query raspi-firmware)" = 1
"$updates" run check
grep -qx 'count=0' state/result
grep -qx 'state=checked' state/result
echo 'Columbia migration and ordinary update passed'
