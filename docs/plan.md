# pupinOS design

Design as of 2026-12-04. Items marked *default* are proposals that can still change.

## Goal

A minimal, fast-booting image for the M5Stack CardputerZero (edition **zero**, Raspberry Pi
CM0): no desktop, a home screen with Settings and a terminal, apt updates, nothing
personal baked in.

## Image build

- **Tool: rpi-image-gen**, Raspberry Pi's image builder.
- **Own device layer `cardputerzero`.** It does not build on the stock `rpizero2w` layer,
  because that layer chain pulls the Pi 4/5 EEPROM tools and their dependencies. It starts
  from the slim Debian trixie base and adds only the Raspberry Pi pieces we need.
- **Disk layout: MBR `simple_dual`** (layer `image-rpios`): FAT boot partition + ext4 root,
  fstab by `partuuid`. The CM0 boots MBR only.
- **No A/B.** rpi-image-gen's A/B stack needs GPT. Kernel updates use tryboot (see Updates).
- **Where it builds:** GitHub `ubuntu-26.04-arm` runners (native arm64), inside a Debian
  trixie container. The same build runs on a PC under qemu.
- **Nothing personal in the image.** Wi-Fi, SSH keys, user and locale come from Raspberry
  Pi Imager at flash time.
- Root mounted `noatime`, writable ext4. Logs in RAM only (journald volatile), no swap on
  the card; 256 MB zram swap. The clock is saved at shutdown and restored at boot
  (`systemd-timesyncd`; the CM0 has no battery-backed clock), then synced over Wi-Fi.

## Packages

Measured on a test build (536 MB installed, 243 packages) and checked against what runs on
the device.

### Not installed

| Package(s) | ~MB | Why it is safe |
|---|---|---|
| `rpi-eeprom`, Python 3, `python3-pycryptodome`, `binutils`, `pciutils`, `flashrom` | 130 | Pi 4/5 EEPROM tooling; the CM0 has no EEPROM. Python and binutils are only there for it. |
| `perl`, `libperl5.40`, `perl-modules-5.40`, `raspi-utils-dt` | 52 | only `raspi-utils-dt` (runtime `dtoverlay`) needs full Perl; overlays load at boot from `config.txt`. `perl-base` stays (dpkg needs it). |
| `console-setup`, `keyboard-configuration`, `kbd`, `xkb-data` | 20 | the device keymap is plain US, which is also the kernel default |
| `raspi-config`, `whiptail`, `parted` and their libraries | 4 | the Settings app replaces them |
| `iwd` | 3 | NetworkManager handles Wi-Fi |
| `netplan.io`, Python 3 (pulled by Raspberry Pi's NetworkManager build) | 45 | Debian's NetworkManager 1.52.1 is the same upstream version without the netplan patches; it is pinned in `/etc/apt/preferences.d`. Raspberry Pi's no-random-MAC-while-scanning setting is kept as a config file. |
| `wget`, `net-tools`, `raspinfo`, `i2c-tools` | 5 | not used on the device |
| man pages and docs | 14 | license files (`copyright`) stay |

### Trimmed with dpkg path excludes

| What | ~MB | Kept |
|---|---|---|
| Wi-Fi firmware | 19 | `brcm/brcmfmac43439-sdio*` (the CM0 chip is a CYW43439) |
| Bluetooth firmware | — | `brcm/BCM4343A2.raspberrypi,0-compute-module.hcd` |
| boot firmware | ~35 on the boot partition | `bootcode.bin`, `start.elf`, `fixup.dat` (the CM0 runs the plain `start` variant; every `*4*` file is Pi 4) |

### Kept

| Package(s) | Why |
|---|---|
| kernel + modules, `raspi-firmware` | needed; trimming modules is fragile |
| systemd, udev, libc, coreutils, bash, apt, dpkg, `perl-base` | base system |
| `network-manager`, `wpasupplicant`, `wireless-regdb`, `iw`, `rfkill`, `systemd-resolved` | network; one D-Bus API for Settings; also covers the built-in USB Ethernet chip and Bluetooth tethering |
| `bluez`, `bluez-firmware` | Bluetooth |
| `pipewire`, `pipewire-pulse`, `wireplumber`, `libspa-0.2-bluetooth` | sound, including Bluetooth headphones |
| `pulseaudio-utils`, `alsa-utils` | `pacat`, `aplay`, `amixer` |
| `v4l-utils` | `ir-ctl` for the IR transmitter and receiver |
| `raspi-utils-core` | `pinctrl`, `vcgencmd` |
| `openssh-server`, `openssh-client` | SSH and `scp` |
| `cryptsetup` | 4.9 MB with its libraries |
| `avahi-daemon`, `libnss-mdns` | `ssh <hostname>.local` |
| `locales`, `tzdata` | locale and timezone from Imager |
| `sudo`, `nano`, `less`, `zstd`, `e2fsprogs`, `rsync`, `procps`, `iproute2`, `iputils-ping` | small and practical; `rsync` is required by `raspi-firmware` |
| `systemd-zram-generator` | compressed swap in RAM |

Root size: 386 MB in the build, 323 MB used on the device. No initramfs: `initramfs-tools`,
`klibc-utils`, `cpio` and the 18 MB `initramfs8` are gone; the SD card and ext4 drivers are
built into the Raspberry Pi kernel, and the device boots without it.

## Hardware support

M5Stack's drivers are built from source
([m5stack-linux-dtoverlays](https://github.com/m5stack/m5stack-linux-dtoverlays), pinned
commit) against the current Raspberry Pi kernel:

- `pupinos-hw-zero-<kernel ABI>`: M5's modules, overlays, panel firmware, udev rules,
  a modprobe alias for the panel. Version `<M5 commit date>-<revision>`.
- `pupinos-kernel-zero`: metapackage, `Depends: linux-image-<abi> (= exact version),
  pupinos-hw-zero-<abi>`. The kernel only moves together with matching drivers.

Image builds use the M5 commit in `packages/hw-zero/m5.ref`; the daily job builds M5's
newest. We follow Raspberry Pi's current kernel; no kernel archive is kept. If a new kernel breaks
M5's drivers, the metapackage holds devices on the last working one, which stays on
Raspberry Pi's server for a long time. Published images contain their kernel.

`config.txt` also loads `spi0-spidev2-gpio22-overlay` (NFC on the Cap accessory) at boot.
GPIO22 is otherwise unused; without the Cap, the extra `/dev/spidev0.2` is harmless.

What the drivers are: most are M5-patched mainline drivers. The real changes are in the
keyboard (hold timer, LEDs), the battery gauge (battery profile, extra sysfs), the panel
(sysfs `reset`, re-init) and the backlight. M5's own drivers are `cardputerzero-audio`,
`m5ioe1`, `gpio-forwarder` and `powerfail_suo`. The Lite loads 11 of the 16 modules.

## First boot

- Grow the root partition and filesystem to fill the card. Neither rpi-image-gen nor
  systemd does this on MBR (`systemd-repart` is GPT-only).
- Generate SSH host keys and machine-id.
- **Settings from Raspberry Pi Imager:** user, Wi-Fi, SSH key, hostname, locale, timezone,
  Wi-Fi country. Imager writes them to the boot partition in cloud-init's NoCloud format
  (`ds=nocloud` in `cmdline.txt`). pupinOS reads those files itself, without installing
  cloud-init. What Imager 1.8 and 2.0 actually write: Findings, "First boot on hardware".
  The newest Imager (2.1) is the target; 1.8 loses the Wi-Fi settings.
- **Own settings files:** `rpi-imager --cli --cloudinit-userdata … --cloudinit-networkconfig …`
  writes them without the settings screen. Copying `user-data` and `network-config` onto the
  boot partition of a plain flash works the same.
- Defaults when Imager settings are absent: `C.UTF-8`, UTC, no Wi-Fi country.

## Boot speed

Measured on the stock image (kernel 11.3 s + userspace 17.2 s; launcher about 23 s after
kernel start, on a failing SD card): 6.5 s initramfs fsck repairing the card, about 1.8 s
unpacking the initramfs, about 3.5 s systemd loading units, NetworkManager 8.2 s on the
critical chain, FAT boot partition fsck 1.4 s, `e2scrub_reap` 2.2 s, user session 2.0 s.

Design:

1. **The home screen is a system service started early**, needing only the screen and
   keyboard, not the network or a user session. Wi-Fi joins in the background.
2. No initramfs.
3. Boot partition fsck off (`/etc/fstab` pass 0). Root is still checked.
4. Only the services we use; `e2scrub_reap`, `keyboard-setup` and similar disabled.
5. PipeWire socket-activated: it starts when something first plays sound.
6. Load the CardputerZero display and keyboard drivers before normal device discovery.
   pupinUI draws the dark megaRF logo as soon as the internal display is ready.

GPU memory: the image uses `gpu_mem=32` and `cma-64` with HDMI off. The boot test tries
`gpu_mem=16` with the cut-down firmware (`start_cd.elf`, already kept) and `cma-32`, and
keeps each step only if the screen, sound and a few M5 Hub apps (including SDL2 ones) still
work. CMA is a block of RAM held for GPU and display buffers; while unused it is lent to
other memory, so shrinking it frees less than its size.

Target: home screen about 6-8 s after the kernel starts. First boot on hardware: panel at
7.8 s, `graphical.target` at 10.6 s (Findings).

Warm reboot on the development CardputerZero (2026-12-09), timed from kernel start:
LCD registration 7.59 → 6.68 s, first Home frame 10.31 → 8.31 s, and Home ready for input
10.31 → 9.45 s. The logo was sent at 8.10 s. megaLink mirrors `/dev/fb_lcd` even when
the earlier panel driver gets `fb1`.

The SPI controller also depends on the GPIO forwarder for its third chip select. Loading
`gpio_forwarder` before `spi_bcm2835` brought LCD registration to 5.07 s in an untraced
warm reboot, with the Home frame at 8.06 s and input ready at 9.36 s. The root filesystem
became writable at 5.25 s. The 50% target of 5.15 s to a usable Home remains open.

On 2026-12-20, storing the same kernel uncompressed on the boot partition cut firmware
time to ARM start from 5.26 to 3.63 s. Both the image and kernel trials expand gzip
before boot. Keep the packaged vmlinuz unchanged. The trial boot promoted successfully.
With the early launcher, the logo appeared at 6.74 s after kernel start, Home at 6.99 s
and input at 7.01 s (10.65 s including firmware). These are warm reboot logs.

On 2026-12-21 a normal warm boot reached input at 6.72 s (3.62 s firmware plus
3.10 s from Linux, measured by pupinUI before journald caught up). This uses the
development launcher with USB debugging off. New images pull the released UI from APT.

The init wrapper loads the keyboard and LCD alongside systemd after first boot. It
loads powerfail_suo before the panel driver, then unblanks and resets the panel
and marks that reset for the launcher. Loading powerfail_suo later left the physical
LCD blank even with an active framebuffer and backlight. The owner confirmed that
Home stayed visible with the new order. The root check
and remount still run. USB starts through a configfs overlay before adbd. Kernel trials
require both Home and the USB driver. Leave the overlay applied until shutdown.
Skipping trace_eval_init saves 1.2 s but leaves some trace event format expressions
unexpanded. Remove initcall_blacklist=trace_eval_init for tracing work.

The early helper applies the saved brightness between loading the PWM driver and
the LCD. Mask only systemd-backlight@backlight:backlight.service because it saves
the temporary dim level. On the board, PWM went from 75% to 20% to 40% before
the fix. With the fix, 40% was set before LCD registration and held through Home.

## Power

Measured on the stock M5 image with the same hardware; each item is in the image:

- The onboard USB Ethernet chip (`0fe6:9900`, behind the USB hub) autosuspends
  (`50-usb-lan-autosuspend.rules`). Awake, it keeps the USB host busy with ~8000 interrupts
  a second: 1.15 W vs 0.86 W idle.
- Nothing holds an audio stream open while silent: an open stream kept the codec and
  PipeWire awake for 0.19 W.
- Activity LED off, HDMI off, no camera or IMU overlay.
- Wi-Fi turns off after the screen has been off for a set time (Settings; *default* 30 min):
  the radio costs about 0.10 W with power save on.
- Screen dims, then turns off. Backlight 0 % to 100 % costs 0.27 W.

Next to measure on pupinOS: idle draw with the screen off, against the stock image.

## Updates

- After the [one-time bootstrap](maintenance.md#columbia-migration), Settings → Updates
  installs the signed release baseline alongside ordinary updates. Kernel and
  firmware changes stay separate.
- pupinUI (the home screen) is a normal package, `pupinui`, built in its own repo and
  published to the apt repo. Each build resolves the current APT version; after that it updates
  with apt like everything else.
- Kernel updates: the new kernel and driver package install next to the old ones,
  `tryboot.txt` selects them for one boot, and they are promoted only if the screen and
  keyboard come up. Otherwise the next boot is on the old kernel. tryboot is tested on the
  CM0.

## CI and publishing

- CI builds the driver package and kernel metapackage for the current Raspberry Pi kernel,
  then the image.
- **Apt repo:** its own public repo `drobilica/apt`, served by GitHub Pages at
  `drobilica.com/apt`. The APT publisher checks approved OS assets before signing. Signed with an
  ed25519 OpenPGP key kept as a GitHub secret (with an offline backup); the public key is in
  the image.
- **Columbia** uses semantic versions. [Maintenance](maintenance.md) prepares
  candidates and records installed packages. Publication is disabled during validation.
  The existing hardware packages remain available through signed APT.
- A retained successful maintenance build covers identical kernel, M5 and packaging inputs.
- CI checks the signed Raspberry Pi and Pupin indexes daily. Weekly Rust patches
  and hardware builds stay in CI. CI checks new crate ages before compilation.
  Selected utility patches and aligned stable SDK upgrades can merge after
  source, protocol, ARM64 image and audit checks. Publication stays separate.
  Pinned GitHub Actions upgrades require maintenance, security and cache tests.
  Kernel trials do not cover in-place driver replacement or live firmware changes.

## Home screen v1

pupinUI's own README has the details; what the OS provides for it:

- **Started early as a system service**, running as the Imager user (default `pupin`), with
  only the screen and keyboard needed. No login prompt on the screen otherwise.
- **Recovery:** the package keeps the previous binary. After 3 crashes in a row the
  previous version starts; if that crashes too, a text login appears on the screen.
- **Settings:** Wi-Fi, Bluetooth, display, sound, battery, date/time, Updates, Developer
  (USB debugging), power, About with a **hardware self-test** (screen, every key, battery,
  sound, IR, Wi-Fi, Bluetooth, Cap (skipped for now); result saved to a file).
- **Reset:** "Reset settings" (home screen, Wi-Fi and Bluetooth pairings back to defaults)
  and, planned, "Erase everything" (also installed apps and the user's files; asks twice). The OS is
  not reflashed.
- **Terminal:** 40x9 under the status bar, TERM=linux, 500 lines of scrollback.
- **Bluetooth v1:** audio out (headphones, speakers) and keyboards/gamepads.
- **First boot without Imager settings:** straight to the home screen with defaults; Wi-Fi
  and the rest are set in Settings.
- No firewall: nothing listens on the network by default (SSH off until enabled, USB
  debugging is USB-only).

### Writing apps

Public docs for the app format (`.desktop` file, status and toast files, keys) and a small
Rust template using the MIT `pupin-gfx` crate. Apps join the apt repo by pull request.

## Findings

MegaLink BLE uses authenticated Linux LE credit-based channels on PSM 0x81.
Use the root-only megalinkctl ble-view MAC or ble-control MAC command after
LE bonding. Each command updates only that peer. Check ble-status and use
ble-revoke MAC before unpairing a device. Use ble-disable to remove all grants.
The grant is separate from Wi-Fi wake. Leave the enrolled wake advertisement
active for reconnects. The service stays running while BLE is enabled.

### Zero driver and builder update (2026-12-21)

M5 e3710dd on 6.18.65 gave nonzero scales on all four ADC inputs before reading
VREF. The new battery modules bound to the existing overlay. Home accepted input
at 6.85 s on a normal reboot with the saved brightness. Grove input stays disabled.
rpi-image-gen v2.10.0 uses versioned image directories. Pass the Pupin version
as the artefact version and compress only that build's image.

### rpi-image-gen test build (2026-12-04)

Commit `71f9426`; device `rpizero2w`, image `image-rpios`, `devid_scheme: partuuid`, base
`trixie-minbase`. In a privileged trixie container on x86 under qemu: dependencies 27 s,
build 667 s. Output 1.67 GiB raw, 213 MiB `.zst`; MBR 104 MB FAT + 1.6 GB ext4;
243 packages, about 540 MB used; kernel unpinned, with initramfs; SBOM produced. Nothing
grows the root partition. Its minimal base uses iwd; `network-manager` and
`network-manager-iwd` layers also exist.

### First pupinOS zero build (2026-12-04)

Our own layers, native x86 container. Output 688 MiB raw, 132 MiB `.zst`;
`config.txt` is assembled from the `50-cardputerzero` fragment (the upstream
`10-rpi-initramfs` fragment is blanked), the three M5 overlays are on the boot partition,
no initramfs and no `initramfs-tools`, only `bcm2710-rpi-cm0.dtb`, 11 driver modules.
287 packages, 380 MB root; 293 packages and 386 MB with `adbd` (303 packages and 419 MB before dropping netplan and Python).
First booted on hardware the same day, see below.

### First boot on hardware (2026-12-04)

CI build 47314456187 on a new 64 GB card (checked: all 58 GiB of free space written and read
back intact; 70 MiB/s write, 89 MiB/s read). Kernel 2.9 s + userspace 7.8 s = 10.6 s to
`graphical.target`; the first boot takes 19.3 s, of which `pupinos-firstboot` is 9.9 s. Root grew
to 58 GB; 323 MB used, 345 MB RAM available. Wi-Fi, keyboard, battery gauge, M5 IO expander,
audio codec, IR and backlight drivers load; no failed units.

- **Panel:** Older M5 modules needed a packaged alias for `spi:st7789v_lcd`.
  M5 e3710dd provides the alias directly. Keep the fallback for older builds.
- **Raspberry Pi Imager 1.8.5** (Ubuntu's package) writes the cloud-init files for a custom
  image, but `network-config` only under its 8.3 name `NETWORK-.CON` (seen as `network-.con`),
  so Wi-Fi was not set up; user, SSH key, hostname and timezone were. **Imager 2.0.12** writes
  all three files with full names, but only for an OS-list entry with
  `"init_format": "cloudinit"`; a file picked with "Use custom" gets no settings at all. Its
  device list also comes from the OS list (`imager.devices`), so `imager.json` needs a
  CardputerZero entry and `devices` tags on the image.
- Imager 2.0 writes `user:` (not `users:`), `sudo: null`, an `ethernets` block and
  `regulatory-domain`; `pupinos-firstboot imager` handles all of them (dry run on the card's files).
- `hostname` (the command) is not installed; `hostnamectl` is.

rpi-image-gen has no CM0 device; the Zero 2 W is the closest (same BCM2710A1 chip family,
MBR boot, same Broadcom Wi-Fi/Bluetooth driver). Its A/B stack (`image-rota`,
`slot-state`) requires `boot:gpt`, set only for Pi 4/5 and CM4/CM5; the only MBR layout
is `simple_dual`.

### Device facts

Wi-Fi CYW43439, Bluetooth BCM4343A2, boot firmware variant `start`, keymap US pc105, SD
read about 23 MB/s. tryboot works on the CM0: `sudo reboot '0 tryboot'` booted
`tryboot.txt`, `/proc/device-tree/chosen/bootloader/tryboot` read 1, and the next normal
reboot was back on `config.txt`. `autoboot.txt` partition switching is untested, and
Raspberry Pi's documentation does not say which boards support it.

`kernel-trial` on the device: a staged kernel in `trial/` (`os_prefix=trial/` in
`tryboot.txt`) booted once and was promoted when pupinUI came up. With pupinUI broken it was
not promoted and the device rebooted to the old kernel; after two such tries the kernel set
is not staged again.
Not covered: a kernel rebuilt under the same ABI name replaces the running kernel's modules
in place, and `raspi-firmware` updates `bootcode.bin`/`start.elf` on the live partition.

BT keyboard (BLE HID) lagged at BlueZ's default 30-50 ms connection interval; 7.5-15 ms with
peripheral latency 30 and a 2 s supervision timeout (set in the image) was responsive with Wi-Fi power saving on.

Boot: the panel driver probes at about 7.8 s, so nothing can be drawn earlier. Loading it from
`modules-load.d` (with `i2c_bcm2835`, `spi_bcm2835`, `m5ioe1`) moved it only to 6.6 s and
made it `fb1`. A boot progress screen needs the panel up from the initramfs or built in.

### Tools ruled out

- pi-gen: builds Raspberry Pi OS by adding stages (the stock image is pi-gen stage 4);
  wrong direction for a minimal image.
- Stripping Raspberry Pi OS Lite: the same packages to fight.
- mkosi: GPT images only.
- Buildroot: smallest and fastest, but no apt, so no package updates.

## Roadmap

MegaLink BLE for the Cardputer and Linux PC supports view and control sessions.
Phone clients remain deferred.

Done: the `cardputerzero` layer, M5 drivers built from source and packaged, first-boot
setup (grow root, host keys, Imager settings), CI image build, USB debugging, pupinUI and
the apt source in the image (system service, crash fallback), the signed apt repo, kernel
updates through tryboot (`kernel-trial`), `updates`, Imager metadata, the daily
kernel and driver build, pupinUI 0.4.0 (Wi-Fi, Bluetooth, Sound, Updates, Ext/Grove 5V, Reset,
self-test, Terminal, lock, Wi-Fi idle-off), megaLink (`pupinos-megalink`), the engine host
`pupin-system` with the power, display, Wi-Fi and Bluetooth engines (`pupinos-system`:
battery, alarms, power off and reboot without sudo; brightness, screen-off time, the system
theme in `/var/lib/pupin-system/display.conf`, and the backlight, which only it writes; Wi-Fi
through nmcli with polkit for its own user, and Wi-Fi idle-off; Bluetooth through BlueZ over
D-Bus with its own pairing agent; sound (volume, mute) in a second host, `pupin-system
--session`, that runs as the device user next to its PipeWire; pupinUI is their client).

Open in pupinUI: "Erase everything"; the Cap check (I2C address unknown, `/dev/i2c-1`
root-only).

Fixed 2026-12-05: adbd 34 hung after every USB reset (`FUNCTIONFS_DISABLE`): its StopWorker
waits for `pthread_kill` to return ESRCH, which glibc never does for an exited thread, so it
spun at 10 wakeups/s with ADB offline. `adbd-recover.service` (`usb-debugging gadget watch`,
part of adbd) restarts adbd when no new connection follows within 3 s; ten resets in a row
all recovered in about 7 s, and the watcher costs no wakeups and about 3.5 MB. The real fix
is one line in adbd (a Debian bug report is the owner's call). Not tried yet: unplugging the
cable, and booting without it.

**Clean reflash and release checks**

On 2026-12-06 the CI image was written with Imager 2.1.0-rc3 using defaults and verified byte for
byte. First boot grew the root filesystem to the full card and reached Home. The published
launcher needed the USB debugging helper alias added in `7c0b475`. After the alias was applied,
USB approval worked and port 5555 had no listener. The local pupinUI 0.5.0 package upgraded 0.4.1,
preserved its rollback copy and ran all five tool apps. The launcher selected its previous
executable after three failures in a fixture on the device.

On that boot, systemd reported 2.847 s in the kernel and 7.527 s in userspace. The pupinUI service
started at 6.977 s in the monotonic journal. The customized Imager flow and first public release
remain open.

1. Verify the exact Columbia candidate image, checksums, package list and Imager metadata before release.
2. Flash with Raspberry Pi Imager 2.1 or newer: `rpi-imager --repo
   https://drobilica.com/apt/imager.json` and fill in the settings, or `--cli` with own
   `user-data` and `network-config`. Check `user-data` and `network-config` are on the boot
   partition before the first boot. "Use custom" or `zstd -dc … | dd` apply no settings:
   item 7's "plain flash".
3. On the device: Wi-Fi, then Settings → Updates to the newest pupinUI (0.4.1 in apt on
   2026-12-04; the image has 0.4.0). This also tests updates on a fresh install.
4. Re-pair the BT keyboard; check it stays connected while idle.
5. Run "First boot on hardware" items 7-14 below and the self-test; note results under
   Findings.
6. Watch for the device not answering on the network while idle, with the radio's power save
   on (NetworkManager default) and Wi-Fi idle-off not yet due. Seen once on 2026-12-04: the
   link stayed associated, cause not confirmed. Note it under Findings.

The old test device had hand changes (bridge drop-in, early test builds) that the reflash
drops; nothing from them is needed.

**First boot on hardware:**

7. Imager first-boot flow; plain flash with defaults.
8. Screen, keyboard, battery, sound, IR, Cap NFC, Wi-Fi, Bluetooth audio and keyboard.
9. Boot time against the 6-8 s target; no initramfs.
10. USB debugging: no TCP port, unknown computers refused, replug.
11. Power-off, reboot, low battery (warning at 15 %, power-off at 7 %).
12. Idle power with the screen off, against the stock image.
13. GPU memory steps (`gpu_mem=16`, `cma-32`).
14. ~~A few M5 Hub apps (Python, SDL2, ones that use sudo).~~ Deferred to backlog by owner; not a release priority.

**After:**

15. App docs and template.

2026-12-09 cable-free reboot on battery: kernel 2.837 s, userspace 8.642 s, graphical target
7.981 s after userspace start. New boot ID, root 57.1 GB, pupinUI active, no failed systemd units,
authenticated view-only pairing and development Wi-Fi profile retained. Home framebuffer
verified; ALSA/PipeWire enumerated audio and quiet playback exited zero. Physical acoustic,
key and low-battery checks remain; customized reflash deferred by owner.

2026-12-09: optional persistent enrolled BLE Wi-Fi wake service shipped in the system
package, disabled by default. Administrator enrolls each already authenticated bonded peer;
secure LE request is strictly scoped to radio-on through the existing Wi-Fi engine, with
bounded duplicate suppression. On starscream-ws, installed service and CLI woke Wi-Fi
and restored SSH in 6.73 s; Bluetooth-off/on and revoke/re-enroll verified. Normal reboot
started the enabled service; stale client GATT handle recovered by a bounded bonded reconnect.
Final immediate-off regression fixed cached-state shortcut; wake accepted in 177 ms, SSH
returned in 3.64 s. Existing bonds, Wi-Fi idle policy and unrelated test override preserved.

### 2026-12-24 · SDK and board integration

Full builds check that megalinkd and pupin-system share one SDK tag and commit.
The Zero boot fragment applies M5Stack's GPIO4 output-low setting at image
creation. Installing a driver package alone leaves existing boot settings intact.

### 2027-01-01 · Zero v5 drivers

M5 4d98057 forwards the configured Wi-Fi country to the firmware and exposes
keyboard modifier state in sysfs. The upstream overlay now supports v5 only,
which is the revision this image already targets.

The image uses MegaLink 0.2.3-2. Rebuilding 0.2.3-1 changed archive timestamps
while retaining identical files. Set a reproducible timestamp for the new package.
