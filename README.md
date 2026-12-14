<p align="center">
  <img src="assets/logo.svg" alt="Padwing" width="420">
</p>

<p align="center">
  <b>Turn an Android tablet into a real second monitor for your Linux PC, over Wi‑Fi or USB.</b><br>
  Low latency, hardware encoded, touch and pen input, nothing extra to install.
</p>

<p align="center">
  <a href="https://github.com/P3droSoares/Padwing/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/P3droSoares/Padwing"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/host-Linux%20(KDE%20Wayland)-informational">
  <img alt="Client" src="https://img.shields.io/badge/client-Android%2010%2B-success">
</p>

<p align="center"><a href="docs/README.pt-BR.md">Leia em português</a></p>

---

Padwing makes your tablet show up in KDE as an ordinary monitor. Drag windows
onto it, place it left or right of your main screen in Display Settings, and
use touch or a stylus on it. It is not screen mirroring: the tablet is extra
desktop space.

## Features

- **A real extended display.** A virtual output created by KWin, at the tablet's native resolution and scale. Rotating the tablet rotates the display.
- **Low latency.** HEVC or H.264 from the GPU encoder (NVENC), sent over UDP with selective retransmission, decoded by the tablet's hardware decoder in low‑latency mode.
- **Light.** When the picture does not change, nothing is encoded or sent (0.6% of one CPU core on the PC). At 60 fps, about 9% of one core. See [measurements](docs/results.md).
- **Touch and pen.** Multi‑touch reaches the desktop. Three input modes: fingers and pen, pen only (palm rejection for drawing), or off.
- **Wi‑Fi or USB.** Works over the local network. Over a USB cable with USB tethering you get about 1 ms of network delay and no Wi‑Fi needed.
- **Zero setup after pairing.** Open the app and it reconnects to the last PC. Hosts are found automatically (mDNS and UDP broadcast).
- **Private.** Pairing with a 6‑digit code, TLS 1.3 with pinned certificates, video encrypted with AES‑256‑GCM. No accounts, no telemetry, no internet.
- **Samsung TV too (experimental).** A Tizen app makes a Samsung TV (2021 or newer) another monitor, with the PC's sound and game controllers. See [docs/tv-setup.md](docs/tv-setup.md).
- **Self‑contained.** One binary on Linux, one APK on the tablet. FFmpeg/NVENC and a software encoder (OpenH264) are built in. No NVIDIA card? It falls back to software encoding.

## Download

Get the files from the [latest release](https://github.com/P3droSoares/Padwing/releases/latest):

| File | For |
|---|---|
| `padwing-android-<version>.apk` | The tablet (Android 10 or newer) |
| `padwing-linux-x86_64-<version>.tar.gz` | The PC (Linux, KDE Plasma 6 on Wayland) |
| `SHA256SUMS` | Checksums |

> **Windows:** there is no Windows host yet. The Linux host relies on KWin to
> create the virtual display; Windows needs its own virtual display driver.
> Contributions are welcome, see [CONTRIBUTING.md](CONTRIBUTING.md).

## Requirements

| PC | Tablet |
|---|---|
| Linux with **KDE Plasma 6 on Wayland** (KWin) and PipeWire | Android 10 or newer |
| NVIDIA GPU recommended (NVENC). Without it: software H.264, up to 30 fps | Same network as the PC (5 GHz Wi‑Fi recommended), or a USB cable |

GNOME, wlroots compositors and X11 are not supported yet.

## Install

### 1. On the PC

```bash
tar xf padwing-linux-x86_64-0.1.0.tar.gz
cd padwing-0.1.0
./install.sh        # installs for your user only, no sudo
```

This puts the binary in `~/.local/bin/padwing` and adds the menu entry, the
icon, autostart for the background service and the permission KWin needs to
create the virtual display.

To remove it: `padwing --uninstall && rm ~/.local/bin/padwing`.

### 2. On the tablet

Copy `padwing-android-0.1.0.apk` to the tablet and open it. Android asks once
for permission to install apps from that source.

## How to use

1. **On the PC,** open **Padwing** from the application menu. An icon appears in the system tray.
2. **On the tablet,** open **Padwing**. Your PC shows up in the list. Tap it.
3. **First time only:** type on the tablet the 6‑digit code shown on the PC.
4. **Done.** The tablet is now a monitor. Choose which side it sits on in the Padwing window (Left / Right / Above / Below), or open KDE's Display Settings for everything else.

Next time, just open the app on the tablet. It reconnects by itself.

### On the tablet

- **Three‑finger tap** opens the quick panel: connection quality, picture profile (Automatic / Sharp / Smooth), touch mode, disconnect.
- **Touch mode:** *Fingers and pen*, *Pen only* (fingers and palm are ignored, good for drawing with an S Pen) or *Off*.
- **Edge swipes** still open Android's system bars and never reach the PC.
- **Rotate the tablet** and the virtual display follows.

### On the PC

Closing the window does not disconnect anything; the service stays in the
tray. "Quit" in the tray menu stops everything.

### Using a USB cable instead of Wi‑Fi

1. Plug the tablet into the PC.
2. On the tablet, turn on **USB tethering** (Settings › Connections › Mobile Hotspot and Tethering).
3. Open Padwing on the tablet. The PC appears in the list as usual.

The video still travels as network traffic, just over the cable. Tip: if the
tablet has mobile data, the PC may start using it for internet while
tethering is on.

## Firewall

Padwing uses **TCP 47800** (control), **UDP 47801** (video and discovery) and
**UDP 5353** (mDNS). If your PC runs a firewall:

```bash
# firewalld
sudo firewall-cmd --permanent --add-port=47800/tcp --add-port=47801/udp --add-service=mdns && sudo firewall-cmd --reload
# ufw
sudo ufw allow 47800/tcp && sudo ufw allow 47801/udp && sudo ufw allow 5353/udp
```

## Troubleshooting

| Symptom | What to do |
|---|---|
| The PC does not appear on the tablet | Check that both are on the same network and Padwing is running on the PC. Guest networks and "client isolation" block discovery: use **Type IP address** (the address is shown in the Padwing window), or use a USB cable. |
| "The computer refused the connection" | The service is not running, or "Allow connections" is off in the Padwing window. |
| "The computer did not respond" | Almost always the firewall. See above. |
| "The identity of the computer changed" | Padwing was reinstalled on the PC. In the tablet's Settings, remove the PC and pair again. |
| Glitches or stutter | Prefer 5 GHz Wi‑Fi or USB. Pick **Smooth** in the quick panel. As a last resort, turn on **Compatibility mode (H.264)** in Settings. |
| No new monitor shows up in KDE | Run `padwing --install` again (it renews KWin's permission). You must be in a Plasma **Wayland** session. |
| No NVIDIA GPU | It works in software (H.264, up to 30 fps) and uses more CPU. |

For logs, quit from the tray menu and run `padwing daemon` in a terminal.

## Command line

```
padwing               open the window (starts the service if needed)
padwing daemon        background service: virtual display, video, tray
padwing --install     desktop integration (menu, autostart, KWin permission)
padwing --uninstall   remove the integration
```

## How it works

```
PC (Linux)                                         Tablet (Android)
KWin virtual output ─▶ PipeWire capture            MediaCodec (hardware, low latency)
        ─▶ NVENC / OpenH264 ─▶ AES‑256‑GCM ─ UDP ─▶ reassembly + NACK ─▶ SurfaceView
KWin fake input   ◀──────────── TLS 1.3 (TCP) ◀──── touch and pen
```

- Capture is damage driven: no change on screen, no frames.
- No B‑frames, infinite GOP, keyframes only on demand. Lost packets are retransmitted; a lost frame triggers a keyframe request.
- Bitrate adapts to packet loss and round‑trip time.
- The protocol is documented in [docs/protocol.md](docs/protocol.md), with shared test vectors checked by both the Rust and Kotlin test suites.

## Tested with

| Device | Result |
|---|---|
| Samsung Galaxy Tab S6 (SM‑T865), Android 12 | Works: HEVC hardware decode, touch, rotation, Wi‑Fi and USB |
| Android 15 emulator (Pixel Tablet) | Works |
| Samsung QN55QN83BA TV (Tizen 6.5), TV app | Works: 1080p60 HEVC, sound. Controllers tested on the PC side only |
| PC: Arch Linux, Plasma 6 Wayland, NVIDIA RTX 3060 | Works |

Tried it on something else? Please [open an issue](https://github.com/P3droSoares/Padwing/issues/new/choose) and tell us, working or not. Details in [docs/devices.md](docs/devices.md).

## Build from source

Everything goes into `.devtools/` inside the repository: no sudo, nothing installed system‑wide.

```bash
scripts/setup-dev.sh       # libclang, nasm, static FFmpeg, JDK 21, Android SDK
scripts/build-release.sh   # produces out/: Linux binary, APK and tarball
```

The first run of `build-release.sh` creates an APK signing key in
`.devtools/keystore/`. Back it up: app updates must be signed with the same key.

Tests: `cd host && cargo test` and `cd android && ./gradlew testDebugUnitTest`.

Samsung TV app: `scripts/setup-tv-dev.sh`, then `tv/app/build.sh` (details in [docs/tv-setup.md](docs/tv-setup.md)).

```
host/                       Rust workspace
  crates/padwing-proto      protocol: messages, crypto, UDP packets, reassembly
  crates/padwing-display    KWin: virtual output, PipeWire capture, input
  crates/padwing-encode     NVENC (static FFmpeg) and OpenH264
  crates/padwing-audio      PC sound to the TV (PipeWire virtual output, PCM over UDP)
  crates/padwing-input      virtual game controllers (uinput)
  crates/padwing            the binary: service, TLS, mDNS, tray, D‑Bus, Slint window
android/                    Kotlin / Jetpack Compose app
tv/                         Samsung TV (Tizen) app: web UI + C++/WebAssembly core
docs/                       protocol, test vectors, measurements, design plan
packaging/                  installer, desktop entries, Arch PKGBUILD
```

## Roadmap

Help is welcome on any of these:

- Windows host
- GNOME and wlroots support (via the screencast portal)
- Zero‑copy capture (DMA‑BUF straight into the encoder)
- VA‑API encoding for Intel and AMD GPUs
- Pen pressure and tilt
- Sound on the tablet (the TV already has it)
- Samsung TV: app store release, 4K with zero‑copy capture

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Bug reports with the device model, Android version and the output of `padwing daemon` are the most useful thing you can send.

## License

Padwing is released under the [MIT License](LICENSE).

The Linux binary embeds FFmpeg (LGPL 2.1+, built with NVENC only) and OpenH264
(BSD‑2‑Clause). The exact FFmpeg build script is in
[`host/third_party/build-ffmpeg.sh`](host/third_party/build-ffmpeg.sh).
