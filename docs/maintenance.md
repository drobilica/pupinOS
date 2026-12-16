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

## Dependency pull requests

Dependabot checks all three Cargo directories and GitHub Actions on Mondays.
SDK crates share a review group so their pinned revisions can move together.
The weekly lockfile artifacts remain useful for comparing the full available
update with the smaller PRs. Dependabot security fixes use the same merge policy.

Only a single-commit Dependabot PR from this repository can advance main.
The diff must contain only normal Cargo.lock files and forward patch releases
of autocfg, memchr, serde, serde_core, serde_derive or zlib-rs from crates.io.
Added packages, dependency graph changes, SDK revisions, manifests, workflows,
kernel, drivers and image builder changes need review. Keep the utility group
in `.github/dependabot.yml` aligned with `scripts/merge_policy.py`.

The build tests the PR merge on ARM64, runs Clippy, builds and inspects the
full image and compares RustSec results against the base. Existing advisory
matches stay visible. A new match blocks the patch. The merge workflow reads
the diff from Git objects on a separate runner. Its write job checks the
live PR and fast-forwards main to the tested merge commit without forcing.
It requests a fresh main build and waits for that exact commit. A failed
post-merge build needs investigation. There is no automatic rollback.

To pause a PR, make it a draft, request review, review it or add `hold` or
`do-not-merge` before checks finish. Disable the merge workflow to pause all
automatic merges. A stale result cannot authorize a newer tree. Rebase through
Dependabot for a fresh PR build. Branch protection also stops this fast-forward
path. Changing repository rules requires revisiting the merge policy.

## Daily security reports

The separate Security reports workflow compares the latest successful main
image inventory with Debian's signed trixie-security main ARM64 index. A newer
Debian binary needs review against Raspberry Pi backports and distribution
pins. This does not inspect installed devices or cover vendor advisories.
After 60 days without a successful image run the inventory expires. Run the
main build manually to refresh it. Missing inventories fail the Debian job.

The RustSec job checks all three lockfiles for Linux ARM64 and retains its JSON
reports. Vulnerability matches produce annotations for release review. Scanner
or database failures fail the job. Warnings about unmaintained dependencies
are separate. Run `scripts/audit-locks.sh` with cargo-audit 0.23.0 to reproduce.
No advisory triggers installation or changes the release version.

## Release boundary

The first target is 0.1.0 Columbia. Each subsequent compatible platform fix
increments the patch number once, after review. Independent package and
tooling changes keep their own versions. Merging a dependency patch creates no release, tag,
publication or device installation. Imager metadata references a future download.

Before publication, verify the exact candidate on the board, including a
customized Imager boot, a separate in-place upgrade and failed-trial recovery.
Confirm peripheral health on the restored kernel. A successful CI build cannot
prove recovery from same-ABI module replacement or live firmware updates.
Existing Settings installations still run a full APT upgrade. Migrate them
separately before offering protected upgrades. Keep the original image and
matching kernel packages for recovery.
