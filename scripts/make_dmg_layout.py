#!/usr/bin/env python3
"""Write the Finder icon view for the disk image root before imaging it.

The file uses a single B-tree leaf in the documented Bud1 container:
https://metacpan.org/pod/DSStoreFormat
"""

import ctypes
import datetime
import plistlib
import struct
import sys
from pathlib import Path


def record(name, key, kind, value):
    encoded = name.encode("utf-16-be")
    if kind == b"blob":
        value = struct.pack(">I", len(value)) + value
    return struct.pack(">I", len(encoded) // 2) + encoded + key + kind + value


def plist_record(key, values):
    return record(".", key, b"blob", plistlib.dumps(values, fmt=plistlib.FMT_BINARY))


def icon_location(name, x, y):
    data = struct.pack(">II8s", x, y, bytes.fromhex("ffffffffffff0000"))
    return record(name, b"Iloc", b"blob", data)


def make_layout(background_alias=None, bookmark=None):
    icon_view = {
        "viewOptionsVersion": 1,
        "backgroundType": 0,
        "backgroundColorRed": 1.0,
        "backgroundColorGreen": 1.0,
        "backgroundColorBlue": 1.0,
        "arrangeBy": "none",
        "gridOffsetX": 0.0,
        "gridOffsetY": 0.0,
        "gridSpacing": 100.0,
        "iconSize": 96.0,
        "textSize": 12.0,
        "showIconPreview": True,
        "showItemInfo": False,
        "labelOnBottom": True,
        "scrollPositionX": 0.0,
        "scrollPositionY": 0.0,
    }
    if background_alias is not None:
        icon_view.update(backgroundType=2, backgroundImageAlias=background_alias)

    records = [
        plist_record(b"bwsp", {
            "WindowBounds": "{{240, 180}, {640, 400}}",
            "ShowToolbar": False,
            "ShowStatusBar": False,
            "ShowPathbar": False,
            "ShowSidebar": False,
            "ContainerShowSidebar": False,
            "PreviewPaneVisibility": False,
            "ShowTabView": False,
        }),
        record(".", b"icvl", b"type", b"icnv"),
        plist_record(b"icvp", icon_view),
        record(".", b"vSrn", b"long", struct.pack(">I", 1)),
        record(".", b"vstl", b"type", b"icnv"),
        icon_location("Applications", 480, 192),
        icon_location("VeloCommand.app", 160, 192),
    ]

    if bookmark:
        # Finder stores the first 1500 bytes in pBBk and continuation bytes in pBB0.
        records.append(record(".", b"pBBk", b"blob", bookmark[:1500]))
        if len(bookmark) > 1500:
            records.append(record(".", b"pBB0", b"blob", bookmark[1500:]))
    records.sort(key=lambda value: (
        value[4:4 + 2 * read_u32(value, 0)].decode("utf-16-be").casefold(),
        value[4 + 2 * read_u32(value, 0):8 + 2 * read_u32(value, 0)],
    ))

    directory_offset = 2048
    database_offset = 32
    leaf_offset = 4096
    page_size = 4096
    header = struct.pack(">I4sIII16x", 1, b"Bud1", directory_offset, 2048, directory_offset)
    addresses = (directory_offset | 11, database_offset | 5, leaf_offset | 12)
    directory = struct.pack(">II3I", len(addresses), 0, *addresses)
    directory += bytes(253 * 4)
    directory += struct.pack(">IB4sI", 1, 4, b"DSDB", 1)

    # Offsets start after the first four bytes. The header and database occupy
    # the two 32-byte blocks; directory and leaf take the blocks at 2048 and 4096.
    for power in range(32):
        if 6 <= power <= 30 and power not in (11, 12):
            directory += struct.pack(">II", 1, 1 << power)
        else:
            directory += struct.pack(">I", 0)

    database = struct.pack(">5I", 2, 0, len(records), 1, page_size)
    leaf = struct.pack(">II", 0, len(records)) + b"".join(records)
    if len(leaf) > page_size:
        raise ValueError("Finder records exceed the allocated leaf")

    image = bytearray(4 + leaf_offset + page_size)
    image[:len(header)] = header
    for offset, contents in ((directory_offset, directory), (database_offset, database), (leaf_offset, leaf)):
        start = offset + 4
        image[start:start + len(contents)] = contents
    return image


def read_u16(data, offset):
    return struct.unpack_from(">H", data, offset)[0]


def read_u32(data, offset):
    return struct.unpack_from(">I", data, offset)[0]


class HybridVolume:
    """Read the HFS+ catalog of an uncompressed hdiutil makehybrid image."""

    def __init__(self, data):
        self.data = data
        self.partition = self.find_hfs_partition()
        header = self.partition + 1024
        if data[header:header + 2] != b"H+":
            raise ValueError("Expected an HFS+ volume")
        self.created = read_u32(data, header + 16)
        self.block_size = read_u32(data, header + 40)
        self.entries = self.read_catalog(data[header + 272:header + 352])

    def find_hfs_partition(self):
        # hdiutil's hybrid image contains the 512-byte Apple Partition Map.
        if self.data[512:514] != b"PM":
            raise ValueError("Expected an Apple Partition Map")
        for index in range(1, read_u32(self.data, 516) + 1):
            entry = index * 512
            if self.data[entry + 48:entry + 80].rstrip(b"\0") == b"Apple_HFS":
                return read_u32(self.data, entry + 8) * 512
        raise ValueError("The disk image contains no Apple_HFS partition")

    def fork_regions(self, fork):
        remaining = struct.unpack_from(">Q", fork)[0]
        for start, blocks in struct.iter_unpack(">II", fork[16:80]):
            if not remaining:
                return
            length = min(remaining, blocks * self.block_size)
            if length:
                yield self.partition + start * self.block_size, length
                remaining -= length
        if remaining:
            raise ValueError("HFS+ fork requires more than its inline extents")

    def read_fork(self, fork):
        return b"".join(self.data[start:start + length] for start, length in self.fork_regions(fork))

    def read_catalog(self, fork):
        catalog = self.read_fork(fork)
        node_size = read_u16(catalog, 32)
        leaf = read_u32(catalog, 24)
        entries = {}
        while leaf:
            node = catalog[leaf * node_size:(leaf + 1) * node_size]
            for index in range(read_u16(node, 10)):
                offset = read_u16(node, node_size - 2 * (index + 1))
                parent = read_u32(node, offset + 2)
                name_length = 2 * read_u16(node, offset + 6)
                name = node[offset + 8:offset + 8 + name_length].decode("utf-16-be")
                record = node[offset + 2 + read_u16(node, offset):]
                if read_u16(record, 0) in (1, 2):
                    entries[parent, name] = record
            leaf = read_u32(node, 0)
        return entries

    def write_file(self, parent, name, contents):
        record = self.entries[parent, name]
        regions = list(self.fork_regions(record[88:168]))
        if sum(length for _, length in regions) != len(contents):
            raise ValueError("Finder layout no longer fits its reserved file")
        cursor = 0
        for start, length in regions:
            self.data[start:start + length] = contents[cursor:cursor + length]
            cursor += length


def make_background_alias(volume, volume_name, mount_path=None):
    # Finder resolves this alias by the final image's IDs and volume-relative path.
    filename = b"bg.png"
    folder_name = b".background"
    if mount_path is None:
        mount_path = f"/Volumes/{volume_name}"
    volume_name = volume_name.encode("utf-8")
    folder_id = read_u32(volume.entries[2, folder_name.decode()], 8)
    target = volume.entries[folder_id, filename.decode()]
    file_id = read_u32(target, 8)
    created = read_u32(target, 12)
    # HFS+ volume createDate is a local wall-clock time, unlike catalog dates.
    mac_epoch = datetime.datetime(1904, 1, 1)
    local_creation = mac_epoch + datetime.timedelta(seconds=volume.created)
    utc_creation = local_creation.astimezone(datetime.timezone.utc).replace(tzinfo=None)
    volume_utc = int((utc_creation - mac_epoch).total_seconds())

    def unicode_name(value):
        text = value.decode("utf-8").encode("utf-16-be")
        return struct.pack(">H", len(text) // 2) + text

    body = struct.pack(
        ">H28pI2sHI64pII4s4sHHI2s10x", 0, volume_name, volume.created,
        b"H+", 5, folder_id, filename, file_id, created, target[52:56],
        target[48:52], 0xFFFF, 0xFFFF, 0x0D02, b"\0\0",
    )
    tags = [
        (0, folder_name),
        (1, struct.pack(">I", folder_id)),
        (2, volume_name + b":" + folder_name + b":\0" + filename),
        (16, struct.pack(">Q", volume_utc << 16)),
        (17, struct.pack(">Q", created << 16)),
        (14, unicode_name(filename)),
        (15, unicode_name(volume_name)),
        (18, b"/.background/bg.png"),
        (19, mount_path.encode("utf-8")),
        (-1, b""),
    ]
    for tag, value in tags:
        body += struct.pack(">hH", tag, len(value)) + value + bytes(len(value) % 2)
    return struct.pack(">4xHH", len(body) + 8, 2) + body


def make_bookmark(alias):
    """Convert the image-relative Carbon alias using CoreFoundation."""
    framework = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    pointer = ctypes.c_void_p
    functions = [
        ("CFDataCreate", pointer, [pointer, ctypes.c_char_p, ctypes.c_long]),
        ("CFURLCreateBookmarkDataFromAliasRecord", pointer, [pointer, pointer]),
        ("CFDataGetLength", ctypes.c_long, [pointer]),
        ("CFDataGetBytePtr", pointer, [pointer]),
        ("CFRelease", None, [pointer]),
    ]
    for name, result, args in functions:
        function = getattr(framework, name)
        function.restype = result
        function.argtypes = args
    data = framework.CFDataCreate(None, alias, len(alias))
    if not data:
        raise ValueError("Could not allocate the Finder alias")
    try:
        bookmark = framework.CFURLCreateBookmarkDataFromAliasRecord(None, data)
        if not bookmark:
            raise ValueError("CoreFoundation could not convert the Finder alias")
        try:
            return ctypes.string_at(framework.CFDataGetBytePtr(bookmark), framework.CFDataGetLength(bookmark))
        finally:
            framework.CFRelease(bookmark)
    finally:
        framework.CFRelease(data)


if __name__ == "__main__":
    path = Path(sys.argv[1])
    if len(sys.argv) == 2:
        path.write_bytes(make_layout())
    else:
        volume = HybridVolume(bytearray(path.read_bytes()))
        alias = make_background_alias(volume, sys.argv[2])
        volume.write_file(2, ".DS_Store", make_layout(alias, make_bookmark(alias)))
        path.write_bytes(volume.data)
