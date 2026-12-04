# pupinOS

**A small, fast Linux for handheld devices.** No desktop, nothing running that the device
doesn't use, and a home screen that's up in seconds.

The first edition, **zero**, is for the M5Stack CardputerZero (Raspberry Pi CM0).

> **Status:** design done, build starting. There is no image to download yet.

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

## What's in the image

Kernel and firmware, NetworkManager, Bluetooth, PipeWire audio (including Bluetooth
headphones), SSH, and the home screen with Settings and a terminal. The full keep/remove
list, with the reason for each package, is in [docs/plan.md](docs/plan.md).

## Roadmap

- [ ] `cardputerzero` layer for rpi-image-gen
- [ ] driver package built from M5Stack's source
- [ ] first boot: grow the root partition, apply Imager's settings
- [ ] first image boots on hardware
- [ ] CI: packages, images, signed apt repo
- [ ] weekly check for new kernels and driver changes

## License

[MIT](LICENSE). The image contains other people's software under their own licenses,
including the Linux kernel and M5Stack's drivers (GPL-2.0).
