#!/usr/bin/env python3
"""Makes the picture fixtures for jinxed/src/image/tests.rs (needs PIL).

Each picture comes with the pixels a decoder must give, as raw RGB bytes in
a .rgb file: exact for PNG and BMP (alpha laid over black), and PIL's own
decode for JPEG, which the tests compare with a tolerance.
"""
import os
import random
import struct
import zlib

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
rnd = random.Random(7)


def path(name):
    return os.path.join(HERE, name)


def picture(w, h, mode="RGB", noise=12):
    """Gradients, a few shapes and some noise."""
    im = Image.new("RGB", (w, h))
    px = im.load()
    for y in range(h):
        for x in range(w):
            r = x * 255 // max(1, w - 1)
            g = y * 255 // max(1, h - 1)
            b = 255 - (x + y) * 255 // max(1, w + h - 2)
            if (x - w // 3) ** 2 + (y - h // 2) ** 2 < (min(w, h) // 4) ** 2:
                r, g, b = 240, 200, 30
            if w // 2 < x < w * 3 // 4 and h // 4 < y < h * 3 // 4:
                r, g, b = 20, 60, 180
            n = rnd.randint(-noise, noise)
            px[x, y] = tuple(max(0, min(255, c + n)) for c in (r, g, b))
    return im if mode == "RGB" else im.convert(mode)


def over(c, a):
    return (c * a + 127) // 255


def expect(name, im):
    with open(path(name), "wb") as f:
        f.write(im.convert("RGB").tobytes())


def expect_alpha(name, im):
    rgba = im.convert("RGBA").tobytes()
    out = bytearray()
    for i in range(0, len(rgba), 4):
        r, g, b, a = rgba[i : i + 4]
        out += bytes((over(r, a), over(g, a), over(b, a)))
    with open(path(name), "wb") as f:
        f.write(out)


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    return a if pa <= pb and pa <= pc else b if pb <= pc else c


def filtered(rows, step):
    """Filters each row with the five filters in turn."""
    out = bytearray()
    prev = bytes(len(rows[0]))
    for y, row in enumerate(rows):
        f = y % 5
        out.append(f)
        for i, v in enumerate(row):
            a = row[i - step] if i >= step else 0
            b = prev[i]
            c = prev[i - step] if i >= step else 0
            pred = [0, a, b, (a + b) // 2, paeth(a, b, c)][f]
            out.append((v - pred) & 255)
        prev = row
    return bytes(out)


def raw_png(name, w, h, depth, color, rows, step, plte=b"", trns=b"", interlace=0, level=9):
    data = filtered(rows, step)
    ihdr = struct.pack(">IIBBBBB", w, h, depth, color, 0, 0, interlace)
    z = zlib.compress(data, level)
    body = chunk(b"IHDR", ihdr)
    if plte:
        body += chunk(b"PLTE", plte)
    if trns:
        body += chunk(b"tRNS", trns)
    # Split the data over several IDAT chunks.
    for i in range(0, len(z), 97):
        body += chunk(b"IDAT", z[i : i + 97])
    with open(path(name), "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + body + chunk(b"IEND", b""))


def pack(samples, depth):
    out, acc, n = bytearray(), 0, 0
    for s in samples:
        acc = acc << depth | s
        n += depth
        if n == 8:
            out.append(acc)
            acc, n = 0, 0
    if n:
        out.append(acc << (8 - n))
    return bytes(out)


def pngs():
    im = picture(40, 30)
    im.save(path("rgb.png"))
    expect("rgb.rgb", im)

    im = picture(33, 21, "RGBA")
    a = Image.new("L", im.size)
    a.putdata([(x * 9 + y * 5) % 256 for y in range(21) for x in range(33)])
    im.putalpha(a)
    im.save(path("rgba.png"))
    expect_alpha("rgba.rgb", im)

    im = picture(31, 17).quantize(24)
    alphas = bytes(rnd.choice([0, 80, 255]) for _ in range(24))
    im.save(path("palette.png"), transparency=alphas)
    im.info["transparency"] = alphas
    expect_alpha("palette.rgb", im)

    im = picture(25, 19, "L")
    im.save(path("grey8.png"))
    expect("grey8.rgb", im)

    im = picture(29, 13, "L").point(lambda v: 255 if v > 120 else 0).convert("1")
    im.save(path("grey1.png"))
    expect("grey1.rgb", im)

    im = picture(80, 64, noise=3)
    im.save(path("big.png"))
    expect("big.rgb", im)

    # 16-bit RGB, written by hand: PIL cannot. The low bytes are noise.
    im = picture(21, 11)
    rows = []
    for y in range(11):
        row = bytearray()
        for x in range(21):
            for c in im.getpixel((x, y)):
                row += bytes((c, rnd.randrange(256)))
        rows.append(bytes(row))
    raw_png("rgb16.png", 21, 11, 16, 2, rows, 6)
    expect("rgb16.rgb", im)

    # 2-bit grey in stored blocks.
    w, h = 23, 9
    vals = [[(x + y * 3) % 4 for x in range(w)] for y in range(h)]
    raw_png("grey2.png", w, h, 2, 0, [pack(r, 2) for r in vals], 1, level=0)
    with open(path("grey2.rgb"), "wb") as f:
        f.write(bytes(v * 85 for r in vals for v in r for _ in range(3)))

    # 4-bit palette with alpha on some entries.
    w, h = 19, 10
    plte = bytes(rnd.randrange(256) for _ in range(16 * 3))
    trns = bytes([0, 128, 255, 40])
    idx = [[(x * y + x) % 16 for x in range(w)] for y in range(h)]
    raw_png("palette4.png", w, h, 4, 3, [pack(r, 4) for r in idx], 1, plte, trns)
    out = bytearray()
    for r in idx:
        for i in r:
            a = trns[i] if i < len(trns) else 255
            out += bytes(over(c, a) for c in plte[i * 3 : i * 3 + 3])
    with open(path("palette4.rgb"), "wb") as f:
        f.write(out)

    im = picture(8, 8)
    raw_png("interlaced.png", 8, 8, 8, 2, [im.tobytes()[y * 24 : y * 24 + 24] for y in range(8)], 3, interlace=1)


def bmps():
    im = picture(13, 7)
    im.save(path("rgb24.bmp"))
    expect("rgb24.rgb", im)

    im = picture(11, 6, "RGBA")
    im.save(path("rgb32.bmp"))
    expect("rgb32.rgb", im)

    im = picture(15, 9).quantize(50)
    im.save(path("pal8.bmp"))
    expect("pal8.rgb", im)

    # 24-bit top down (negative height), by hand.
    im = picture(10, 5)
    stride = (10 * 3 + 3) // 4 * 4
    pixels = b""
    for y in range(5):
        row = b"".join(bytes((b, g, r)) for r, g, b in (im.getpixel((x, y)) for x in range(10)))
        pixels += row + bytes(stride - len(row))
    head = struct.pack("<IiiHHIIiiII", 40, 10, -5, 1, 24, 0, len(pixels), 2835, 2835, 0, 0)
    with open(path("topdown.bmp"), "wb") as f:
        f.write(b"BM" + struct.pack("<IHHI", 14 + 40 + len(pixels), 0, 0, 54) + head + pixels)
    expect("topdown.rgb", im)

    # 32-bit BI_BITFIELDS with a V5 header, alpha in the top byte.
    im = picture(9, 4)
    pixels = b""
    for y in reversed(range(4)):
        for x in range(9):
            r, g, b = im.getpixel((x, y))
            pixels += bytes((b, g, r, 200))
    head = struct.pack("<IiiHHIIiiII", 124, 9, 4, 1, 32, 3, len(pixels), 2835, 2835, 0, 0)
    head += struct.pack("<IIII", 0xFF0000, 0xFF00, 0xFF, 0xFF000000) + bytes(124 - 56)
    with open(path("fields.bmp"), "wb") as f:
        f.write(b"BM" + struct.pack("<IHHI", 14 + 124 + len(pixels), 0, 0, 14 + 124) + head + pixels)
    expect("fields.rgb", im)


def jpegs():
    def save(name, im, **kw):
        im.save(path(name + ".jpg"), quality=90, **kw)
        expect(name + ".rgb", Image.open(path(name + ".jpg")))

    im = picture(45, 29, noise=4)
    save("j420", im, subsampling=2)
    save("j422", im, subsampling=1)
    save("j444", im, subsampling=0)
    save("jgrey", im.convert("L"))
    save("jrestart", im, subsampling=2, restart_marker_blocks=2)
    save("jprog", im, progressive=True)


pngs()
bmps()
jpegs()
