#!/usr/bin/env python3
"""Renders DejaVu Sans Mono at 13 px into 8x16 cells for jinxed:
jinxed/assets/font.a8, an 8-bit mask 8 wide and 16*N high. Glyph k is rows
16k..16k+15: k = 0..94 for ' '..'~', then 0x80..0xFF of Windows-1252 (as
jinxed/src/latin.rs), then '?' again for characters the font does not have. Committed: the build does not run this."""
import struct
import sys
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
