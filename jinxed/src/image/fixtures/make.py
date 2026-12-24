#!/usr/bin/env python3
"""Makes the picture fixtures for jinxed/src/image/tests.rs (needs PIL).

Each picture comes with the pixels a decoder must give, as raw RGB bytes in
a .rgb file: exact (alpha laid over black), and PIL's own decode for JPEG,
which the tests compare with a tolerance. Of moving pictures it has all the
frames, one after the other. The JPEGs of the more unusual kinds come from
cjpeg (libjpeg-turbo-progs), and what the drawings (v*.svg, written by
hand) look like from rsvg-convert (librsvg2-bin).
"""
import os
import random
import struct
import subprocess
import zlib

from PIL import Image, ImageSequence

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
    # An interlaced one has a list of rows for each pass.
    data = b"".join(filtered(r, step) for r in rows if r) if interlace else filtered(rows, step)
    ihdr = struct.pack(">IIBBBBB", w, h, depth, color, 0, 0, interlace)
    z = zlib.compress(data, level)
    # What a decoder must step over: a gamma and a colour profile.
    body = chunk(b"IHDR", ihdr) + chunk(b"gAMA", struct.pack(">I", 45455)) + chunk(b"iCCP", b"x\0\0" + zlib.compress(bytes(99)))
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

    # Interlaced: every pixel as a list of samples, taken a pass at a time.
    passes = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]

    def adam7(name, w, h, depth, color, at, **kw):
        rows = []
        for x0, y0, dx, dy in passes:
            xs = range(x0, w, dx)
            rows.append([row(sum((at(x, y) for x in xs), []), depth) for y in range(y0, h, dy)] if xs else [])
        raw_png(name, w, h, depth, color, rows, max(1, len(at(0, 0)) * depth // 8), interlace=1, **kw)
        expect_alpha(name[:-4] + ".rgb", Image.open(path(name)))

    def row(samples, depth):
        return b"".join(struct.pack(">H", s) for s in samples) if depth == 16 else pack(samples, depth)

    im = picture(8, 8)
    adam7("interlaced.png", 8, 8, 8, 2, lambda x, y: list(im.getpixel((x, y))))
    im2 = picture(21, 13)
    adam7("i7rgba.png", 21, 13, 8, 6, lambda x, y: list(im2.getpixel((x, y))) + [(x * 13 + y * 7) % 256])
    adam7("i7grey1.png", 11, 7, 1, 0, lambda x, y: [(x * y + x) % 2])
    adam7("i7pal.png", 13, 9, 4, 3, lambda x, y: [(x * y + x) % 16], plte=plte, trns=trns)
    adam7("i7small.png", 3, 2, 8, 0, lambda x, y: [x * 90 + y * 30])
    # Two samples of 16 bits: PIL keeps their top bytes, as arcane does.
    adam7("i7grey16a.png", 9, 10, 16, 4, lambda x, y: [(x * 7000 + y) % 65536, (y * 6000 + x * 255) % 65536])
    # The one clear colour of an RGB picture.
    key = im2.getpixel((10, 6))
    raw_png("key.png", 21, 13, 8, 2, [im2.tobytes()[y * 63 : y * 63 + 63] for y in range(13)], 3, trns=struct.pack(">3H", *key))
    expect_alpha("key.rgb", Image.open(path("key.png")))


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

    im = picture(35, 9).convert("1")
    im.save(path("mono.bmp"))
    expect("mono.rgb", im)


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
    save("jcmyk", im.convert("CMYK"))
    im.save(path("tmp.ppm"))

    def cjpeg(name, *args):
        subprocess.run(["cjpeg", "-quality", "90", *args, "-outfile", path(name + ".jpg"), path("tmp.ppm")], check=True)
        expect(name + ".rgb", Image.open(path(name + ".jpg")))

    cjpeg("j440", "-sample", "1x2")
    cjpeg("j411", "-sample", "4x1", "-progressive")
    cjpeg("j410", "-sample", "4x2")
    cjpeg("jmixed", "-sample", "2x2,2x1,1x2")
    cjpeg("jrgb", "-rgb")
    cjpeg("jprst", "-progressive", "-restart", "1")
    with open(path("tmp.txt"), "w") as f:
        f.write("0;1;2;")
    cjpeg("jscans", "-scans", path("tmp.txt"))
    os.remove(path("tmp.txt"))
    os.remove(path("tmp.ppm"))


def others():
    """GIF, WebP, ICO, QOI and TIFF."""

    def save(name, im, **kw):
        im.save(path(name), **kw)
        back = Image.open(path(name))
        frames = [f.convert("RGBA") for f in ImageSequence.Iterator(back)]
        all_ = Image.new("RGBA", (back.width, back.height * len(frames)))
        for i, f in enumerate(frames):
            all_.paste(f, (0, i * back.height))
        expect_alpha(name.rsplit(".", 1)[0] + ".rgb", all_)

    im = picture(45, 29, noise=4)
    clear = im.convert("RGBA")
    clear.putalpha(Image.linear_gradient("L").resize(im.size))
    # A square that goes over it, and is gone again at the end.
    moves = []
    for i in range(4):
        f = im.copy()
        f.paste((255, 40 * i, 0), (5 * i, 4 * i, 5 * i + 9, 4 * i + 12))
        moves.append(f)
    moves.append(im)
    save("gstill.gif", im.quantize(60), interlace=1)
    save("gmove.gif", moves[0], save_all=True, append_images=moves[1:], duration=[50, 0, 70, 80, 90], loop=2)
    hole = Image.new("P", (20, 12), 0)
    hole.putpalette([255, 0, 0, 0, 255, 0, 0, 0, 255])
    spots = []
    for i in range(3):
        f = hole.copy()
        f.paste(1 + i % 2, (i * 5, i * 2, i * 5 + 8, i * 2 + 6))
        spots.append(f)
    save("gclear.gif", spots[0], save_all=True, append_images=spots[1:], duration=40, disposal=2, transparency=0)
    save("wlossy.webp", im, quality=60)
    save("wrough.webp", im, quality=5)
    save("walpha.webp", clear, quality=70, alpha_quality=60)
    save("wless.webp", clear, lossless=True, exact=True)
    save("wless16.webp", im.quantize(16).convert("RGB"), lossless=True)
    save("wmove.webp", moves[0], save_all=True, append_images=moves[1:], duration=60, loop=1, quality=50)
    save("wmoveless.webp", clear, save_all=True, append_images=moves[1:], duration=30, loop=1, lossless=True)
    square = clear.resize((24, 24))
    save("ibmp.ico", square, bitmap_format="bmp", sizes=[(16, 16), (24, 24)])
    save("ipng.ico", square, sizes=[(16, 16), (24, 24)])
    save("q.qoi", clear)
    save("tlzw.tif", im, compression="tiff_lzw")
    save("tzip.tif", clear, compression="tiff_adobe_deflate")
    save("tbits.tif", im.convert("L").quantize(16), compression="packbits")
    save("tplain.tif", im.convert("1"))


def drawings():
    for name in ("vshapes", "vpaints", "vplaced"):
        subprocess.run(["rsvg-convert", path(name + ".svg"), "-o", path("tmp.png")], check=True)
        expect_alpha(name + ".rgb", Image.open(path("tmp.png")))
    os.remove(path("tmp.png"))


pngs()
bmps()
jpegs()
others()
drawings()
