# pupinOS

A small Linux image for handhelds, first edition the M5Stack CardputerZero (`zero`).
Design and roadmap: [docs/plan.md](docs/plan.md); keep its Roadmap and Findings current.

## Checks

```sh
for d in firstboot megalinkd pupin-system; do (cd $d && cargo test --locked && cargo clippy --all-targets --locked -- -D warnings); done
for p in firstboot hw-zero megalink system release; do packages/$p/build.sh; done && ./build.sh zero   # image, slow
```

CI (`.github/workflows/build.yml`) builds the same on source changes and manual runs.
Tag publication is disabled during Columbia validation.
Documentation-only changes skip the image. CI caches versioned drivers, Rust dependencies and
image build downloads, but always generates a fresh image for a full build. Image changes
require green CI and, once hardware tests start, a boot on the device.

Related: pupinUI (home screen, its own repo, shipped as the `pupinui` package), apt (the signed
repo at drobilica.com/apt). A pupinUI feature that calls a pupinOS helper needs that helper here.

## How changes are made

Follow the shared workflow and owner approval rules in [pupin-docs/CLAUDE.md](../pupin-docs/CLAUDE.md).
The work queue is in [pupin-docs/docs/features.md](../pupin-docs/docs/features.md).
