#!/usr/bin/env python3
"""Sparse disk images: only the 512-byte sectors that are not all zeros,
each as its LBA (u32, little endian) then its bytes, after the image's size
in sectors (u32).

  sparse.py pack IMAGE OUT          an image, kept sparse
  sparse.py unpack SPARSE IMAGE     back to a whole image
  sparse.py disk mbr|gpt PART OUT   a disk holding PART at sector 2048, with
                                    an MBR (type 0x0E, 0x07 for exFAT and NTFS) or a GPT
                                    (Microsoft basic data) partition table
  sparse.py logical PART IMAGE      a whole image of a disk holding PART in
                                    an MBR's logical partition, after a small
                                    empty one
"""
import struct
import sys
import uuid
import zlib

SECTOR = 512
START = 2048


def pack(data, out):
    n = (len(data) + SECTOR - 1) // SECTOR
    with open(out, "wb") as f:
        f.write(struct.pack("<I", n))
        for lba in range(n):
            s = data[lba * SECTOR:(lba + 1) * SECTOR].ljust(SECTOR, b"\0")
            if any(s):
                f.write(struct.pack("<I", lba) + s)


def unpack(path, out):
    raw = open(path, "rb").read()
    (n,) = struct.unpack_from("<I", raw)
    img = bytearray(n * SECTOR)
    at = 4
    while at < len(raw):
        (lba,) = struct.unpack_from("<I", raw, at)
        img[lba * SECTOR:(lba + 1) * SECTOR] = raw[at + 4:at + 4 + SECTOR]
        at += 4 + SECTOR
    open(out, "wb").write(img)


def mbr(part):
    count = len(part) // SECTOR
    disk = bytearray((START + count) * SECTOR)
    kind = 0x07 if part[3:11] in (b"EXFAT   ", b"NTFS    ") else 0x0E
    e = struct.pack("<B3sB3sII", 0, b"\0\0\0", kind, b"\0\0\0", START, count)
    disk[446:462] = e
    disk[510:512] = b"\x55\xaa"
    disk[START * SECTOR:] = part
    return disk


def gpt(part):
    count = len(part) // SECTOR
    total = START + count + 33
    disk = bytearray(total * SECTOR)
    # The protective MBR.
    disk[446:462] = struct.pack("<B3sB3sII", 0, b"\0\0\0", 0xEE, b"\0\0\0", 1, min(total - 1, 0xFFFFFFFF))
    disk[510:512] = b"\x55\xaa"
    basic = uuid.UUID("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7").bytes_le
    entry = basic + uuid.UUID(int=1).bytes_le + struct.pack("<QQQ", START, START + count - 1, 0) + "stick".encode("utf-16-le").ljust(72, b"\0")
    entries = entry.ljust(128 * 128, b"\0")
    header = bytearray(struct.pack(
        "<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, 1, total - 1, 34, total - 34,
        uuid.UUID(int=2).bytes_le, 2, 128, 128, zlib.crc32(entries)))
    struct.pack_into("<I", header, 16, zlib.crc32(header))
    disk[SECTOR:SECTOR + 92] = header
    disk[2 * SECTOR:2 * SECTOR + len(entries)] = entries
    disk[START * SECTOR:(START + count) * SECTOR] = part
    return disk


def table(*entries):
    s = b"".join(struct.pack("<B3sB3sII", 0, b"\0\0\0", kind, b"\0\0\0", start, n) for kind, start, n in entries)
    return bytes(446) + s.ljust(64, b"\0") + b"\x55\xaa"


def logical(part, out):
    count = len(part) // SECTOR
    with open(out, "wb") as f:
        f.truncate((3 * START + count) * SECTOR)
        # The extended partition from START on: a table for each logical one.
        for lba, s in [
            (0, table((0x05, START, 2 * START + count))),
            (START, table((0x83, 64, 64), (0x05, START, START + count))),
            (2 * START, table((0x07, START, count))),
        ]:
            f.seek(lba * SECTOR)
            f.write(s)
        for at in range(0, len(part), 65536):
            if any(part[at:at + 65536]):
                f.seek(3 * START * SECTOR + at)
                f.write(part[at:at + 65536])


def main():
    a = sys.argv[1:]
    if a[:1] == ["pack"]:
        pack(open(a[1], "rb").read(), a[2])
    elif a[:1] == ["unpack"]:
        unpack(a[1], a[2])
    elif a[:1] == ["disk"] and a[1] in ("mbr", "gpt"):
        part = open(a[2], "rb").read()
        pack(mbr(part) if a[1] == "mbr" else gpt(part), a[3])
    elif a[:1] == ["logical"]:
        logical(open(a[1], "rb").read(), a[2])
    else:
        sys.exit(__doc__)


main()
