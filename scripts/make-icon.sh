#!/bin/bash
# Regenerates the app icon bundle/icon/Toolcrab.icns, the sidebar image
# crates/toolcrab_ui/assets/app-icon.png, the Linux app icon bundle/linux/toolcrab-256.png and
# the Linux tray icon crates/toolcrab_platform/src/linux/tray-*.argb from bundle/icon/toolcrab.png.
#
#   scripts/make-icon.sh              writes bundle/icon/Toolcrab.icns
#   scripts/make-icon.sh <out.icns>   writes the icon there instead
#
# The source is a 1024x1024 PNG with a transparent background and the tile at
# (100,100) 824x824, the macOS icon grid the sidebar layout relies on.
# Run it after replacing the PNG and commit all the files: scripts/bundle.sh only copies the
# .icns, and the sidebar PNG and the tray pixels are embedded in the binary.
# Needs sips and iconutil (both ship with macOS) and python3.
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

# The Linux app icon, which scripts/install-linux-dev.sh installs into the icon theme.
sips -z 256 256 "$src" --out bundle/linux/toolcrab-256.png >/dev/null
echo "Wrote bundle/linux/toolcrab-256.png"

# The Linux tray icon: the tile without the transparent margin, as raw ARGB32 pixels in network
# byte order (the StatusNotifierItem pixmap format), so the app needs no PNG decoder.
sips -c 824 824 "$src" --out "$work/tile.png" >/dev/null
for size in 32 64; do
    sips -z "$size" "$size" "$work/tile.png" --out "$work/tray-$size.png" >/dev/null
    out_argb="crates/toolcrab_platform/src/linux/tray-$size.argb"
    python3 -I - "$work/tray-$size.png" "$out_argb" <<'PY'
import struct, sys, zlib
data = open(sys.argv[1], "rb").read()
pos, idat = 8, b""
while pos < len(data):
    length, kind = struct.unpack(">I4s", data[pos:pos + 8])
    body = data[pos + 8:pos + 8 + length]
    if kind == b"IHDR":
        width, height, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", body)
        assert (depth, color, interlace) == (8, 6, 0), "expected 8-bit RGBA, not interlaced"
    elif kind == b"IDAT":
        idat += body
    pos += 12 + length
raw, stride, rows, prev = zlib.decompress(idat), width * 4, [], bytearray(width * 4)
for y in range(height):
    kind, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
    for i in range(stride):
        a = line[i - 4] if i >= 4 else 0
        b, c = prev[i], prev[i - 4] if i >= 4 else 0
        if kind == 1: line[i] = (line[i] + a) & 255
        elif kind == 2: line[i] = (line[i] + b) & 255
        elif kind == 3: line[i] = (line[i] + (a + b) // 2) & 255
        elif kind == 4:
            p = a + b - c
            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
            line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
    rows.append(line)
    prev = line
argb = bytearray()
for line in rows:
    for i in range(0, stride, 4):
        argb += bytes((line[i + 3], line[i], line[i + 1], line[i + 2]))
open(sys.argv[2], "wb").write(argb)
PY
    echo "Wrote $out_argb"
done
