#!/usr/bin/env python3
"""Checks tools/make-jx.py on small hand-made ELF files; prints PASS or
FAIL lines like tools/test-boot.sh and exits 1 on a failure."""
import importlib.util
import os
import struct
import sys

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("make_jx", os.path.join(here, "make-jx.py"))
mj = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mj)
BASE = mj.BASE
ok = True


def elf(segments, entry=BASE, e_type=2, machine=62):
    """segments: (type, vaddr, data, memsz)"""
    phoff = 64
    data_at = phoff + 56 * len(segments)
    ph, body = b"", b""
    for t, vaddr, data, memsz in segments:
        ph += struct.pack("<IIQQQQQQ", t, 7, data_at + len(body), vaddr, vaddr, len(data), memsz, 0x1000)
        body += data
    head = b"\x7fELF" + bytes([2, 1, 1]) + bytes(9)
    head += struct.pack("<HHIQQQIHHHHHH", e_type, machine, 1, entry, phoff, 0, 0, 64, 56, len(segments), 64, 0, 0)
    return head + ph + body


def check(name, got, want):
    global ok
    if got == want:
        print("PASS [make-jx] " + name)
    else:
        print("FAIL [make-jx] %s: got %r, expected %r" % (name, got, want))
        ok = False


def refused(name, e, why):
    try:
        mj.layout(e)
    except mj.Bad as err:
        check(name, why in str(err), True)
        return
    check(name, "accepted", "refused")


# Code, a gap, data, then .bss: the gap is zeros, .bss only counted.
e = elf([(1, BASE, b"\xcc" * 10, 10), (1, BASE + 0x20, b"DATA", 4), (1, BASE + 0x30, b"", 0x100)], entry=BASE + 2)
entry, image, zero = mj.layout(e)
check("entry", entry, 2)
check("image", image, b"\xcc" * 10 + bytes(22) + b"DATA")
check("zeroed after", zero, 0x30 + 0x100 - 0x24)
# Segments out of order are laid out by address; zeroed bytes between.
entry, image, zero = mj.layout(elf([(1, BASE + 16, b"B", 8), (1, BASE, b"A", 1)]))
check("order", (image, zero), (b"A" + bytes(15) + b"B", 7))
check("header", mj.header(2, 36, 300, 65536),
      b"JX\x01\x00" + struct.pack("<IIII", 2, 36, 300, 65536) + bytes(12))
refused("not ELF", b"hello" * 20, "not an ELF")
refused("PIE", elf([(1, BASE, b"x", 1)], e_type=3), "fixed-address")
refused("dynamic", elf([(1, BASE, b"x", 1), (2, BASE, b"", 0)]), "dynamic")
refused("TLS", elf([(1, BASE, b"x", 1), (7, BASE, b"", 8)]), "thread-local")
refused("below BASE", elf([(1, BASE - 4096, b"x", 1)], entry=BASE - 4096), "below")
refused("overlap", elf([(1, BASE, b"xxxx", 16), (1, BASE + 8, b"y", 1)]), "overlap")
refused("entry outside", elf([(1, BASE, b"x", 1)], entry=BASE + 8), "entry")
refused("too big", elf([(1, BASE, b"x", 9 << 20)]), "too big")
sys.exit(0 if ok else 1)
