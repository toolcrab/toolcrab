#!/usr/bin/env python3
# Writes the Windows app icon bundle/icon/toolcrab.ico from bundle/icon/toolcrab.png: the tile
# without the transparent macOS margin, 16 to 48 and 64 px as uncompressed 32-bit BGRA DIBs
# (what rc.exe reads reliably), 256 px as PNG. crates/toolcrab/build.rs embeds it into the exe.
#
#   python3 -I scripts/make-ico.py              writes bundle/icon/toolcrab.ico
#   python3 -I scripts/make-ico.py <out.ico>    writes the icon there instead
#
# Needs sips (ships with macOS); scripts/make-icon.sh runs it too.
import os, struct, subprocess, sys, tempfile, zlib

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
SRC = os.path.join(ROOT, "bundle/icon/toolcrab.png")
OUT = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "bundle/icon/toolcrab.ico")
SIZES = (16, 20, 24, 32, 40, 48, 64, 256)
TILE = 824


def sips(args):
    subprocess.run(["sips", *args], check=True, stdout=subprocess.DEVNULL)


def rgba_rows(png, size):
    """Decodes a non-interlaced 8-bit RGBA PNG into rows of RGBA bytes, top row first."""
    assert png[:8] == b"\x89PNG\r\n\x1a\n"
    pos, idat = 8, b""
    while pos < len(png):
        length, kind = struct.unpack(">I4s", png[pos:pos + 8])
        body = png[pos + 8:pos + 8 + length]
        if kind == b"IHDR":
            w, h, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", body)
            assert (w, h, depth, color, interlace) == (size, size, 8, 6, 0), (w, h, depth, color)
        elif kind == b"IDAT":
            idat += body
        pos += 12 + length
    raw, stride, rows, prev = zlib.decompress(idat), size * 4, [], bytearray(size * 4)
    for y in range(size):
        kind, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - 4] if i >= 4 else 0
            b, c = prev[i], prev[i - 4] if i >= 4 else 0
            if kind == 1:
                line[i] = (line[i] + a) & 255
            elif kind == 2:
                line[i] = (line[i] + b) & 255
            elif kind == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif kind == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(bytes(line))
        prev = line
    return rows


def dib(rows, size):
    """A BITMAPINFOHEADER with doubled height, bottom-up BGRA pixels and an all-zero AND mask."""
    pixels = b"".join(bytes(row[i + j] for i in range(0, len(row), 4) for j in (2, 1, 0, 3))
                      for row in reversed(rows))
    mask = bytes(((size + 31) // 32 * 4) * size)
    return struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(pixels) + len(mask),
                       0, 0, 0, 0) + pixels + mask


with tempfile.TemporaryDirectory() as work:
    tile = os.path.join(work, "tile.png")
    sips(["-c", str(TILE), str(TILE), SRC, "--out", tile])
    images = []
    for size in SIZES:
        path = os.path.join(work, f"{size}.png")
        sips(["-s", "format", "png", "-z", str(size), str(size), tile, "--out", path])
        png = open(path, "rb").read()
        images.append(png if size == 256 else dib(rgba_rows(png, size), size))

offset = 6 + 16 * len(SIZES)
header = struct.pack("<HHH", 0, 1, len(SIZES))
for size, data in zip(SIZES, images):
    header += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
with open(OUT, "wb") as out:
    out.write(header + b"".join(images))
print(f"Wrote {os.path.relpath(OUT, ROOT)}")
