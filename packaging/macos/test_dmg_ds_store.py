"""Tests of the disk image's .DS_Store: python3 -m unittest discover -s packaging/macos"""

import plistlib
import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import dmg_ds_store  # noqa: E402


def parse(data):
    """Reads a .DS_Store the way the format describes it: (records, allocated, free blocks)."""

    def at(offset, fmt):
        return struct.unpack_from(fmt, data, 4 + offset)

    assert struct.unpack_from(">I", data, 0)[0] == 1
    magic, root, root_size, root_again = struct.unpack_from(">4sIII", data, 4)
    assert magic == b"Bud1" and root == root_again, "header"
    count, _ = at(root, ">II")
    padded = count + (-count % 256)
    addresses = list(at(root + 8, f">{padded}I"))[:count]
    pos = root + 8 + 4 * padded
    (toc_count,) = at(pos, ">I")
    pos += 4
    toc = {}
    for _ in range(toc_count):
        (length,) = at(pos, ">B")
        name = data[4 + pos + 1 : 4 + pos + 1 + length]
        (block,) = at(pos + 1 + length, ">I")
        toc[name] = block
        pos += 1 + length + 4
    free = []
    for k in range(32):
        (n,) = at(pos, ">I")
        free += [(offset, k) for offset in at(pos + 4, f">{n}I")]
        pos += 4 + 4 * n

    def block(number):
        address = addresses[number]
        return address & ~0x1F, address & 0x1F

    master, _ = block(toc[b"DSDB"])
    top, levels, record_count, node_count, page = at(master, ">IIIII")

    def read_records(number, out):
        offset, _ = block(number)
        rightmost, n = at(offset, ">II")
        pos = offset + 8
        for _ in range(n):
            if rightmost:
                (child,) = at(pos, ">I")
                read_records(child, out)
                pos += 4
            (length,) = at(pos, ">I")
            name = data[4 + pos + 4 : 4 + pos + 4 + 2 * length].decode("utf-16-be")
            pos += 4 + 2 * length
            code, kind = at(pos, ">4s4s")
            pos += 8
            if kind in (b"blob", b"ustr"):
                (size,) = at(pos, ">I")
                size *= 2 if kind == b"ustr" else 1
                value = data[4 + pos + 4 : 4 + pos + 4 + size]
                pos += 4 + size
            elif kind in (b"long", b"shor"):
                (value,) = at(pos, ">I")
                pos += 4
            elif kind == b"bool":
                value = data[4 + pos] != 0
                pos += 1
            elif kind in (b"type", b"comp", b"dutc"):
                size = 4 if kind == b"type" else 8
                value = data[4 + pos : 4 + pos + size]
                pos += size
            else:
                raise AssertionError(f"unknown type {kind!r}")
            out.append((name, code, kind, value))
        if rightmost:
            read_records(rightmost, out)

    found = []
    read_records(top, found)
    assert len(found) == record_count, "record count"
    allocated = [block(n) for n in range(count) if addresses[n]] + [(0, 5)]
    return found, allocated, free, (levels, node_count, page)


class DsStore(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.data = dmg_ds_store.ds_store(dmg_ds_store.records("Toolcrab.app"))
        cls.records, cls.allocated, cls.free, cls.tree = parse(cls.data)

    def values(self, name, code):
        return [value for n, c, _, value in self.records if (n, c) == (name, code)]

    def test_the_same_input_gives_the_same_bytes(self):
        self.assertEqual(dmg_ds_store.ds_store(dmg_ds_store.records("Toolcrab.app")), self.data)

    def test_records_are_in_finder_order(self):
        keys = [(name.lower(), code) for name, code, _, _ in self.records]
        self.assertEqual(keys, sorted(keys))
        self.assertEqual(
            [(name, code) for name, code, _, _ in self.records],
            [(".", b"bwsp"), (".", b"icvp"), (".", b"vSrn"), (".", b"vstl"),
             ("Applications", b"Iloc"), ("Toolcrab.app", b"Iloc")],
        )

    def test_one_leaf_of_one_page(self):
        self.assertEqual(self.tree, (0, 1, 0x1000))

    def test_blocks_are_aligned_and_never_overlap(self):
        blocks = sorted(self.allocated + self.free)
        for offset, k in blocks:
            self.assertEqual(offset % (1 << k), 0, (offset, k))
        # Allocated and free blocks tile the allocator's whole space with no gap.
        position = 0
        for offset, k in blocks:
            self.assertEqual(offset, position, (offset, k))
            position += 1 << k
        self.assertEqual(position, 1 << 31)

    def test_the_file_holds_every_allocated_block(self):
        end = max(offset + (1 << k) for offset, k in self.allocated)
        self.assertEqual(len(self.data), 4 + end)

    def test_icon_positions_sit_inside_the_window(self):
        _, _, width, height = dmg_ds_store.WINDOW
        for name in ("Toolcrab.app", "Applications"):
            (value,) = self.values(name, b"Iloc")
            x, y, a, b = struct.unpack(">IIII", value)
            self.assertEqual((a, b), (0xFFFFFFFF, 0xFFFF0000))
            half = dmg_ds_store.ICON_SIZE // 2
            self.assertTrue(half <= x <= width - half, name)
            self.assertTrue(half <= y <= height - half - 40, name)  # room for the label
        app = struct.unpack(">II", self.values("Toolcrab.app", b"Iloc")[0][:8])
        applications = struct.unpack(">II", self.values("Applications", b"Iloc")[0][:8])
        self.assertLess(app[0], applications[0], "the app on the left")
        self.assertEqual(app[1], applications[1], "on one row")
        self.assertEqual(app[0] + applications[0], dmg_ds_store.WINDOW[2], "centred")

    def test_window_and_view_options(self):
        bwsp = plistlib.loads(self.values(".", b"bwsp")[0])
        self.assertEqual(bwsp["WindowBounds"], "{{200, 120}, {560, 340}}")
        for key in ("ShowToolbar", "ShowSidebar", "ShowStatusBar", "ShowPathbar", "ShowTabView"):
            self.assertIs(bwsp[key], False, key)
        icvp = plistlib.loads(self.values(".", b"icvp")[0])
        self.assertEqual(icvp["iconSize"], 128.0)
        self.assertEqual(icvp["arrangeBy"], "none")
        self.assertEqual(icvp["backgroundType"], 0, "follows light and dark")
        self.assertEqual(self.values(".", b"vstl"), [b"icnv"])

    def test_a_name_outside_the_basic_plane_counts_utf16_units(self):
        name = "Tool\U0001F980.app"
        records, _, _, _ = parse(dmg_ds_store.ds_store(dmg_ds_store.records(name)))
        self.assertIn(name, [n for n, _, _, _ in records])

    def test_records_larger_than_a_node_fail(self):
        with self.assertRaises(ValueError):
            dmg_ds_store.ds_store(dmg_ds_store.records("x" * 3000 + ".app"))

    def test_the_command_line_writes_the_file(self):
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / ".DS_Store"
            self.assertEqual(dmg_ds_store.main(["dmg_ds_store.py", str(out), "Toolcrab.app"]), 0)
            self.assertEqual(out.read_bytes(), self.data)
            self.assertEqual(dmg_ds_store.main(["dmg_ds_store.py", str(out)]), 2)


if __name__ == "__main__":
    unittest.main()
