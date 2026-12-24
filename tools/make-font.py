#!/usr/bin/env python3
"""Renders DejaVu Sans Mono at 13 px into 8x16 cells for jinxed:
jinxed/assets/font.a8, an 8-bit mask 8 wide and 16*N high. Glyph k is rows
16k..16k+15: k = 0..94 for ' '..'~', then 0x80..0xFF of Windows-1252 (as
jinxed/src/latin.rs), then '?' again for characters the font does not have.

Then the other characters programs show in jyu, jinxed/assets/font-more.a4: how
many (u16), their code points in order (u16 each), and 64 bytes for each, 4
bits a pixel. The lines, blocks and dots that must join from cell to cell are
drawn here, the letters and signs are DejaVu's. Committed: the build does not
run this."""
import re
import struct
import sys
import unicodedata
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
W, H, BASELINE = 8, 16, 12

font = ImageFont.truetype(FONT, 13)
chars = [chr(c) for c in range(0x20, 0x7F)] + [bytes([b]).decode("cp1252", "ignore") or " " for b in range(0x80, 0x100)] + ["?"]
img = Image.new("L", (W, H * len(chars)), 0)
draw = ImageDraw.Draw(img)
for k, ch in enumerate(chars):
    # Centre the advance (7.8 px at 13 px) in the 8 px cell.
    adv = font.getlength(ch)
    draw.text(((W - adv) / 2, H * k + BASELINE), ch, font=font, fill=255, anchor="ls")
out = Path(__file__).resolve().parent.parent / "jinxed" / "assets" / "font.a8"
out.write_bytes(struct.pack("<HH", W, img.height) + img.tobytes())
print(f"{out.name} {W}x{img.height} ({len(chars)} glyphs)", file=sys.stderr)


def drawn(cp):
    """8x16 coverage of a line (U+2500..257F), block (..259F) or braille sign."""
    a = [[0] * W for _ in range(H)]

    def box(x0, y0, x1, y1, v=255):
        for y in range(y0, y1):
            a[y][x0:x1] = [v] * (x1 - x0)

    if cp >= 0x2800:
        for bit, (x, y) in enumerate([(1, 1), (1, 5), (1, 9), (5, 1), (5, 5), (5, 9), (1, 13), (5, 13)]):
            if cp >> bit & 1:
                box(x, y, x + 2, y + 2)
        return a
    if cp >= 0x2580:
        n = cp - 0x2580
        if n == 0:
            box(0, 0, 8, 8)
        elif n <= 8:
            box(0, 16 - 2 * n, 8, 16)
        elif n <= 15:
            box(0, 0, 16 - n, 16)
        elif n == 16:
            box(4, 0, 8, 16)
        elif n <= 19:
            box(0, 0, 8, 16, 64 * (n - 16))
        elif n == 20:
            box(0, 0, 8, 2)
        elif n == 21:
            box(7, 0, 8, 16)
        else:
            # Quarters: upper left, upper right, lower left, lower right.
            q = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][n - 22]
            for bit, (x, y) in enumerate([(0, 0), (4, 0), (0, 8), (4, 8)]):
                if q >> bit & 1:
                    box(x, y, x + 4, y + 8)
        return a

    name = unicodedata.name(chr(cp)).removeprefix("BOX DRAWINGS ")
    if "ARC" in name or "DIAGONAL" in name:
        k = 16
        img = Image.new("L", (W * k, H * k), 0)
        d = ImageDraw.Draw(img)
        if "DIAGONAL" in name:
            if cp != 0x2572:
                d.line((W * k, 0, 0, H * k), fill=255, width=k)
            if cp != 0x2571:
                d.line((0, 0, W * k, H * k), fill=255, width=k)
        else:
            sx, sy = (1 if "RIGHT" in name else -1), (1 if "DOWN" in name else -1)
            cx, cy, r = 3.5 + 4 * sx, 7.5 + 4 * sy, 4.5
            start = {(1, 1): 180, (-1, 1): 270, (-1, -1): 0, (1, -1): 90}[sx, sy]
            d.arc(((cx - r) * k, (cy - r) * k, (cx + r) * k - 1, (cy + r) * k - 1), start, start + 90, fill=255, width=k)
            x = sorted((cx, 8 if sx > 0 else 0))
            d.rectangle((x[0] * k, 7 * k, x[1] * k - 1, 8 * k - 1), fill=255)
            y = sorted((cy, 16 if sy > 0 else 0))
            d.rectangle((3 * k, y[0] * k, 4 * k - 1, y[1] * k - 1), fill=255)
        small = img.resize((W, H), Image.BOX)
        return [[small.getpixel((x, y)) for x in range(W)] for y in range(H)]

    # The weight of each arm, from the name: LIGHT, HEAVY, SINGLE or DOUBLE
    # before the directions it is for, or after them.
    weights = {"LIGHT": 1, "SINGLE": 1, "HEAVY": 2, "DOUBLE": 3}
    sides = {"UP": "u", "DOWN": "d", "LEFT": "l", "RIGHT": "r", "VERTICAL": "ud", "HORIZONTAL": "lr"}
    dash = re.search(r"(DOUBLE|TRIPLE|QUADRUPLE) DASH ", name)
    words = name.replace(dash.group(0) if dash else "", "").split()
    arm = {}
    for half in " ".join(words).split(" AND "):
        w = [weights[x] for x in half.split() if x in weights]
        for x in half.split():
            for side in sides.get(x, ""):
                arm[side] = w[0] if w else None
    known = next(v for v in arm.values() if v)
    arm = {k: v or known for k, v in arm.items()}
    CX, CY = 3, 7
    half = lambda *of: max((arm.get(s, 0) > 1 for s in of), default=False)
    hv, hh = int(half("u", "d")), int(half("l", "r"))
    spans = {"u": (0, CY + hh + 1), "d": (CY - hh, H), "l": (0, CX + hv + 1), "r": (CX - hv, W)}
    for side, w in arm.items():
        t, (p, q) = int(w > 1), spans[side]
        box(*((CX - t, p, CX + t + 1, q) if side in "ud" else (p, CY - t, q, CY + t + 1)))
    # A double line is a thick one with its middle taken out, up to the
    # middle of the other line, or to its side if that one is single.
    dv, dh = arm.get("u", arm.get("d")) == 3, arm.get("l", arm.get("r")) == 3
    for side, w in arm.items():
        if w == 3 and side in "ud":
            gap = 0 if dh or not hh and "l" not in arm and "r" not in arm else 1
            box(*((CX, 0, CX + 1, CY + 1 - gap) if side == "u" else (CX, CY + gap, CX + 1, H)), 0)
        elif w == 3:
            gap = 0 if dv or "u" not in arm and "d" not in arm else 1
            box(*((0, CY, CX + 1 - gap, CY + 1) if side == "l" else (CX + gap, CY, W, CY + 1)), 0)
    if dash:
        n = {"DOUBLE": 2, "TRIPLE": 3, "QUADRUPLE": 4}[dash.group(1)]
        for y in range(H):
            for x in range(W):
                along, size = (y, H) if "u" in arm else (x, W)
                if (along * n % size) * 3 >= size * 2 or (n == 4 and size == 8 and along % 2):
                    a[y][x] = 0
    return a


def lettered(ch):
    img = Image.new("L", (W, H), 0)
    ImageDraw.Draw(img).text(((W - font.getlength(ch)) / 2, BASELINE), ch, font=font, fill=255, anchor="ls")
    return [[img.getpixel((x, y)) for x in range(W)] for y in range(H)]


# Latin, Greek and Cyrillic letters, punctuation, small figures, money,
# signs, arrows, mathematics, technical signs, shapes, symbols, dingbats.
RANGES = [
    (0x100, 0x17F), (0x218, 0x21B), (0x2C6, 0x2DD), (0x370, 0x3FF), (0x400, 0x4FF), (0x1E80, 0x1E85), (0x1EF2, 0x1EF3), (0x2010, 0x205E),
    (0x2070, 0x209C), (0x20A0, 0x20BF), (0x2100, 0x218B), (0x2190, 0x22FF), (0x2300, 0x23FF), (0x25A0, 0x25FF), (0x2600, 0x266F),
    (0x26A0, 0x26A1), (0x2701, 0x27BF), (0x27E8, 0x27EB),
]
have = set(chars[:-1])
missing = lettered("\uffff")
more = {cp: drawn(cp) for lo, hi in [(0x2500, 0x259F), (0x2800, 0x28FF)] for cp in range(lo, hi + 1)}
for lo, hi in RANGES:
    for cp in range(lo, hi + 1):
        wide = unicodedata.east_asian_width(chr(cp)) in "WF"
        if chr(cp) not in have and not wide and unicodedata.category(chr(cp)) not in ("Cn", "Mn", "Cf", "Zs", "Zl", "Zp"):
            glyph = lettered(chr(cp))
            if glyph != missing:
                more[cp] = glyph
data = struct.pack(f"<H{len(more)}H", len(more), *sorted(more))
for cp in sorted(more):
    flat = [min(15, (v + 8) // 17) for row in more[cp] for v in row]
    data += bytes(flat[i] | flat[i + 1] << 4 for i in range(0, len(flat), 2))
out = out.with_name("font-more.a4")
out.write_bytes(data)
print(f"{out.name} {len(more)} glyphs, {len(data)} bytes", file=sys.stderr)
