# Columbia maintenance

Run `scripts/maintenance.sh` with authenticated GitHub CLI access. The daily
workflow resolves signed Raspberry Pi and Pupin package indexes, kernel and
matching headers, M5 modules, firmware, UI, SDK, builder and workflow actions.
A missing, invalid or over-30-day-old index stops hardware preparation. Check
the archive date before changing that bound. Check independent Rust jobs even
if discovery fails.

Every Monday the three Cargo projects produce separate lockfile patches for
review after locked tests and Clippy. Apply one with `git apply --check` and
then `git apply` from the repository root. Manual dispatch runs the same checks.
Choose rehearse to build hardware even when unchanged. Treat every such package
as a test artifact. Do not install it over a live device.

Full main CI uses the checked-in M5 ref. The hardware job uses the newest
modules commit. Only the full image has a candidate manifest. Read
`candidate.json` for the source, builder, resolved headers, installed versions
and artifact hashes. Keep the manifest digest with the workflow run and board
results. CI retains images for 60 days. An expired build needs new validation.

## Release boundary

The first target is 0.1.0 Columbia. Each subsequent compatible platform fix
increments the patch number once, after review. Independent package and
tooling changes keep their own versions. No automatic merge, tag, publication
or installation occurs. Imager metadata references a future download.

Before publication, verify the exact candidate on the board, including a
customized Imager boot, a separate in-place upgrade and failed-trial recovery.
Confirm peripheral health on the restored kernel. A successful CI build cannot
prove recovery from same-ABI module replacement or live firmware updates.
Existing Settings installations still run a full APT upgrade. Migrate them
separately before offering protected upgrades. Keep the original image and
matching kernel packages for recovery.

## Device validation branch

The updater is a standalone package. The release package records the platform
baseline in `/usr/lib/pupinos/release.json` and requires the updater and service
versions shipped with Columbia. The release version describes a baseline.
Use dpkg and the running kernel for diagnostics.

For existing development installations, the owner must verify the updater's
SHA-256 against the reviewed artifact manifest before running
`scripts/bootstrap-updater.sh DEB SHA256` as root on an idle ARM64 board.
This installs only the updater. Keep Settings closed during migration. Never
use an unrestricted upgrade to install this protection. Verify a new Settings
check and the held package list before any further migration. Existing devices
without a supported migration path require a separately authorized reflash.

Settings applies ordinary upgrades without removals or new dependencies.
It holds kernel, firmware and pupinOS packages, including the updater itself.
The install hook checks the actual files against the preview. Independent
administrator commands use their own APT policy. Platform updates stay manual
until an authenticated set of boot packages and recovery have been verified.

Run `tests/release.sh` with apt-utils and GnuPG. A temporary signed file
repository and disposable dpkg database exercise firmware holds, preview
changes, content mismatches and a second check after an ordinary upgrade.
