#!/bin/bash
# Regenerates the app icon bundle/icon/Toolcrab.icns from bundle/icon/toolcrab.svg.
#
#   scripts/make-icon.sh              writes bundle/icon/Toolcrab.icns
#   scripts/make-icon.sh <out.icns>   writes the icon there instead
#
# Run it after editing the SVG and commit both files: scripts/bundle.sh only copies the .icns.
# Needs the Xcode command line tools (swift, for scripts/render-svg.swift) and iconutil.
set -euo pipefail

cd "$(dirname "$0")/.."

out="${1:-bundle/icon/Toolcrab.icns}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

iconset="$work/Toolcrab.iconset"
mkdir "$iconset"
swift scripts/render-svg.swift bundle/icon/toolcrab.svg "$iconset" \
    icon_16x16=16 icon_16x16@2x=32 \
    icon_32x32=32 icon_32x32@2x=64 \
    icon_128x128=128 icon_128x128@2x=256 \
    icon_256x256=256 icon_256x256@2x=512 \
    icon_512x512=512 icon_512x512@2x=1024
iconutil -c icns "$iconset" -o "$out"

echo "Wrote $out"
