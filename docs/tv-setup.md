# Samsung TV as a monitor (experimental)

The Padwing TV app turns a Samsung smart TV (Tizen) into one more monitor for
the PC, with sound and game controllers. The PC side is the same `padwing`
program used for tablets.

| | |
|---|---|
| Tested | Samsung QN55QN83BA (2022, Tizen 6.5), 1080p60 HEVC over Wi‑Fi: 60 fps, ~5 ms estimated network+decode delay |
| Should work | Samsung TVs from 2021 on (Tizen 6.0+), which have the "WASM Player" API |
| Does not work | Older Samsung TVs, LG, Android TV (use the Android app there) |

What you get:

- **Extended display** at 1920×1080 (or 3840×2160 in the app settings), HEVC or H.264, hardware decoded in the TV's low‑latency mode.
- **Sound.** While the TV is connected, the PC's default output becomes "Padwing — TV". Disconnecting restores the previous output. Uncompressed 48 kHz stereo, about 1.5 Mbit/s.
- **Game controllers.** Pair a controller with the TV (Bluetooth or USB); the PC sees an Xbox 360 controller per pad, up to 4. Needs write access to `/dev/uinput` (most desktop distributions grant it to the logged‑in user).
- **Remote control.** Enter or Back during the stream opens the quick panel (quality, network stats, controllers, disconnect). With a controller: hold Select + Start for 1 second.

Use the TV's **Game Mode** (Settings → General → External Device Manager →
Game Mode Settings, or the tip shown by the app) for the lowest picture delay.

## Installing the app

Samsung only installs apps from its store, except on TVs in **Developer Mode**.
Until the app is in the store, install it from a PC on the same network.

### 1. Developer Mode on the TV

1. Open **Apps** on the TV.
2. On the Apps screen, type `1` `2` `3` `4` `5` on the remote's number keys.
   On remotes without numbers, press the **123** button (or long press
   Volume/Channel) to show a number pad. On some models it only works inside
   **Apps → App Settings** (Configurações de aplicativos).
3. In the window that opens, turn **Developer mode** on and type the PC's IP
   address in **Host PC IP**. To erase a wrong IP, use the delete key of the
   on‑screen keyboard; typing over the field does not replace it.
4. Restart the TV (hold the power button until the logo shows).

### 2. Tools on the PC (once)

```bash
scripts/setup-dev.sh      # JDK (also used by the Android build)
scripts/setup-tv-dev.sh   # Tizen CLI, Samsung Emscripten, mbedTLS, signing profile
```

Everything goes into `.devtools/`. Back up `.devtools/keystore/`: updates of
an installed app must carry the same author certificate.

### 3. Build and install

```bash
tv/app/build.sh                                   # tv/out/padwing-tv.wgt
tv/install.sh tv/out/padwing-tv.wgt <tv-ip>       # installs and opens it
```

The app shows up as **Padwing** in the TV's app list.

## Using it

1. Run `padwing` on the PC.
2. Open Padwing on the TV. PCs on the network appear in the list; choose one.
   Or choose **Enter IP** and type the PC's address.
3. The first time, the PC shows a 6‑digit code; type it on the TV.
4. The TV becomes an extra monitor. Place it in KDE's Display Settings.

After pairing, opening the app connects to the PC by itself (Back cancels).

## Troubleshooting

| Problem | Fix |
|---|---|
| `sdb connect` fails | Developer Mode on and the **Host PC IP** is this PC? The first connection after the TV wakes up often fails; `tv/install.sh` retries once. |
| PC not listed on the TV | Firewall: allow UDP 47801 and TCP 47800 (see the README). Or use **Enter IP**. |
| No sound | `pactl info` must work on the PC (PipeWire with pipewire‑pulse). Check the TV volume. |
| Controller does nothing in games | `ls -l /dev/uinput`: your user needs write access. |
| Picture stutters | Use 5 GHz Wi‑Fi or a cable on the TV, Game Mode on, profile "Smooth" in the quick panel. |

## How it works

The app is a web app with a WebAssembly core (C++, built with Samsung's
Emscripten). The core speaks the same protocol as the tablet
([protocol.md](protocol.md)): TLS 1.3 with mbedTLS, encrypted UDP video,
NACK‑based retransmission. Video and sound go to the TV's hardware decoder
through Samsung's WASM Player API (`ElementaryMediaStreamSource`) in
ultra‑low‑latency mode. TV‑only extensions of the protocol: `Hello` client
kind and capabilities, `AudioConfig` and audio packets, `GamepadAttach` and
`GamepadState`.
