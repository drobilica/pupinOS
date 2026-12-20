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

Hardware staging accepts either the original BQ27xxx module pair or the
matching `m5_` pair. Keep the module names as built. The Zero keyboard
rule can be named `99-cardputer-zero-keyboard.rules` or
`99-cardputer-keyboard.rules`. The CardputerQ rule is a different input.
Run `tests/hw-zero.sh` when updating these mappings. A missing or ambiguous
output should stop packaging. Verify battery readings and keyboard input
on a board before promoting a new driver revision.

## Dependency pull requests

Dependabot checks all three Cargo directories and GitHub Actions on Mondays.
SDK crates share a review group so their pinned revisions can move together.
The weekly lockfile artifacts remain useful for comparing the full available
update with the smaller PRs. Dependabot security fixes use the same merge policy.

Only single-commit PRs from this repository qualify. Dependabot's utility
group permits crates.io patch changes to versions and checksums only. Keep
its list aligned with `scripts/merge_policy.py`.

The grouped SDK PR can cross major and minor versions without a cooldown.
Every direct SDK dependency in megalinkd and pupin-system must advance
together to one stable tag and both lockfiles must resolve one official
commit. The upstream ARM64 workspace suite, downstream megaLink v1 handshake,
OS tests, advisory comparison and full image must pass. Changes to the
dependency graph or third-party pins still require review.

If Dependabot leaves a pin behind, the repository owner can open a replacement
from `sdk-sync/vX.Y.Z` in this repository. Update only SDK tags, resolve both
lockfiles with `cargo metadata --format-version 1` in each project and submit
all four files as one commit. The branch must match the target tag. The same
checks apply. Other owner PRs stay outside automatic merging.

### GitHub Actions updates

Only single-commit Dependabot updates to checkout, upload-artifact, cache
save and restore, and rust-cache qualify. Each release must advance, match
the official stable tag and full commit and be at least 7 days old. All
uses of a repository must agree. Any other workflow change needs review.

In addition to the OS build, the PR runs the security reports, the full
maintenance rehearsal including hardware and all three Rust projects, and
a cache round trip under a unique PR key. The verifier requires the image,
inventory report, hardware and advisory artifacts. It reads the tested diff
from Git using trusted main code, checks the upstream tags again and never
executes candidate actions in the merge job. The post-merge build exercises
the main-only inventory upload and cache paths. Rehearsals publish nothing.

### Dependency quarantine

The build and weekly jobs resolve metadata before tests or image compilation.
Run `python3 -I scripts/dependencies.py HEAD` from the root to check local
changes with authenticated gh, full Git history and cargo-deny 0.22.3 on PATH.
The CI installer verifies the binary digest. Only crates.io and the official
SDK are allowed. The check compares exact registry versions and checksums
with both the Git base and the original locks at `b30808c`. Those existing
pins are grandfathered. Advance that baseline only after reviewing all pins.

| Changed input | Earliest use in CI | Additional checks |
| --- | --- | --- |
| Registry crate | 7 days | Reject yanks and checksum mismatches |
| Build script, procedural macro or their build dependencies | 7 days | Review unexpected executable targets |
| Listed cryptography, authentication or randomness crate | 30 days | Manual merge |
| Official SDK | No delay | Verify changed tag, Git commit and upstream tests |
| GitHub Action | 7 days | Pin the full commit and stable release tag, then run the workflow tests |

Unknown or changed publisher IDs stop automatic merging. These IDs identify
the publishing account, not all owners. Missing registry data fails the job.
Build scripts can still be malicious after the delay. Local Cargo commands
do not run the CI policy. Workflow checks cannot protect a job from its own
checkout action. Review workflow edits and pins before adoption.

Dependabot waits 7 days for routine registry updates. Security PRs can appear
sooner. CI applies the same age rules to both. Rerun a held PR after the
longest wait if its base is unchanged. Otherwise refresh it through Dependabot.
Weekly jobs skip an underage batch without building or uploading a patch.
For an urgent fix, obtain explicit owner approval and land a separate entry in
`.github/dependency-exceptions.toml` on main first. Match the exact crate,
version, checksum, advisory and UTC expiry. It waives age only, requires a
manual merge and should expire after the normal wait. No exceptions are active
by default.

### Merge checks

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

## Columbia migration

Keep Settings closed on the old system. Verify the candidate and signed
Pupin feed first. On the idle ARM64 board run
`scripts/bootstrap-updater.sh DEB SHA256` as root with the updater package
and its reviewed digest. This replaces the legacy full upgrade once.

Use Settings → Updates to check and install. The updater selects
`pupinos-release` from the signed Pupin source and requests its exact version
alongside ordinary updates. The guard compares downloaded files with the
preview. Check the installed baseline in `/usr/lib/pupinos/release.json`.
A missing release in the feed cannot migrate a device.

Existing compatible kernels and drivers stay in place. A separate reviewed
kernel trial is required for a new ABI. Firmware, same-ABI replacements and
other platform packages remain held. Check the running kernel and installed
packages separately from the OS baseline.

Run `tests/release.sh` with apt-utils and GnuPG. A disposable root and signed
repository exercise the bootstrap, combined update, package holds, changed
files, stale previews and a second check.
