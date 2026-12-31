#!/bin/bash
# Builds "Color Tune.app" in this folder.
# UNIVERSAL=1 makes one app for Intel and Apple chips; it needs both Rust targets.
set -euo pipefail
cd "$(dirname "$0")"

# Keep your home folder's name out of the finished program.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build"
# The oldest macOS with every picture finder the app uses.
export MACOSX_DEPLOYMENT_TARGET=14.0

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -n "${UNIVERSAL:-}" ]; then
    for chip in x86_64 aarch64; do
        cargo build --release --locked -p tune-app --target $chip-apple-darwin
    done
    lipo -create -output "$work/color-tune" target/{x86_64,aarch64}-apple-darwin/release/color-tune
else
    cargo build --release -p tune-app
    cp target/release/color-tune "$work/color-tune"
fi

swift packaging/icon.swift "$work/icon.png"
mkdir "$work/AppIcon.iconset"
for size in 16 32 128 256 512; do
    sips -z $size $size "$work/icon.png" --out "$work/AppIcon.iconset/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) "$work/icon.png" --out "$work/AppIcon.iconset/icon_${size}x${size}@2x.png" >/dev/null
done

app="Color Tune.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp packaging/Info.plist "$app/Contents/"
cp LICENSE "$app/Contents/Resources/"
cp "$work/color-tune" "$app/Contents/MacOS/"
iconutil -c icns "$work/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"
xattr -cr "$app"
codesign --force --sign - "$app"
echo "Built $PWD/$app"
