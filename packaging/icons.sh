#!/bin/sh
# Makes the icon files of assets/ from the drawing in src/icon.rs. Needs ImageMagick.
# Only to run after a change to the drawing or its colors.
set -eu
cd "$(dirname "$0")/.."
cargo test --release export_icon -- --ignored
cd target/icon
for s in 16 20 24 32 40 48 64 128 256 1024; do
  convert -size "${s}x$s" -depth 8 "$s.rgba" -strip "PNG32:$s.png"
done
convert 16.png 20.png 24.png 32.png 40.png 48.png 64.png 128.png 256.png ../../assets/icon.ico
cp 1024.png ../../assets/icon-1024.png
