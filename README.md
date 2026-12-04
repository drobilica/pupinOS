# pupinOS

**A small, fast Linux for handheld devices.** No desktop, nothing running that the device
doesn't use, and a home screen that's up in seconds.

The first edition, **zero**, is for the M5Stack CardputerZero (Raspberry Pi CM0).

> **Status:** the image builds; it has not booted on hardware yet. There is no release to download yet.

## Why

The stock CardputerZero image is a full Raspberry Pi OS desktop with about 15 apps on top.
On a battery device with 512 MB of RAM, most of that only costs power, memory and boot time.
pupinOS starts from an empty Debian and adds only what the device needs.

| | Stock image | pupinOS (target) |
|---|---|---|
| Base | Raspberry Pi OS desktop | Debian trixie, minimal |
| Root filesystem | several GB | about 350 MB |
| Home screen after kernel start | about 23 s | about 6-8 s |
| Updates | apt | apt, with safe kernel updates |

The pupinOS numbers are targets until the first image boots.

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
  Imager's settings screen. The image itself holds nothing personal.
- **Safe kernel updates.** A new kernel boots once with the firmware's `tryboot`; it is kept
  only if the screen and keyboard come up.
- **Built in the open.** CI on GitHub's arm64 runners builds the packages and images.

## Build

Needs podman (or docker) and, on a non-arm64 PC, qemu-user-static with binfmt.
The Rust part needs `rustup target add aarch64-unknown-linux-musl`.

```
packages/setup/build.sh      # first-boot tool       -> out/debs/
packages/hw-zero/build.sh    # drivers + kernel pin  -> out/debs/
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
| `setup/` | `pupinos-setup`: applies Raspberry Pi Imager settings at first boot |

## First boot

Flash with Raspberry Pi Imager and fill in its settings screen (user, password or SSH
key, Wi-Fi, hostname, timezone). On first boot pupinOS grows the root filesystem, makes
SSH host keys and applies those settings, then deletes them from the boot partition.
SSH is only switched on when Imager provided a password or key.

## USB debugging (ADB)

Off by default; turn it on in Settings → Developer. Slide the USB switch left (this turns
the USB hub and its ports off) and connect the top-right USB-C port to a computer. The
first time a computer connects, the device asks whether to allow it; approved computers
can be removed again in Settings. `adb shell`, `adb push` and `adb pull` then work over
the cable.

Without Imager settings the device boots as user `pupin` with SSH off.

## What's in the image

Kernel and firmware, NetworkManager, Bluetooth, PipeWire audio (including Bluetooth
headphones), SSH, ADB over USB, and the home screen with Settings and a terminal. The full keep/remove
list, with the reason for each package, is in [docs/plan.md](docs/plan.md).

## Roadmap

- [x] `cardputerzero` layer for rpi-image-gen
- [x] driver package built from M5Stack's source
- [x] first boot: grow the root partition, apply Imager's settings
- [ ] first image boots on hardware
- [ ] CI: packages, images, signed apt repo
- [ ] weekly check for new kernels and driver changes

## License

[MIT](LICENSE). The image contains other people's software under their own licenses,
including the Linux kernel and M5Stack's drivers (GPL-2.0).
