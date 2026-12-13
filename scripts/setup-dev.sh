#!/usr/bin/env bash
# Prepares everything needed to build Padwing inside ./.devtools — no sudo, nothing
# installed system-wide. Safe to re-run: each step is skipped when already done.
#
# System requirements (already present on a normal Arch + Plasma dev machine):
#   rust (rustup), gcc, make, python3, curl, pkg-config, pipewire and wayland headers.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
D="$ROOT/.devtools"
mkdir -p "$D"
step() { printf '\n==> %s\n' "$*"; }

# libclang for bindgen (FFmpeg bindings), from the pip wheel.
if [ ! -d "$D/venv" ]; then
    step "libclang (pip wheel)"
    python3 -m venv "$D/venv"
    "$D/venv/bin/pip" install -q libclang
fi

# nasm: SIMD for the embedded OpenH264 software encoder.
if [ ! -x "$D/nasm/bin/nasm" ]; then
    step "nasm 2.16.03"
    mkdir -p "$D/src-nasm" && cd "$D/src-nasm"
    curl -fsSLO https://www.nasm.us/pub/nasm/releasebuilds/2.16.03/nasm-2.16.03.tar.xz
    echo "1412a1c760bbd05db026b6c0d1657affd6631cd0a63cddb6f73cc6d4aa616148  nasm-2.16.03.tar.xz" | sha256sum -c -
    tar xf nasm-2.16.03.tar.xz && cd nasm-2.16.03
    ./configure --prefix="$D/nasm" >/dev/null && make -j"$(nproc)" -s >/dev/null && make install -s >/dev/null
fi

# Minimal static FFmpeg (NVENC only, LGPL).
step "FFmpeg (static, NVENC only)"
"$ROOT/host/third_party/build-ffmpeg.sh"

# JDK 21 for the Android build.
if [ ! -x "$D/jdk/bin/java" ]; then
    step "JDK 21 (Temurin)"
    curl -fsSL -o "$D/jdk.tar.gz" "https://api.adoptium.net/v3/binary/latest/21/ga/linux/x64/jdk/hotspot/normal/eclipse"
    mkdir -p "$D/jdk" && tar xzf "$D/jdk.tar.gz" -C "$D/jdk" --strip-components=1 && rm "$D/jdk.tar.gz"
fi

# Android SDK (command-line tools, platform 36, build-tools).
export JAVA_HOME="$D/jdk" ANDROID_HOME="$D/android-sdk"
if [ ! -x "$D/android-sdk/cmdline-tools/latest/bin/sdkmanager" ]; then
    step "Android command-line tools"
    curl -fsSL -o "$D/clt.zip" https://dl.google.com/android/repository/commandlinetools-linux-17093898_latest.zip
    mkdir -p "$D/android-sdk/cmdline-tools"
    python3 -c "import zipfile,sys; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])" "$D/clt.zip" "$D/android-sdk/cmdline-tools"
    mv "$D/android-sdk/cmdline-tools/cmdline-tools" "$D/android-sdk/cmdline-tools/latest"
    chmod +x "$D/android-sdk/cmdline-tools/latest/bin/"*
    rm "$D/clt.zip"
fi
step "Android SDK packages"
yes | "$D/android-sdk/cmdline-tools/latest/bin/sdkmanager" --licenses >/dev/null 2>&1 || true
"$D/android-sdk/cmdline-tools/latest/bin/sdkmanager" --install "platform-tools" "platforms;android-36" "build-tools;36.0.0" >/dev/null
echo "sdk.dir=$D/android-sdk" > "$ROOT/android/local.properties"

step "Pronto. Próximo passo: scripts/build-release.sh"
