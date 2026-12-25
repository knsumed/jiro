#!/usr/bin/env python3
"""make-jx.py ELF OUT.jx [--stack N]: a static x86_64 ELF (a Rust program
linked by jrt/link.ld) as an arcane program.

The ELF's loadable segments are laid out where they ask to be, from
jx::BASE: the image holds everything up to the end of the last bytes in
the file, the zeroed bytes after it (.bss) are only counted. Then the
32-byte .jx header (see jx/src/lib.rs): magic, entry, image size, zeroed
size, stack size, size of the code (whole pages, first). Anything that would need the loader to do more (dynamic
linking, relocations, thread-local data) is refused.
"""
import struct
import sys

BASE = 0x4000_0000
MAX_IMAGE = 8 << 20
MAX_STACK = 1 << 20
DEFAULT_STACK = 256 << 10
MAGIC = b"JX\x01\x00"

PT_LOAD, PT_DYNAMIC, PT_INTERP, PT_TLS = 1, 2, 3, 7
ET_EXEC = 2
EM_X86_64 = 62


class Bad(Exception):
    pass


def layout(elf):
    """(entry, image bytes, zeroed size, code size) of an ELF file's bytes."""
    if len(elf) < 64 or elf[:4] != b"\x7fELF":
        raise Bad("not an ELF file")
    if elf[4] != 2 or elf[5] != 1:
        raise Bad("not a 64-bit little-endian ELF")
    (e_type, e_machine, _, e_entry, e_phoff, _, _, _, e_phentsize, e_phnum) = struct.unpack_from(
        "<HHIQQQIHHH", elf, 16)
    if e_type != ET_EXEC:
        raise Bad("not a fixed-address executable (link with relocation-model=static, no PIE)")
    if e_machine != EM_X86_64:
        raise Bad("not x86_64")
    if e_phentsize != 56 or e_phoff + e_phnum * 56 > len(elf):
        raise Bad("bad program headers")
    loads = []
    for i in range(e_phnum):
        p_type, p_flags, p_offset, p_vaddr, _, p_filesz, p_memsz, _ = struct.unpack_from("<IIQQQQQQ", elf, e_phoff + i * 56)
        if p_type in (PT_DYNAMIC, PT_INTERP):
            raise Bad("dynamic linking is not supported")
        if p_type == PT_TLS:
            raise Bad("thread-local data is not supported")
        if p_type != PT_LOAD or p_memsz == 0:
            continue
        if p_filesz > p_memsz or p_offset + p_filesz > len(elf):
            raise Bad("bad segment")
        if p_vaddr < BASE:
            raise Bad("segment at 0x%x, below 0x%x" % (p_vaddr, BASE))
        if p_flags & 3 == 3:
            raise Bad("code that can be written (link with jrt/link.ld)")
        loads.append((p_vaddr, p_offset, p_filesz, p_memsz, p_flags & 1))
    if not loads:
        raise Bad("nothing to load")
    loads.sort()
    for (a, _, _, am, _), (b, _, _, _, _) in zip(loads, loads[1:]):
        if a + am > b:
            raise Bad("segments overlap")
    end = max(v + m for v, _, _, m, _ in loads)
    image_end = max((v + f for v, _, f, _, _ in loads if f > 0), default=BASE)
    if end - BASE > MAX_IMAGE:
        raise Bad("too big: %d bytes, at most %d" % (end - BASE, MAX_IMAGE))
    image = bytearray(image_end - BASE)
    for v, off, f, _, _ in loads:
        image[v - BASE:v - BASE + f] = elf[off:off + f]
    code = (max((v + f for v, _, f, _, x in loads if x), default=BASE) - BASE + 4095) // 4096 * 4096
    if any(v < BASE + code for v, _, _, _, x in loads if not x):
        raise Bad("data among the code (link with jrt/link.ld)")
    image.extend(bytes(max(0, code - len(image))))
    image_end = max(image_end, BASE + code)
    if not any(x and v <= e_entry < v + f for v, _, f, _, x in loads):
        raise Bad("entry 0x%x is outside the code" % e_entry)
    return e_entry - BASE, bytes(image), max(0, end - image_end), code


def header(entry, image_size, zero_size, stack, code):
    return MAGIC + struct.pack("<IIIII", entry, image_size, zero_size, stack, code) + bytes(8)


def main(argv):
    args = list(argv)
    stack = DEFAULT_STACK
    if "--stack" in args:
        i = args.index("--stack")
        try:
            stack = int(args[i + 1], 0)
        except (IndexError, ValueError):
            args = []
        else:
            del args[i:i + 2]
    if len(args) != 2:
        print("usage: make-jx.py ELF OUT.jx [--stack N]", file=sys.stderr)
        return 2
    if not 4096 <= stack <= MAX_STACK:
        print("make-jx: the stack must be 4 KiB to 1 MiB", file=sys.stderr)
        return 2
    stack = (stack + 4095) // 4096 * 4096
    try:
        with open(args[0], "rb") as f:
            entry, image, zero, code = layout(f.read())
    except (OSError, Bad) as e:
        print("make-jx: %s: %s" % (args[0], e), file=sys.stderr)
        return 1
    with open(args[1], "wb") as f:
        f.write(header(entry, len(image), zero, stack, code) + image)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
