#!/usr/bin/env bash
# Builds the release artifacts into ./out:
#   out/padwing                 Linux program (single binary, drivers embedded)
#   out/padwing-android-<ver>.apk          Android app (signed)
#   out/padwing-linux-x86_64-<ver>.tar.gz  binary + installer + README
#   out/padwing-tv-<ver>.wgt               Samsung TV app (only if scripts/setup-tv-dev.sh was run)
#
# Signing the APK: set PADWING_KEYSTORE and PADWING_KEYSTORE_PASSWORD, or keep the
# local key in .devtools/keystore/ (created by this script on first run;
# back it up: updates to an installed app must be signed with the same key).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
D="$ROOT/.devtools"
OUT="$ROOT/out"
mkdir -p "$OUT"
step() { printf '\n==> %s\n' "$*"; }

step "Linux: cargo build --release"
(cd "$ROOT/host" && cargo build --release -p padwing)
cp "$ROOT/host/target/release/padwing" "$OUT/padwing"
VERSION="$(grep -m1 '^version' "$ROOT/host/Cargo.toml" | cut -d'"' -f2)"

step "Linux: dependências dinâmicas"
ldd "$OUT/padwing" | awk '{print "   " $1}'

step "Android: testes + APK de release"
export JAVA_HOME="$D/jdk" ANDROID_HOME="$D/android-sdk" GRADLE_USER_HOME="$D/gradle-home"
if [ -z "${PADWING_KEYSTORE:-}" ]; then
    KS="$D/keystore"
    if [ ! -f "$KS/padwing-release.jks" ]; then
        mkdir -p "$KS" && chmod 700 "$KS"
        head -c 24 /dev/urandom | base64 | tr -d '/+=' | head -c 24 > "$KS/password.txt"
        chmod 600 "$KS/password.txt"
        "$JAVA_HOME/bin/keytool" -genkeypair -keystore "$KS/padwing-release.jks" -alias padwing -keyalg EC \
            -groupname secp256r1 -sigalg SHA256withECDSA -validity 10000 -dname "CN=Padwing" \
            -storepass "$(cat "$KS/password.txt")" -keypass "$(cat "$KS/password.txt")"
        chmod 600 "$KS/padwing-release.jks"
    fi
    export PADWING_KEYSTORE="$KS/padwing-release.jks" PADWING_KEYSTORE_PASSWORD="$(cat "$KS/password.txt")"
fi
(cd "$ROOT/android" && ./gradlew --console=plain -q testDebugUnitTest assembleRelease)
cp "$ROOT/android/app/build/outputs/apk/release/app-release.apk" "$OUT/padwing-android-$VERSION.apk"

step "Pacote Linux"
STAGE="$(mktemp -d)"
P="$STAGE/padwing-$VERSION"
mkdir -p "$P"
cp "$OUT/padwing" "$P/"
cp "$ROOT/packaging/install.sh" "$P/"
cp "$ROOT/README.md" "$P/"
tar -C "$STAGE" -czf "$OUT/padwing-linux-x86_64-$VERSION.tar.gz" "padwing-$VERSION"
rm -rf "$STAGE"

FILES=("padwing-android-$VERSION.apk" "padwing-linux-x86_64-$VERSION.tar.gz")
if [ -x "$D/tizen-studio/tools/ide/bin/tizen" ]; then
    step "TV Samsung: app .wgt"
    unset PADWING_TV_DEVLOG
    "$ROOT/tv/app/build.sh" "$OUT"
    mv "$OUT/padwing-tv.wgt" "$OUT/padwing-tv-$VERSION.wgt"
    FILES+=("padwing-tv-$VERSION.wgt")
fi
(cd "$OUT" && sha256sum "${FILES[@]}" > SHA256SUMS)
step "Pronto:"
ls -lh "$OUT"
