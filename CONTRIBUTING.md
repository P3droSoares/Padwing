# Contributing to Padwing

Thanks for helping. Issues and pull requests are welcome, in English or Portuguese.

## Reporting a bug

Please include:

- PC: distribution, Plasma version, GPU and driver.
- Tablet: model and Android version.
- Network: Wi‑Fi band (2.4 or 5 GHz) or USB.
- What you did, what you expected, what happened.
- Logs: quit Padwing from the tray, run `padwing daemon` in a terminal, reproduce, and paste the output.

## Reporting a device

Working or not, device reports are valuable. Use the "Device report" issue template.

## Building

```bash
scripts/setup-dev.sh       # toolchain into .devtools/, no sudo
scripts/build-release.sh   # binary, APK and tarball into out/
```

## Rules of the code base

- `docs/protocol.md` is the source of truth. If you change the wire format, change the document and the shared test vectors (`PADWING_WRITE_VECTORS=1 cargo test -p padwing-proto`) in the same commit. The Kotlin tests read the same vectors.
- Run both test suites before opening a pull request: `cd host && cargo test` and `cd android && ./gradlew testDebugUnitTest`.
- No telemetry and no internet access. Padwing works entirely on the local network.
- No new runtime dependency for end users: link statically or do not use it.
- Keep commits focused, and explain the "why" in the message.

## Good first areas

See the Roadmap in the README. The Windows host and GNOME/wlroots support are the most requested.
