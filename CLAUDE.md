# pupinOS

A small Linux image for handhelds, first edition the M5Stack CardputerZero (`zero`).
Design and roadmap: [docs/plan.md](docs/plan.md); keep its Roadmap and Findings current.

## Checks

```sh
for d in firstboot megalinkd pupin-system; do (cd $d && cargo test --locked && cargo clippy --all-targets --locked -- -D warnings); done
for p in firstboot hw-zero megalink system; do packages/$p/build.sh; done && ./build.sh zero   # image, slow
```

CI (`.github/workflows/build.yml`) builds the same on source changes, tags and manual runs;
documentation-only changes skip the image. CI caches versioned drivers, Rust dependencies and
image build downloads, but always generates a fresh image for a full build. Image changes
require green CI and, once hardware tests start, a boot on the device.

Related: pupinUI (home screen, its own repo, shipped as the `pupinui` package), apt (the signed
repo at drobilica.com/apt). A pupinUI feature that calls a pupinOS helper needs that helper here.

## How changes are made

The same loop on every machine and in every pupin repo (pupinOS, pupinUI, pupin-sdk, pupinRF, apt,
pupin-docs). The feature plan, the work queue and when to ask the owner are in pupin-docs
(`../pupin-docs/CLAUDE.md`, `docs/features.md`):

1. **Change.** Small, focused commits. Don't overexplain. No code comments unless truly
   necessary (a measured hardware fact, the reason for a workaround, `SAFETY:`), and then one
   line. Docs and commit messages stay short.
2. **Test.** Run the checks above; they must pass with no warnings.
3. **Device check** when the change touches hardware, boot, packaging or anything the user
   sees on the screen: deploy to the test device and confirm it works there. Stopping and
   starting apps on the test device needs no confirmation: it is a dev device.
4. **Independent review, once per feature.** When a feature is complete, one fresh subagent
   on the Fable model reviews the whole feature (`git diff` from where it started, uncommitted
   work included) for correctness, code best practices, maintainability (structure and names
   that read clearly without comments, so someone new ramps up quickly) and whether the task
   is actually done. Give it the goal and the diff, not your reasoning. Fix what is real and
   rerun the tests.
   Small fixes, docs and follow-ups to a reviewed feature get no review of their own.
   **Decisions** that come up along the way go to one fresh Fable subagent, given the question,
   options and constraints; its call stands. The owner is asked only for what needs their
   hands (hardware, reflash), public releases, secrets, deleting data or spending.
5. **Push.** When 2-4 pass, commit and push to `main` without asking, then report the commit
   hash and what changed. Do not push failing, unverified or experimental work.
   Network and git commands run under `timeout`.

Work happens on more than one computer. `git fetch` before starting and push finished work
promptly, so the other machine does not build on a stale tree.
