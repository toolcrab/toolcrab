#!/bin/bash
# Regenerates the app icon bundle/icon/Toolcrab.icns and the sidebar image
# crates/toolcrab_ui/assets/app-icon.png from bundle/icon/toolcrab.png.
#
#   scripts/make-icon.sh              writes bundle/icon/Toolcrab.icns
#   scripts/make-icon.sh <out.icns>   writes the icon there instead
#
# The source is a 1024x1024 PNG with a transparent background and the tile at
# (100,100) 824x824, the macOS icon grid the sidebar layout relies on.
# Run it after replacing the PNG and commit all three files: scripts/bundle.sh only copies the
# .icns, and the sidebar PNG is embedded in the binary.
# Needs sips and iconutil (both ship with macOS).
set -euo pipefail

cd "$(dirname "$0")/.."

src=bundle/icon/toolcrab.png
out="${1:-bundle/icon/Toolcrab.icns}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

iconset="$work/Toolcrab.iconset"
mkdir "$iconset"
for entry in \
    icon_16x16=16 icon_16x16@2x=32 \
    icon_32x32=32 icon_32x32@2x=64 \
    icon_128x128=128 icon_128x128@2x=256 \
    icon_256x256=256 icon_256x256@2x=512 \
    icon_512x512=512 icon_512x512@2x=1024; do
    size="${entry#*=}"
    sips -z "$size" "$size" "$src" --out "$iconset/${entry%=*}.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$out"
echo "Wrote $out"

# 2x of the image at the top of the main window's sidebar (tokens::WINDOW_APP_ICON, 80 pt).
sips -z 160 160 "$src" --out crates/toolcrab_ui/assets/app-icon.png >/dev/null
echo "Wrote crates/toolcrab_ui/assets/app-icon.png"
