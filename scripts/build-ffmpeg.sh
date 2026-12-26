#!/bin/sh
# Builds a static, decode-only FFmpeg into deps/ffmpeg. Needs only the Xcode Command Line Tools.
set -eu

VERSION=9.0.2
SHA256=ee80a25a5621df84498cef46917be87eab3b4f01951e85c2c7cbe5c94914ee70
export MACOSX_DEPLOYMENT_TARGET=12.0

root=$(cd "$(dirname "$0")/.." && pwd)
src="$root/deps/src"
prefix="$root/deps/ffmpeg"
archive="$src/ffmpeg-$VERSION.tar.bz2"

case "$root" in *[[:space:]]*)
    echo "FFmpeg can't be built in a folder whose path has spaces: $root" >&2
    exit 1
esac

mkdir -p "$src"
if [ ! -f "$archive" ]; then
    # Renamed once checked, so a bad or interrupted download is fetched again next time.
    curl -fSL --progress-bar -o "$archive.part" "https://ffmpeg.org/releases/ffmpeg-$VERSION.tar.bz2"
    echo "$SHA256  $archive.part" | shasum -a 256 -c -
    mv "$archive.part" "$archive"
fi
echo "$SHA256  $archive" | shasum -a 256 -c -

rm -rf "$src/ffmpeg-$VERSION" "$src/build" "$prefix"
tar xf "$archive" -C "$src"
mkdir "$src/build"
cd "$src/build"

# --disable-autodetect keeps stray Homebrew libraries out, so the app runs on other Macs.
"$src/ffmpeg-$VERSION/configure" \
    --prefix="$prefix" --cc=/usr/bin/clang --arch=arm64 \
    --disable-autodetect --enable-zlib \
    --enable-static --disable-shared \
    --disable-programs --disable-doc --disable-debug \
    --disable-network --disable-avdevice --disable-avfilter --disable-swscale \
    --disable-encoders --disable-muxers --disable-hwaccels
make -j"$(sysctl -n hw.ncpu)" install
cp "$src/ffmpeg-$VERSION/COPYING.LGPLv2.1" "$prefix/"
echo "FFmpeg $VERSION installed in $prefix"
