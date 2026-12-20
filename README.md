# pupinOS

**A small, fast Linux for handheld devices.** No desktop, nothing running that the device
doesn't use, and a home screen that's up in seconds.

The first edition, **zero**, is for the M5Stack CardputerZero (Raspberry Pi CM0).

> **Status:** first booted on hardware on 2026-12-04. The first preview, **0.1.0 Columbia**,
> is in testing.

## Why

The stock CardputerZero image is a full Raspberry Pi OS desktop with about 15 apps on top.
On a battery device with 512 MB of RAM, most of that only costs power, memory and boot time.
pupinOS starts from an empty Debian and adds only what the device needs.

| | Stock image | pupinOS (measured) |
|---|---|---|
| Base | Raspberry Pi OS desktop | Debian trixie, minimal |
| Root filesystem | several GB | about 330 MB |
| Home screen after kernel start | about 23 s | about 8-11 s |
| Updates | apt | apt, with safe kernel updates |

## How it fits together

```mermaid
flowchart LR
  rpi[Raspberry Pi archive<br/>kernel, firmware] --> img
  deb[Debian trixie] --> img
  m5[M5Stack driver source] --> hw[pupinos-hw-zero<br/>drivers for the current kernel]
  hw --> apt[(apt repo<br/>drobilica.com/apt)]
  hw --> img[pupinOS image<br/>rpi-image-gen]
  apt --> dev[device:<br/>Settings → Updates]
  img --> imager[Raspberry Pi Imager] --> dev
```

- **Built with [rpi-image-gen](https://github.com/raspberrypi/rpi-image-gen)**, Raspberry
  Pi's image builder, with our own `cardputerzero` device layer.
- **Drivers built from source.** M5Stack's CardputerZero drivers are compiled for the current
  Raspberry Pi kernel and shipped as a package; a metapackage keeps kernel and drivers in step.
- **Set up with Raspberry Pi Imager.** Wi-Fi, user, SSH key, locale and timezone come from
  Imager's settings. The image itself holds nothing personal.
- **Safe kernel updates.** A new kernel boots once with the firmware's `tryboot`; it is kept
  only if the screen and keyboard come up.
- **Built in the open.** CI on GitHub's arm64 runners builds the packages and images, and
  checks the upstream kernel and drivers daily.

## Build

Needs jq, podman (or docker) and, on a non-arm64 PC, qemu-user-static with binfmt.
The Rust part needs `rustup target add aarch64-unknown-linux-musl`.

```
packages/firstboot/build.sh  # first boot            -> out/debs/
packages/release/build.sh    # updater and identity  -> out/debs/
packages/hw-zero/build.sh    # drivers + kernel pin  -> out/debs/
packages/megalink/build.sh   # megaLink service      -> out/debs/
packages/system/build.sh     # system engines        -> out/debs/
./build.sh zero              # image                 -> out/pupinOS-zero-<date>.img.zst
```

The image build runs [rpi-image-gen](https://github.com/raspberrypi/rpi-image-gen) at the
commit in `rpi-image-gen.ref`, inside a Debian trixie container. CI does the same on
GitHub's arm64 runners.

| Path | What |
|---|---|
| `ig/layer/pupinos-trixie-slim.yaml` | minimal Debian trixie base |
| `ig/device/cardputerzero/` | edition zero: packages, firmware trims, `config.txt`, presets, first boot |
| `ig/image/pupinos-mbr/` | disk layout: MBR, FAT boot + ext4 root, by PARTUUID |
| `packages/hw-zero/` | M5Stack drivers built from source for the current kernel |
| `firstboot/` | `pupinos-firstboot`: grows the root filesystem, makes SSH host keys and applies Raspberry Pi Imager settings at first boot |
| `scripts/` | container build, Imager list, daily kernel and driver check |

## Releases and updates

- **Images** are review artifacts. Each full CI build includes an image, candidate
  manifest, Imager metadata and packages. Tag pushes cannot publish images.
- **Packages** come from the [signed APT repository](https://github.com/drobilica/apt).
  Settings → Updates installs the [release baseline](docs/maintenance.md#columbia-migration) and ordinary updates.
- **Maintenance** checks signed indexes daily, prepares hardware artifacts when
  inputs change and tests Cargo updates weekly. Dependabot opens Cargo and
  Actions PRs. Only eligible Rust utility patches can merge automatically.
  No job uploads to the package feed.
  See the [maintenance procedure](docs/maintenance.md).

## Flashing and first boot

After the first approved release, use Raspberry Pi Imager 2.1 or newer with the
pupinOS list. The public list is unavailable during validation.

```
rpi-imager --repo https://drobilica.com/apt/imager.json
```

Pick the CardputerZero and pupinOS, then fill in the settings (user, password or SSH key,
Wi-Fi, hostname, timezone). Older Imager versions lose some of them. With your own cloud-init
files, the command line skips the settings screen:

```
rpi-imager --cli --cloudinit-userdata user-data --cloudinit-networkconfig network-config \
  pupinOS-zero-<version>.img.zst /dev/sdX
```

On first boot pupinOS grows the root filesystem, makes SSH host keys and applies those
settings, then deletes them from the boot partition. SSH is only switched on when a password
or key was given. Without settings the device boots as user `pupin` with SSH off, straight to
the home screen; Wi-Fi is set in Settings.

## USB debugging (ADB)

Off by default; turn it on in Settings → Developer. Slide the USB switch left (this turns
the USB hub and its ports off) and connect the top-right USB-C port to a computer. The
first time a computer connects, the device asks whether to allow it; approved computers
can be removed again in Settings. `adb shell`, `adb push` and `adb pull` then work over
the cable.

## What's in the image

Kernel and firmware, NetworkManager, Bluetooth, PipeWire audio (including Bluetooth
headphones), SSH, ADB over USB, and the home screen with Settings and a terminal. The full keep/remove
list, with the reason for each package, is in [docs/plan.md](docs/plan.md).

## Roadmap

- [x] `cardputerzero` layer for rpi-image-gen
- [x] driver package built from M5Stack's source
- [x] first boot: grow the root partition, apply Imager's settings
- [x] first image boots on hardware
- [x] CI: packages, images, signed apt repo and candidate Imager metadata
- [x] daily check for new kernels and driver changes
- [x] kernel updates through a one-boot trial
- [ ] first release, clean reflash and the full hardware test
- [ ] app installer (pupinOS apps and M5's CardputerZero Hub)

Details and test results: [docs/plan.md](docs/plan.md).

## License

[MIT](LICENSE). The image contains other people's software under their own licenses,
including the Linux kernel and M5Stack's drivers (GPL-2.0).
