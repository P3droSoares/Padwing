#!/usr/bin/env bash
# Builds the Padwing TV app: compiles the WASM core (Samsung Emscripten,
# mbedTLS) and packages a signed .wgt.
# usage: tv/app/build.sh [out-dir]   (default: tv/out)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out="${1:-$root/tv/out}"
source "$root/tv/env.sh"
mbed="$root/.devtools/src-mbedtls/mbedtls-3.6.8"
build="$root/tv/build"
mkdir -p "$build"
# Same config for the library and for code that includes its headers.
mbedcfg=(-DMBEDTLS_USER_CONFIG_FILE='"mbedtls_user_config.h"' -I"$here/core")

if [ ! -f "$build/libmbedtls.a" ]; then
  echo "== mbedTLS"
  make -C "$mbed/library" clean >/dev/null
  make -C "$mbed/library" -j"$(nproc)" CC=emcc AR=emar \
    CFLAGS="-O2 -s USE_PTHREADS=1 -DMBEDTLS_USER_CONFIG_FILE='\"mbedtls_user_config.h\"' -I$here/core" \
    libmbedcrypto.a libmbedx509.a libmbedtls.a >/dev/null
  cp "$mbed/library/"lib*.a "$build/"
fi

echo "== core"
emcc -O2 -std=c++14 -Wall -Wno-unused-function \
  -I"$mbed/include" "${mbedcfg[@]}" \
  "$here/core/client.cc" "$here/core/crypto.cc" \
  "$build/libmbedtls.a" "$build/libmbedx509.a" "$build/libmbedcrypto.a" \
  -o "$build/core.js" \
  -s USE_PTHREADS=1 -s PTHREAD_POOL_SIZE=4 -s ENVIRONMENT_MAY_BE_TIZEN=1 -s DISABLE_EXCEPTION_CATCHING=0 \
  -s TOTAL_MEMORY=268435456 -s ALLOW_MEMORY_GROWTH=0 \
  -s "EXPORTED_FUNCTIONS=['_main','_free','_pw_init','_pw_connect','_pw_pin','_pw_stop','_pw_set_profile','_pw_gamepad_attach','_pw_gamepad_state','_pw_discover']" \
  -s "EXTRA_EXPORTED_RUNTIME_METHODS=['ccall','UTF8ToString']" \
  2>&1 | grep -vE "no version information|cache:INFO" || true
test -f "$build/core.wasm"

echo "== package"
stage="$build/stage"
rm -rf "$stage" && mkdir -p "$stage/js" "$stage/css"
cp "$here/config.xml" "$here/index.html" "$here/icon.png" "$stage/"
cp "$here/css/"*.css "$stage/css/"
cp "$here/js/"*.js "$stage/js/"
# Development builds send UI and core logs to a PC (tv/probe/pc_server.py).
if [ -n "${PADWING_TV_DEVLOG:-}" ]; then
  echo "var DEVLOG = '$PADWING_TV_DEVLOG';" > "$stage/js/devlog.js"
else
  echo "var DEVLOG = null;" > "$stage/js/devlog.js"
fi
cp "$build/core.js" "$build/core.wasm" "$build/core.worker.js" "$stage/"
[ -f "$build/core.js.mem" ] && cp "$build/core.js.mem" "$stage/"
"$root/tv/package.sh" "$stage" "$out" >/dev/null
mv "$out/stage.wgt" "$out/padwing-tv.wgt"
echo "$out/padwing-tv.wgt"
