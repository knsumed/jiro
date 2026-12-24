#!/usr/bin/env python3
"""Renders DejaVu Sans Mono at 13 px into 8x16 cells for tabi, the web
browser: tabi/assets/font.a8, an 8-bit coverage mask 8 wide and 16*N high
(two u16 little-endian, width and height, then the bytes), as jinxed's font.

Glyph k is rows 16k..16k+15, in this order:
  0..94     ' '..'~'                    (ASCII)
  95..190   U+00A0..U+00FF              (Latin-1 Supplement)
  191..318  U+0100..U+017F              (Latin Extended-A)
  319..     EXTRA below, in its order
  last      '?' again, for characters the font does not have.
tabi/src/font.rs must list EXTRA in the same order. Bold is not a second
font: tabi draws a glyph twice, one pixel apart. The output is committed:
the build does not run this."""
import struct
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
# Typographic quotes and dashes, bullet, ellipsis, euro, trade mark, arrows,
# check and cross, white bullet, small square, small down triangle.
EXTRA = "‘’“”–—•…€™←→↑↓✓✕◦▪▾"
W, H, BASELINE = 8, 16, 12

font = ImageFont.truetype(FONT, 13)
chars = (
    [chr(c) for c in range(0x20, 0x7F)]
    + [chr(c) for c in range(0xA0, 0x100)]
    + [chr(c) for c in range(0x100, 0x180)]
    + list(EXTRA)
    + ["?"]
)
img = Image.new("L", (W, H * len(chars)), 0)
draw = ImageDraw.Draw(img)
for k, ch in enumerate(chars):
    if ch == "\u00a0":
        continue  # no-break space: blank
    # Centre the advance (7.8 px at 13 px) in the 8 px cell.
    adv = font.getlength(ch)
    draw.text(((W - adv) / 2, H * k + BASELINE), ch, font=font, fill=255, anchor="ls")
out = Path(__file__).resolve().parent.parent / "tabi" / "assets" / "font.a8"
out.write_bytes(struct.pack("<HH", W, img.height) + img.tobytes())
print(f"{out.name} {W}x{img.height} ({len(chars)} glyphs)", file=sys.stderr)
