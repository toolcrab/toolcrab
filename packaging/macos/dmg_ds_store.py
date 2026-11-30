#!/usr/bin/env python3
"""Writes the .DS_Store of the macOS disk image's root, so Finder opens it as a fixed window.

Usage: python3 packaging/macos/dmg_ds_store.py <out file> <app name, e.g. Toolcrab.app>

The window: icon view, no toolbar, sidebar, path or status bar, 560 x 340 points; 128-point
icons, the app on the left and the Applications link on the right. The background follows the
light or dark appearance. Standard library only, no Finder: it runs on a CI runner without a
GUI session, and the same inputs always give the same bytes.

The file format (a buddy-allocated B-tree of records) is described in
https://metacpan.org/dist/Mac-Finder-DSStore/view/DSStoreFormat.pod.
"""

import plistlib
import struct
import sys

WINDOW = (200, 120, 560, 340)  # x, y, width, height
ICON_SIZE = 128
APP_AT = (150, 150)  # icon centres in the window's content
APPLICATIONS_AT = (410, 150)

PAGE_SIZE = 0x1000
ARENA_LOG = 31  # the allocator's whole space is 2^31 bytes


class Buddy:
    """A buddy allocator over [0, 2^31): blocks of 2^k bytes, aligned to their size."""

    def __init__(self):
        self.free = {k: [] for k in range(32)}
        self.free[ARENA_LOG] = [0]

    def alloc(self, size):
        k = max(5, (size - 1).bit_length())
        j = k
        while not self.free[j]:
            j += 1
            if j > ARENA_LOG:
                raise ValueError(f"no free block of {size} bytes")
        offset = self.free[j].pop(0)
        while j > k:
            j -= 1
            self.free[j].append(offset + (1 << j))
        return offset, k


def record(name, code, kind, value):
    """One record: the file name (UTF-16), a 4-character structure code, its type and value."""
    encoded = name.encode("utf-16-be")
    head = struct.pack(">I", len(encoded) // 2) + encoded + code + kind
    if kind == b"blob":
        return head + struct.pack(">I", len(value)) + value
    if kind == b"long":
        return head + struct.pack(">I", value)
    if kind == b"type":
        return head + value
    raise ValueError(f"unsupported record type {kind!r}")


def records(app):
    x, y, width, height = WINDOW
    bwsp = {
        "WindowBounds": f"{{{{{x}, {y}}}, {{{width}, {height}}}}}",
        "ShowToolbar": False,
        "ShowSidebar": False,
        "ContainerShowSidebar": False,
        "SidebarWidth": 0,
        "ShowStatusBar": False,
        "ShowPathbar": False,
        "ShowTabView": False,
        "PreviewPaneVisibility": False,
    }
    icvp = {
        "viewOptionsVersion": 1,
        "iconSize": float(ICON_SIZE),
        "textSize": 12.0,
        "labelOnBottom": True,
        "showIconPreview": True,
        "showItemInfo": False,
        "arrangeBy": "none",
        "gridSpacing": 100.0,
        "gridOffsetX": 0.0,
        "gridOffsetY": 0.0,
        # 0: the window's own background, light or dark with the appearance.
        "backgroundType": 0,
        "backgroundColorRed": 1.0,
        "backgroundColorGreen": 1.0,
        "backgroundColorBlue": 1.0,
        "scrollPositionX": 0.0,
        "scrollPositionY": 0.0,
    }

    def plist(value):
        return plistlib.dumps(value, fmt=plistlib.FMT_BINARY, sort_keys=True)

    def iloc(point):
        return struct.pack(">IIII", point[0], point[1], 0xFFFFFFFF, 0xFFFF0000)

    items = [
        (".", b"bwsp", b"blob", plist(bwsp)),
        (".", b"icvp", b"blob", plist(icvp)),
        (".", b"vSrn", b"long", 1),
        (".", b"vstl", b"type", b"icnv"),
        (app, b"Iloc", b"blob", iloc(APP_AT)),
        ("Applications", b"Iloc", b"blob", iloc(APPLICATIONS_AT)),
    ]
    # Finder looks records up in this order: name without case, then the structure code.
    items.sort(key=lambda r: (r[0].lower(), r[1]))
    return items


def ds_store(items):
    """The file's bytes: one leaf node holding every record."""
    leaf = struct.pack(">II", 0, len(items)) + b"".join(record(*item) for item in items)
    if len(leaf) > PAGE_SIZE:
        raise ValueError(f"the records take {len(leaf)} bytes, more than one {PAGE_SIZE}-byte node")

    buddy = Buddy()
    buddy.alloc(32)  # the file header, at offset 0
    root = buddy.alloc(2048)  # block 0: the allocator's bookkeeping
    dsdb = buddy.alloc(32)  # block 1: the B-tree's master block
    node = buddy.alloc(PAGE_SIZE)  # block 2: its one leaf
    blocks = [root, dsdb, node]

    # Root node, levels below it, records, nodes, page size.
    master = struct.pack(">IIIII", 2, 0, len(items), 1, PAGE_SIZE)

    bookkeeping = struct.pack(">II", len(blocks), 0)
    addresses = [offset | k for offset, k in blocks]
    addresses += [0] * (-len(addresses) % 256)
    bookkeeping += struct.pack(f">{len(addresses)}I", *addresses)
    bookkeeping += struct.pack(">I", 1) + bytes([4]) + b"DSDB" + struct.pack(">I", 1)
    for k in range(32):
        free = sorted(buddy.free[k])
        bookkeeping += struct.pack(f">I{len(free)}I", len(free), *free)
    if len(bookkeeping) > 1 << root[1]:
        raise ValueError("the bookkeeping block overflows")

    end = max(offset + (1 << k) for offset, k in blocks)
    data = bytearray(4 + end)
    data[0:4] = struct.pack(">I", 1)
    header = struct.pack(">4sIII", b"Bud1", root[0], 1 << root[1], root[0])
    header += bytes.fromhex("0000100c000000870000200b00000000")
    data[4 : 4 + len(header)] = header
    for (offset, _), body in zip(blocks, (bookkeeping, master, leaf)):
        data[4 + offset : 4 + offset + len(body)] = body
    return bytes(data)


def main(argv):
    if len(argv) != 3:
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    with open(argv[1], "wb") as out:
        out.write(ds_store(records(argv[2])))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
