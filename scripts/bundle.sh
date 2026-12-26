#!/bin/sh
# Builds target/Spek.app, signed for use on this Mac.
set -eu

cd "$(dirname "$0")/.."
cargo build --release --locked -p spek-mac --target-dir target
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)

app=target/Spek.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/spek-mac "$app/Contents/MacOS/Spek"
cp crates/spek-mac/resources/Spek.icns LICENSE CREDITS.md deps/ffmpeg/COPYING.LGPLv2.1 \
    "$app/Contents/Resources/"
sed "s/VERSION/$version/" crates/spek-mac/resources/Info.plist > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
codesign --force --sign - "$app"
echo "Built $app"
