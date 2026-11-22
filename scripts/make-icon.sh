#!/bin/bash
# Regenerates the app icon bundle/icon/Toolcrab.icns, the sidebar image
# crates/toolcrab_ui/assets/app-icon.png, the Linux app icon bundle/linux/toolcrab-256.png and
# the Windows app icon bundle/icon/toolcrab.ico from bundle/icon/toolcrab.png, and draws the
# Linux tray glyph crates/toolcrab_platform/src/linux/tray-*.argb.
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

# The Linux app icon, which scripts/install-linux-dev.sh installs into the icon theme: the tile
# without the transparent margin, so it fills its dock slot like the other Linux app icons.
sips -c 824 824 "$src" --out "$work/tile.png" >/dev/null
sips -z 256 256 "$work/tile.png" --out bundle/linux/toolcrab-256.png >/dev/null
echo "Wrote bundle/linux/toolcrab-256.png"

python3 -I scripts/make-ico.py

# The Linux tray icon: a white crossed wrench and screwdriver on transparent, like the other
# status icons of a dark top bar, drawn here with 8x8 supersampled coverage and written as raw
# ARGB32 pixels in network byte order (the StatusNotifierItem pixmap format).
python3 -I - crates/toolcrab_platform/src/linux <<'PY'
import math, sys

S = 1 / math.sqrt(2)

def seg(px, py, ax, ay, bx, by):
    """Distance from the point to the segment a-b."""
    dx, dy = bx - ax, by - ay
    t = max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)))
    return math.hypot(px - ax - t * dx, py - ay - t * dy)

# The shapes sit on a 64x64 grid, y down, and cross at the centre.
def screwdriver(x, y, grow=0.0):
    return (seg(x, y, 41, 41, 52, 52) <= 6.5 + grow
            or seg(x, y, 37, 37, 40, 40) <= 4.0 + grow
            or seg(x, y, 13, 13, 38, 38) <= 2.6 + grow)

def wrench(x, y):
    hx, hy = 45, 19
    u, v = (x - hx) * S - (y - hy) * S, (x - hx) * S + (y - hy) * S
    if u > -2.0 and abs(v) < 4.4:
        return False
    return seg(x, y, 13, 51, hx, hy) <= 4.2 or math.hypot(x - hx, y - hy) <= 11.5

def inside(x, y):
    # A gap around the screwdriver keeps the two tools apart where they cross.
    return screwdriver(x, y) or (wrench(x, y) and not screwdriver(x, y, 2.4))

for size in (32, 64):
    n, scale, argb = 8, 64 / size, bytearray()
    for j in range(size):
        for i in range(size):
            hits = sum(inside((i + (a + 0.5) / n) * scale, (j + (b + 0.5) / n) * scale)
                       for a in range(n) for b in range(n))
            argb += bytes((round(255 * hits / (n * n)), 255, 255, 255))
    out = f"{sys.argv[1]}/tray-{size}.argb"
    open(out, "wb").write(argb)
    print(f"Wrote {out}")
PY
