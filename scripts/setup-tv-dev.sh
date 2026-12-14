#!/usr/bin/env bash
# Prepares the tools to build the Samsung TV app (tv/) inside ./.devtools —
# no sudo, nothing installed system-wide. Safe to re-run.
#
# Needs: the JDK from scripts/setup-dev.sh (.devtools/jdk), python3, curl,
# bsdtar (libarchive), make, and libxml2 (any soname; a compat link is made).
#
# Downloads:
#   - Tizen Studio 6.1 web CLI (download.tizen.org) + Samsung TV extensions
#   - Samsung's Emscripten 1.39.4.7 (fastcomp), the only compiler whose output
#     the TV's WASM player API ("WASM Player", ElementaryMediaStreamSource) accepts
#   - mbedTLS 3.6.8 (TLS 1.3 client, built to WebAssembly)
# Creates a Tizen author certificate (password in .devtools/keystore/) and the
# security profile "padwing-tv" (author + the generic Tizen distributor cert,
# which TVs in Developer Mode accept).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
D="$ROOT/.devtools"
mkdir -p "$D"
step() { printf '\n==> %s\n' "$*"; }
export JAVA_HOME="$D/jdk"
[ -x "$JAVA_HOME/bin/java" ] || { echo "Rode scripts/setup-dev.sh antes (JDK)."; exit 1; }

# Debian-only helpers the Tizen package manager calls.
if [ ! -x "$D/shims/dpkg" ]; then
    step "shims (dpkg, rpm2cpio)"
    mkdir -p "$D/shims"
    cat > "$D/shims/dpkg" <<'EOF'
#!/bin/sh
# Shim for Tizen package manager dependency checks on non-Debian hosts:
# reports every queried package as installed.
case "$1" in
  -l|--list) shift; for p in "$@"; do printf 'ii  %s  0  amd64  shim\n' "$p"; done; exit 0;;
  -s|--status) printf 'Package: %s\nStatus: install ok installed\n' "$2"; exit 0;;
  *) exit 0;;
esac
EOF
    cat > "$D/shims/rpm2cpio" <<'EOF'
#!/bin/sh
# rpm2cpio replacement using bsdtar (libarchive reads RPM payloads).
exec bsdtar -cf - --format=newc @"$1"
EOF
    chmod +x "$D/shims/"*
fi
export PATH="$D/shims:$PATH"

if [ ! -x "$D/tizen-studio/tools/ide/bin/tizen" ]; then
    step "Tizen Studio 6.1 CLI"
    mkdir -p "$D/tizen-dl"
    curl -fsSL -o "$D/tizen-dl/web-cli.bin" \
        https://download.tizen.org/sdk/Installer/tizen-studio_6.1/web-cli_Tizen_Studio_6.1_ubuntu-64.bin
    echo "7f33fe09eda4eb5d50463cf997e8f676d455060720470070ae1932994413aaf4  $D/tizen-dl/web-cli.bin" | sha256sum -c -
    chmod +x "$D/tizen-dl/web-cli.bin"
    "$D/tizen-dl/web-cli.bin" --accept-license "$D/tizen-studio"
    # Keep certificates and profiles next to the SDK, not in ~/.
    sed -i "s#^TIZEN_SDK_DATA_PATH=.*#TIZEN_SDK_DATA_PATH=$D/tizen-studio-data#" "$D/tizen-studio/sdk.info"
fi
if [ ! -d "$D/tizen-studio/tools/certificate-generator/certificates/distributor" ]; then
    step "Tizen: extensões Samsung TV"
    "$D/tizen-studio/package-manager/package-manager-cli.bin" install --accept-license \
        cert-add-on TV-SAMSUNG-Extension-Tools TV-SAMSUNG-Extension-Resources
fi

if [ ! -d "$D/samsung-emsdk/emscripten-release-bundle" ]; then
    step "Samsung Emscripten 1.39.4.7"
    mkdir -p "$D/samsung-emsdk-dl" "$D/samsung-emsdk"
    curl -fsSL -o "$D/samsung-emsdk-dl/emscripten-1.39.4.7-linux64.zip" \
        "https://developer.samsung.com/smarttv/file/a5013a65-af11-4b59-844f-2d34f14d19a9"
    echo "448c61e0ffdcc013536600eeb2e764abfa4ec49177489a563be27e3d2a5d8f4e  $D/samsung-emsdk-dl/emscripten-1.39.4.7-linux64.zip" | sha256sum -c -
    (cd "$D/samsung-emsdk" && bsdtar -xf "$D/samsung-emsdk-dl/emscripten-1.39.4.7-linux64.zip")
    (cd "$D/samsung-emsdk/emscripten-release-bundle/emsdk" && \
        EM_CONFIG="$PWD/.emscripten" ./emsdk activate --embedded latest-fastcomp >/dev/null)
fi
# emcc 1.39 imports distutils (gone from Python 3.12): setuptools provides it.
if [ ! -d "$D/venv-emsdk" ]; then
    step "Python para o emcc (setuptools)"
    python3 -m venv "$D/venv-emsdk"
    "$D/venv-emsdk/bin/pip" install -q setuptools
fi
# Its clang 6 links against libxml2.so.2.
if [ ! -e "$D/compat-lib/libxml2.so.2" ]; then
    lib="$(ls /usr/lib/libxml2.so.* /usr/lib/x86_64-linux-gnu/libxml2.so.* 2>/dev/null | grep -E 'so\.[0-9]+$' | head -1)"
    [ -n "$lib" ] || { echo "libxml2 não encontrada"; exit 1; }
    mkdir -p "$D/compat-lib" && ln -sf "$lib" "$D/compat-lib/libxml2.so.2"
fi

if [ ! -d "$D/src-mbedtls/mbedtls-3.6.8" ]; then
    step "mbedTLS 3.6.8"
    mkdir -p "$D/src-mbedtls" && cd "$D/src-mbedtls"
    curl -fsSLO https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-3.6.8/mbedtls-3.6.8.tar.bz2
    echo "bc54b818e87f49c0b3281dd85d24adaede0e63b4e822e3fbd49c005a38b9595b  mbedtls-3.6.8.tar.bz2" | sha256sum -c -
    tar xjf mbedtls-3.6.8.tar.bz2
fi

source "$ROOT/tv/env.sh"
KS="$D/keystore"
if [ ! -f "$KS/tizen-password.txt" ]; then
    step "Tizen: certificado de autor"
    mkdir -p "$KS" && chmod 700 "$KS"
    head -c 24 /dev/urandom | base64 | tr -d '/+=' | head -c 20 > "$KS/tizen-password.txt"
    chmod 600 "$KS/tizen-password.txt"
    tizen certificate -a padwing -p "$(cat "$KS/tizen-password.txt")" -c BR -n Padwing -f padwing-author
fi
if ! grep -q 'name="padwing-tv"' "$D/tizen-studio-data/profile/profiles.xml" 2>/dev/null; then
    step "Tizen: perfil de assinatura padwing-tv"
    G="$D/tizen-studio/tools/certificate-generator/certificates/distributor"
    tizen security-profiles add -A -n padwing-tv \
        -a "$D/tizen-studio-data/keystore/author/padwing-author.p12" -p "$(cat "$KS/tizen-password.txt")" \
        -d "$G/tizen-distributor-signer.p12" -dc "$G/tizen-distributor-ca.cer" -dp tizenpkcs12passfordsigner
fi
echo
echo "Pronto. Compile com: tv/app/build.sh   (gera tv/out/padwing-tv.wgt)"
echo "Instale na TV com:   tv/install.sh tv/out/padwing-tv.wgt <ip-da-tv>"
echo "Faça backup de $KS: atualizações precisam do mesmo certificado de autor."
