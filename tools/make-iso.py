#!/usr/bin/env python3
"""Builds build/arcane.iso, with nothing but Python.

The ISO holds an EFI system image (FAT16, 32 MiB or more) with EFI/BOOT/BOOTX64.EFI,
ARCANE/JINXED.BIN and ARCANE/DISK.IMG. Four ways lead to it:
  - El Torito: a CD, or Ventoy, gives the firmware the image as a volume;
  - ISO 9660: the same three files are in the CD's own tree (their extents
    point into the image, so nothing is stored twice), for firmware or
    Ventoy drivers that read ISO 9660;
  - the MBR: one partition of type 0xEF over the image, so the file written
    to a USB stick boots too;
  - on a BIOS, from a CD or a stick, boot/iso.asm and boot/mbr.asm, which are
    told where the files lie.

    tools/make-iso.py OUT.iso BOOTX64.EFI JINXED.BIN DISK.IMG ISO.BIN MBR.BIN
"""
import struct
import sys

SECTOR = 512
CD = 2048
CLUSTER = 4                    # sectors: 2 KiB, one CD sector
RESERVED = 4
ROOT_ENTRIES = 512


def short(name):
    """An 8.3 name as the 11 bytes of a FAT entry."""
    base, _, ext = name.partition(".")
    assert 0 < len(base) <= 8 and len(ext) <= 3 and name == name.upper(), name
    return (base.ljust(8) + ext.ljust(3)).encode()


def entry(name11, attr, cluster, size):
    # 2026-12-16 00:00 for every date.
    date = ((2026 - 1980) << 9) | (12 << 5) | 16
    return struct.pack("<11sBBBHHHHHHHI", name11, attr, 0, 0, 0, date, date, 0, 0, date, cluster, size)


class Fat:
    def __init__(self, sizes):
        """An empty image, with room for files of `sizes`, 3 folders, and
        1 MiB more for what arcane writes there (its hardware report)."""
        need = 3 + (1 << 20) // (CLUSTER * SECTOR) + sum(max(1, -(-n // (CLUSTER * SECTOR))) for n in sizes)
        if need > 65524:
            sys.exit("make-iso: the files are too big for FAT16")
        # Sectors per FAT (64: 16384 entries), even: the clusters start at a
        # CD sector.
        self.fat_size = max(64, -(-(need + 2) // 512) * 2)
        self.data = RESERVED + 2 * self.fat_size + ROOT_ENTRIES * 32 // SECTOR
        # 32 MiB less 2 KiB: what 16-bit counts can say, here and in the CD's
        # boot catalog.
        self.sectors = max(65532, self.data + need * CLUSTER)
        self.img = bytearray(self.sectors * SECTOR)
        self.fat = [0] * (self.fat_size * SECTOR // 2)
        self.fat[0], self.fat[1] = 0xFFF8, 0xFFFF
        self.next = 2
        self.root = []
        self.placed = {}               # path -> (cluster, size)

    def clusters(self, data):
        n = max(1, -(-len(data) // (CLUSTER * SECTOR)))
        first = self.next
        for c in range(first, first + n):
            self.fat[c] = c + 1 if c < first + n - 1 else 0xFFFF
        self.next += n
        at = (self.data + (first - 2) * CLUSTER) * SECTOR
        self.img[at:at + len(data)] = data
        return first

    def add(self, path, data):
        """path like "EFI/BOOT/BOOTX64.EFI"; folders are made as needed."""
        parts = path.split("/")
        self.tree = getattr(self, "tree", {})
        node = self.tree
        for p in parts[:-1]:
            node = node.setdefault(p, {})
        node[parts[-1]] = data

    def write_folder(self, node, parent, cluster=None):
        entries = []
        if cluster is not None:
            entries.append(entry(b".          ", 0x10, cluster, 0))
            entries.append(entry(b"..         ", 0x10, parent, 0))
        for name, v in sorted(node.items()):
            if isinstance(v, dict):
                c = self.next
                # A folder takes one cluster (64 entries): more than enough.
                self.fat[c] = 0xFFFF
                self.next += 1
                self.write_folder(v, cluster or 0, c)
                entries.append(entry(short(name), 0x10, c, 0))
            else:
                c = self.clusters(v)
                self.placed[id(v)] = (c, len(v))
                entries.append(entry(short(name), 0x20, c, len(v)))
        blob = b"".join(entries)
        if cluster is None:
            at = (RESERVED + 2 * self.fat_size) * SECTOR
            assert len(blob) <= ROOT_ENTRIES * 32
        else:
            at = (self.data + (cluster - 2) * CLUSTER) * SECTOR
            assert len(blob) <= CLUSTER * SECTOR
        self.img[at:at + len(blob)] = blob

    def build(self):
        self.write_folder(self.tree, 0)
        boot = bytearray(SECTOR)
        boot[0:3] = b"\xEB\x3C\x90"
        boot[3:62] = struct.pack(
            "<8sHBHBHHBHHHII B B B I 11s 8s",
            b"ARCANE  ", SECTOR, CLUSTER, RESERVED, 2, ROOT_ENTRIES, self.sectors if self.sectors < 65536 else 0, 0xF8,
            self.fat_size, 32, 64, 0, self.sectors if self.sectors >= 65536 else 0, 0x80, 0, 0x29, 0x4A49524F, b"ARCANE     ", b"FAT16   ")
        boot[510:512] = b"\x55\xAA"
        self.img[0:SECTOR] = boot
        fat = struct.pack("<%dH" % len(self.fat), *self.fat)
        for k in range(2):
            at = (RESERVED + k * self.fat_size) * SECTOR
            self.img[at:at + len(fat)] = fat
        return bytes(self.img)


def read_fat(img, path):
    """Reads a file back from the image, the way a firmware would."""
    fat_size = struct.unpack_from("<H", img, 22)[0]
    first = RESERVED + 2 * fat_size + ROOT_ENTRIES * 32 // SECTOR

    def chain(c):
        fat = struct.unpack_from("<%dH" % (fat_size * SECTOR // 2), img, RESERVED * SECTOR)
        while c < 0xFFF8:
            yield c
            c = fat[c]

    def entries(blob):
        for i in range(0, len(blob), 32):
            e = blob[i:i + 32]
            if e[0] == 0:
                return
            yield e[0:11], e[11], struct.unpack_from("<H", e, 26)[0], struct.unpack_from("<I", e, 28)[0]

    def cluster_bytes(c):
        at = (first + (c - 2) * CLUSTER) * SECTOR
        return img[at:at + CLUSTER * SECTOR]

    blob = img[(RESERVED + 2 * fat_size) * SECTOR:first * SECTOR]
    parts = path.split("/")
    for i, p in enumerate(parts):
        found = [e for e in entries(blob) if e[0] == short(p)]
        if not found:
            return None
        _, attr, c, size = found[0]
        data = b"".join(cluster_bytes(x) for x in chain(c))
        if i == len(parts) - 1:
            return data[:size] if not attr & 0x10 else None
        blob = data
    return None


# --- ISO 9660 ---------------------------------------------------------------

def both16(v):
    return struct.pack("<H", v) + struct.pack(">H", v)


def both32(v):
    return struct.pack("<I", v) + struct.pack(">I", v)


DATE7 = bytes([126, 12, 16, 0, 0, 0, 0])      # 2026-12-16, UTC
DATE17 = b"2026121600000000\x00"


def record(name, lba, size, folder):
    n = len(name)
    r = struct.pack("<BB", 0, 0) + both32(lba) + both32(size) + DATE7 + bytes([2 if folder else 0, 0, 0]) + both16(1) + bytes([n]) + name
    if len(r) % 2:
        r += b"\x00"
    return bytes([len(r)]) + r[1:]


def iso(out, efi, jinxed, disk, bios, sector):
    fat = Fat([len(efi), len(jinxed), len(disk)])
    fat.add("EFI/BOOT/BOOTX64.EFI", efi)
    fat.add("ARCANE/JINXED.BIN", jinxed)
    fat.add("ARCANE/DISK.IMG", disk)
    image = fat.build()
    for path, data in [("EFI/BOOT/BOOTX64.EFI", efi), ("ARCANE/JINXED.BIN", jinxed), ("ARCANE/DISK.IMG", disk)]:
        if read_fat(image, path) != data:
            sys.exit("make-iso: %s reads back wrong from the EFI image" % path)

    # Sectors: 16 PVD, 17 El Torito, 18 end, 19-20 path tables, 21 root,
    # 22 EFI, 23 EFI/BOOT, 24 ARCANE, 25 boot catalog, 26-28 for a BIOS (also in
    # boot/mbr.asm), 29.. the EFI image.
    PVD, BR, TERM, PATH_L, PATH_M, ROOT, D_EFI, D_BOOT, D_ARCANE, CAT, BIOS = range(16, 27)
    IMG = BIOS + 3
    assert len(bios) == 3 * CD and len(sector) == 440
    img_sectors = len(image) // CD
    total = IMG + img_sectors

    def in_image(data):
        c, size = fat.placed[id(data)]
        return IMG + (fat.data * SECTOR) // CD + (c - 2), size

    folders = {
        ROOT: [record(b"\x00", ROOT, CD, True), record(b"\x01", ROOT, CD, True),
               record(b"BOOT.CAT;1", CAT, CD, False), record(b"EFI", D_EFI, CD, True),
               record(b"EFI.IMG;1", IMG, len(image), False), record(b"ARCANE", D_ARCANE, CD, True)],
        D_EFI: [record(b"\x00", D_EFI, CD, True), record(b"\x01", ROOT, CD, True),
                record(b"BOOT", D_BOOT, CD, True)],
        D_BOOT: [record(b"\x00", D_BOOT, CD, True), record(b"\x01", D_EFI, CD, True),
                 record(b"BOOTX64.EFI;1", *in_image(efi), False)],
        D_ARCANE: [record(b"\x00", D_ARCANE, CD, True), record(b"\x01", ROOT, CD, True),
                 record(b"DISK.IMG;1", *in_image(disk), False), record(b"JINXED.BIN;1", *in_image(jinxed), False)],
    }

    def path_table(big):
        f = ">" if big else "<"
        rows = [(b"\x00", ROOT, 1), (b"EFI", D_EFI, 1), (b"ARCANE", D_ARCANE, 1), (b"BOOT", D_BOOT, 2)]
        t = b""
        for name, lba, parent in rows:
            t += bytes([len(name), 0]) + struct.pack(f + "IH", lba, parent) + name + (b"\x00" if len(name) % 2 else b"")
        return t

    pt = path_table(False)
    out_b = bytearray(total * CD)

    # The MBR: one partition, type 0xEF, over the EFI image.
    mbr = bytearray(SECTOR)
    mbr[0:440] = sector
    first = IMG * CD // SECTOR
    mbr[446:462] = struct.pack("<B3sB3sII", 0x80, b"\xFE\xFF\xFF", 0xEF, b"\xFE\xFF\xFF", first, len(image) // SECTOR)
    mbr[510:512] = b"\x55\xAA"
    out_b[0:SECTOR] = mbr

    pvd = bytearray(CD)
    pvd[0:7] = b"\x01CD001\x01"
    pvd[8:40] = b"ARCANE".ljust(32)
    pvd[40:72] = b"ARCANE".ljust(32)
    pvd[80:88] = both32(total)
    pvd[120:124] = both16(1)
    pvd[124:128] = both16(1)
    pvd[128:132] = both16(CD)
    pvd[132:140] = both32(len(pt))
    pvd[140:144] = struct.pack("<I", PATH_L)
    pvd[148:152] = struct.pack(">I", PATH_M)
    pvd[156:190] = record(b"\x00", ROOT, CD, True)
    for at, n in [(190, 128), (318, 128), (446, 128), (574, 128), (702, 37), (739, 37), (776, 37)]:
        pvd[at:at + n] = b" " * n
    pvd[574:574 + 7] = b"ARCANE.ISO"[:7]
    for at in (813, 830):
        pvd[at:at + 17] = DATE17
    for at in (847, 864):
        pvd[at:at + 17] = b"0000000000000000\x00"
    pvd[881] = 1
    out_b[PVD * CD:(PVD + 1) * CD] = pvd

    br = bytearray(CD)
    br[0:7] = b"\x00CD001\x01"
    br[7:39] = b"EL TORITO SPECIFICATION".ljust(32, b"\x00")
    br[71:75] = struct.pack("<I", CAT)
    out_b[BR * CD:(BR + 1) * CD] = br
    out_b[TERM * CD:TERM * CD + 7] = b"\xFFCD001\x01"

    out_b[PATH_L * CD:PATH_L * CD + len(pt)] = pt
    ptm = path_table(True)
    out_b[PATH_M * CD:PATH_M * CD + len(ptm)] = ptm
    for lba, recs in folders.items():
        blob = b"".join(recs)
        assert len(blob) <= CD
        out_b[lba * CD:lba * CD + len(blob)] = blob

    # What starts on a BIOS, with the places of the files 1 KiB less 16 in.
    bios = bytearray(bios)
    bios[0x3F0:0x400] = struct.pack("<IIII", *in_image(jinxed), *in_image(disk))
    out_b[BIOS * CD:(BIOS + 3) * CD] = bios

    # El Torito catalog: for a BIOS as its default entry, and in a section of
    # its own the EFI image (no emulation, both). Its count of sectors is 16
    # bits: 1 says "to the end of the CD" (UEFI specification, 13.3.2.1).
    val = bytearray(32)
    val[0], val[1] = 1, 0
    val[4:28] = b"ARCANE".ljust(24, b"\x00")
    val[30:32] = b"\x55\xAA"
    s = sum(struct.unpack("<16H", bytes(val))) & 0xFFFF
    val[28:30] = struct.pack("<H", (-s) & 0xFFFF)
    assert sum(struct.unpack("<16H", bytes(val))) & 0xFFFF == 0
    default = struct.pack("<BBHBBHI20x", 0x88, 0, 0, 0, 0, len(bios) // SECTOR, BIOS)
    section = struct.pack("<BBH28x", 0x91, 0xEF, 1)
    uefi = struct.pack("<BBHBBHI20x", 0x88, 0, 0, 0, 0, len(image) // SECTOR if len(image) // SECTOR < 65536 else 1, IMG)
    out_b[CAT * CD:CAT * CD + 128] = bytes(val) + default + section + uefi
    out_b[IMG * CD:IMG * CD + len(image)] = image

    # Read the ISO 9660 tree back.
    for folder, name, data in [(D_BOOT, b"BOOTX64.EFI;1", efi), (D_ARCANE, b"JINXED.BIN;1", jinxed), (D_ARCANE, b"DISK.IMG;1", disk)]:
        blob = out_b[folder * CD:(folder + 1) * CD]
        i = 0
        found = None
        while i < CD and blob[i]:
            n = blob[i]
            if blob[i + 33:i + 33 + blob[i + 32]] == name:
                lba, size = struct.unpack_from("<I", blob, i + 2)[0], struct.unpack_from("<I", blob, i + 10)[0]
                found = bytes(out_b[lba * CD:lba * CD + size])
            i += n
        if found != data:
            sys.exit("make-iso: %s reads back wrong from the ISO tree" % name.decode())

    with open(out, "wb") as f:
        f.write(out_b)


if __name__ == "__main__":
    if len(sys.argv) != 7:
        sys.exit(__doc__)
    files = []
    for p in sys.argv[2:]:
        with open(p, "rb") as f:
            files.append(f.read())
    iso(sys.argv[1], *files)
