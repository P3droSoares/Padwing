#!/usr/bin/env bash
# Builds the minimal static FFmpeg embedded in Padwing.
# Only the NVENC encoders; NVENC/CUDA are loaded at runtime with dlopen from
# the NVIDIA driver, so the final binary has no FFmpeg/NVIDIA link-time deps.
# LGPL build: no --enable-gpl, no --enable-nonfree.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
FFMPEG_VER=9.1
FFMPEG_SHA=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
NVH_VER=n12.1.14.0
NVH_SHA=2fefaa227d2a3b4170797796425a59d1dd2ed5fd231db9b4244468ba327acd0b

BUILD="$HERE/build"
PREFIX="$BUILD/prefix"
STAMP="$PREFIX/.padwing-ffmpeg-$FFMPEG_VER-$NVH_VER-p1"

if [[ -f "$STAMP" ]]; then
  echo "ffmpeg já compilado em $PREFIX"
  exit 0
fi

mkdir -p "$BUILD"
cd "$BUILD"

fetch() { # url file sha
  if [[ ! -f "$HERE/$2" ]]; then curl -fL --retry 3 -o "$HERE/$2" "$1"; fi
  echo "$3  $HERE/$2" | sha256sum -c -
}
fetch "https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VER.tar.xz" "ffmpeg-$FFMPEG_VER.tar.xz" "$FFMPEG_SHA"
fetch "https://github.com/FFmpeg/nv-codec-headers/archive/refs/tags/$NVH_VER.tar.gz" "nv-codec-headers-$NVH_VER.tar.gz" "$NVH_SHA"

rm -rf "ffmpeg-$FFMPEG_VER" "nv-codec-headers-$NVH_VER"
tar xJf "$HERE/ffmpeg-$FFMPEG_VER.tar.xz"
tar xzf "$HERE/nv-codec-headers-$NVH_VER.tar.gz"

make -C "nv-codec-headers-$NVH_VER" PREFIX="$PREFIX" install >/dev/null

cd "ffmpeg-$FFMPEG_VER"
# Patch: a bitrate-only change must not reset the encoder / force an IDR
# (NVENC supports it natively; an IDR every ABR step wastes bandwidth).
perl -0pi -e 's/(if \(reconfig_bitrate\) \{\n)\s*params\.resetEncoder = 1;\n\s*params\.forceIDR = 1;\n/$1/' libavcodec/nvenc.c
if grep -A3 'if (reconfig_bitrate) {' libavcodec/nvenc.c | grep -q forceIDR; then
  echo "patch nvenc reconfig falhou" >&2; exit 1
fi
PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig" ./configure \
  --prefix="$PREFIX" \
  --enable-static --disable-shared --enable-pic \
  --disable-programs --disable-doc --disable-debug \
  --disable-everything --disable-autodetect --disable-network \
  --disable-avdevice --disable-avformat --disable-avfilter \
  --disable-swscale --disable-swresample \
  --disable-x86asm \
  --enable-ffnvcodec --enable-nvenc \
  --enable-encoder=h264_nvenc,hevc_nvenc,av1_nvenc \
  --extra-cflags="-O2"
make -j"$(nproc)"
make install
touch "$STAMP"
echo "ffmpeg instalado em $PREFIX"
