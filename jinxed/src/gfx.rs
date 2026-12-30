//! Drawing on a buffer of 32-bit pixels (0x00RRGGBB), one row after the
//! other. Every call clips to the canvas and to its clip rectangle, so a
//! shape partly or wholly off the canvas draws what is on it and no more.
//!
//! Masks (`.a8` files in jinxed/assets) give 8-bit coverage: 0 is clear,
//! 255 is solid. The font is a mask of 8x16 cells, one glyph under the other.

use crate::mac::{cover, Letters};
use crate::latin;
use crate::screen::{self, Cell};

pub type Color = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

/// Red and blue of a pixel, or of two in an u64: 8 bits in every 16.
const RB: u32 = 0x00FF_00FF;

/// The sums of products in `t`'s two halves over 255, rounded.
#[inline(always)]
fn over_255(t: u32) -> u32 {
    let t = t + 0x0080_0080;
    (t + (t >> 8 & RB)) >> 8 & RB
}

/// `bg` covered by `fg` at `a`/255.
#[inline(always)]
pub fn blend(bg: Color, fg: Color, a: u8) -> Color {
    let (a, k) = (a as u32, 255 - a as u32);
    over_255((bg & RB) * k + (fg & RB) * a) | over_255((bg >> 8 & 0xFF) * k + (fg >> 8 & 0xFF) * a) << 8
}

/// Two halves of up to 9 bits each: more than 255 is 255.
#[inline(always)]
fn at_most_255(v: u32) -> u32 {
    let past = v & 0x0100_0100;
    (v | (past - (past >> 8))) & RB
}

/// `d` at `k`/255, and `s` added to it.
#[inline(always)]
pub fn scale_add(d: Color, k: u32, s: Color) -> Color {
    at_most_255(over_255((d & RB) * k) + (s & RB)) | at_most_255(over_255((d >> 8 & 0xFF) * k) + (s >> 8 & 0xFF)) << 8
}

/// `c` with `add` (-255 to 255) more of every colour.
#[inline(always)]
pub fn lighten(c: Color, add: i32) -> Color {
    let n = add.unsigned_abs() * 0x0001_0001;
    let c = if add < 0 { !c } else { c };
    let c = at_most_255((c & RB) + n) | at_most_255((c >> 8 & RB & 0xFF) + (n & 0xFFFF)) << 8;
    if add < 0 { !c & 0xFF_FFFF } else { c }
}

/// Two pixels beside each other, and their red and blue, and their green.
pub type Two = u64;
pub const RB2: Two = 0x00FF_00FF_00FF_00FF;
pub const G2: Two = 0x0000_FF00_0000_FF00;

#[inline(always)]
pub fn two(px: &[Color; 2]) -> Two {
    px[0] as Two | (px[1] as Two) << 32
}

#[inline(always)]
pub fn apart(v: Two) -> [Color; 2] {
    [v as Color, (v >> 32) as Color]
}

/// Of two pixels: as `over_255`, `blend` and `scale_add`.
#[inline(always)]
fn over_255_2(t: Two) -> Two {
    let t = t + 0x0080_0080_0080_0080;
    (t + (t >> 8 & RB2)) >> 8 & RB2
}

#[inline(always)]
fn blend_2(bg: Two, fg: Two, a: u8) -> Two {
    let (a, k) = (a as Two, 255 - a as Two);
    over_255_2((bg & RB2) * k + (fg & RB2) * a) | over_255_2(((bg & G2) >> 8) * k + ((fg & G2) >> 8) * a) << 8
}

#[inline(always)]
fn scale_add_2(d: Two, k: Two, s: Two) -> Two {
    let part = |d: Two, s: Two| {
        let v = over_255_2(d * k) + s;
        let past = v & 0x0100_0100_0100_0100;
        (v | (past - (past >> 8))) & RB2
    };
    part(d & RB2, s & RB2) | part((d & G2) >> 8, (s & G2) >> 8) << 8
}

// The loops below, and glass.rs's, are where drawing takes its time. A
// machine that emulates the processor goes slowly from one page of code to
// another: they are on pages of their own (linker.ld).

/// `px`, whose top byte is how much shows through (0: nothing), on `out`.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.page_gfx")]
fn lay(out: &mut [Color], px: &[Color]) {
    let one = |out: &mut Color, p: Color| *out = if p >> 24 == 0 { p } else { scale_add(*out, p >> 24, p) };
    let ((out, last), (px, one_more)) = (out.as_chunks_mut::<2>(), px.as_chunks::<2>());
    for (out, px) in out.iter_mut().zip(px) {
        let through = px[0] >> 24;
        if *px == [0xFF00_0000; 2] {
            // Glass and nothing on it.
        } else if through == px[1] >> 24 && through > 0 {
            *out = apart(scale_add_2(two(out), through as Two, two(px)));
        } else {
            one(&mut out[0], px[0]);
            one(&mut out[1], px[1]);
        }
    }
    for (out, &p) in last.iter_mut().zip(one_more) {
        one(out, p);
    }
}

/// Premultiplied `s` (0xAARRGGBB) over `d`.
#[inline(always)]
pub fn over(s: u32, d: Color) -> Color {
    match s >> 24 {
        255 => s & 0x00FF_FFFF,
        a => scale_add(d, 255 - a, s),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const EMPTY: Rect = Rect { x: 0, y: 0, w: 0, h: 0 };

    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    pub fn intersect(&self, o: Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= x || b <= y {
            Rect::EMPTY
        } else {
            Rect::new(x, y, r - x, b - y)
        }
    }

    /// The smallest rectangle holding both.
    pub fn union(&self, o: Rect) -> Rect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return *self;
        }
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// Smaller by `n` on every side.
    pub fn inset(&self, n: i32) -> Rect {
        Rect::new(self.x + n, self.y + n, self.w - 2 * n, self.h - 2 * n)
    }
}

/// What is to be drawn: a few rectangles, so that two small changes far
/// apart do not take all that is between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region([Rect; 6]);

impl Region {
    pub const EMPTY: Region = Region([Rect::EMPTY; 6]);

    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    pub fn iter(&self) -> impl Iterator<Item = Rect> + '_ {
        self.0.iter().copied().filter(|r| !r.is_empty())
    }

    /// `r` too. Two are one where that is no more to draw, or where there is
    /// no room for both.
    pub fn add(&mut self, mut r: Rect) {
        let area = |r: Rect| r.w as i64 * r.h as i64;
        while !r.is_empty() {
            let more = |o: &Rect| if o.is_empty() { 0 } else { area(o.union(r)) - area(*o) - area(r) };
            // Never empty itself: there are six.
            let Some(near) = self.0.iter_mut().min_by_key(|o| (more(o), o.is_empty())) else { return };
            if near.is_empty() {
                *near = r;
                return;
            }
            r = r.union(core::mem::take(near));
        }
    }

    pub fn all(&self) -> Rect {
        self.iter().fold(Rect::EMPTY, |a, r| a.union(r))
    }
}

/// 8-bit coverage, `w` x `h`.
#[derive(Clone, Copy)]
pub struct Mask<'a> {
    pub w: usize,
    pub h: usize,
    pub a: &'a [u8],
}

impl<'a> Mask<'a> {
    pub const EMPTY: Mask<'static> = Mask { w: 0, h: 0, a: &[] };

    /// An `.a8` file: width and height (u16, little-endian), then the
    /// coverage. A file too short for its size gives an empty mask.
    pub fn from_a8(bytes: &'a [u8]) -> Mask<'a> {
        if bytes.len() < 4 {
            return Mask { w: 0, h: 0, a: &[] };
        }
        let w = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        let h = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
        match bytes.get(4..4 + w * h) {
            Some(a) => Mask { w, h, a },
            None => Mask { w: 0, h: 0, a: &[] },
        }
    }

    /// Rows `y..y + h`.
    fn rows(&self, y: usize, h: usize) -> Mask<'a> {
        match self.a.get(y * self.w..(y + h) * self.w) {
            Some(a) => Mask { w: self.w, h, a },
            None => Mask { w: 0, h: 0, a: &[] },
        }
    }
}

pub const CELL_W: i32 = 8;
pub const CELL_H: i32 = 16;

/// How wide `s` is drawn, in pixels.
pub fn width(s: &str) -> i32 {
    s.chars().count() as i32 * CELL_W
}

/// The 8x16 font from tools/make-font.py.
/// The 8x16 font from tools/make-font.py: the letters of `latin` (a mask
/// each), and the other characters of terminals, 4 bits a pixel. Or the
/// glass look's letters.
#[derive(Clone, Copy)]
pub struct Font<'a> {
    mask: Mask<'a>,
    letters: Option<Letters>,
    more: &'a [u8],
}

/// The pixels of one glyph.
pub const GLYPH: usize = (CELL_W * CELL_H) as usize;

impl<'a> Font<'a> {
    pub fn new(mask: Mask<'a>) -> Font<'a> {
        Font { mask, more: &[], letters: None }
    }

    pub const fn of(letters: Letters) -> Font<'static> {
        Font { mask: Mask::EMPTY, more: &[], letters: Some(letters) }
    }

    /// How wide `s` is.
    pub fn width(&self, s: &str) -> i32 {
        match &self.letters {
            Some(l) => l.width(s),
            None => s.chars().count() as i32 * CELL_W,
        }
    }

    /// With the characters of an `.a4` file: how many, their codes in
    /// order (u16, little-endian), and `GLYPH` / 2 bytes for each.
    pub fn with(self, more: &'a [u8]) -> Font<'a> {
        Font { more, ..self }
    }

    fn more(&self, c: char) -> Option<&'a [u8]> {
        let c = u16::try_from(c as u32).ok()?;
        let (n, rest) = self.more.split_first_chunk::<2>()?;
        let n = u16::from_le_bytes(*n) as usize;
        let (codes, _) = rest.get(..2 * n)?.as_chunks::<2>();
        let k = codes.binary_search_by_key(&c, |b| u16::from_le_bytes(*b)).ok()?;
        rest.get(2 * n + k * GLYPH / 2..)?.get(..GLYPH / 2)
    }

    /// `c`, or a `?`. `room`: for one that is not a mask in the file.
    fn glyph<'b>(&self, c: char, room: &'b mut [u8; GLYPH]) -> Mask<'b>
    where
        'a: 'b,
    {
        let k = match latin::code(c) {
            Some(b @ ..0x80) => b as usize - 0x20,
            Some(b) => b as usize - 0x21,
            None => {
                if let Some(packed) = self.more(c) {
                    for (to, b) in room.chunks_exact_mut(2).zip(packed) {
                        (to[0], to[1]) = ((b & 15) * 17, (b >> 4) * 17);
                    }
                    return Mask { w: CELL_W as usize, h: CELL_H as usize, a: room };
                }
                223
            }
        };
        self.mask.rows(k * CELL_H as usize, CELL_H as usize)
    }

    /// What cell `c` of a terminal shows, but its colours.
    pub fn cell(&self, c: &Cell) -> [u8; GLYPH] {
        let mut room = [0; GLYPH];
        let mut out = [0; GLYPH];
        let glyph = self.glyph(c.ch(), &mut room);
        // Most have nothing of their own.
        if glyph.a.len() == GLYPH && ![screen::TAIL, screen::BOLD, screen::ITALIC, screen::UNDERLINE, screen::STRIKE].into_iter().any(|f| c.has(f)) {
            out.copy_from_slice(glyph.a);
            return out;
        }
        let (w, bold) = (CELL_W as usize, c.has(screen::BOLD));
        if !c.has(screen::TAIL) && glyph.a.len() == GLYPH {
            for (y, line) in out.chunks_exact_mut(w).enumerate() {
                let from = &glyph.a[y * w..(y + 1) * w];
                // Leaning: the top to the right, the foot to the left.
                let lean = if c.has(screen::ITALIC) { 2 - y as isize / 5 } else { 0 };
                let at = |x: isize| usize::try_from(x - lean).ok().and_then(|x| from.get(x)).copied().unwrap_or(0);
                for (x, v) in line.iter_mut().enumerate() {
                    *v = at(x as isize).max(if bold { at(x as isize - 1) } else { 0 });
                }
            }
        }
        for (flag, y) in [(screen::UNDERLINE, 14), (screen::STRIKE, 8)] {
            if c.has(flag) {
                out[y * w..(y + 1) * w].fill(255);
            }
        }
        out
    }
}

pub struct Canvas<'a> {
    px: &'a mut [Color],
    pub w: i32,
    pub h: i32,
    /// Pixels from one line to the next (screens pad their lines).
    stride: i32,
    clip: Rect,
}

impl<'a> Canvas<'a> {
    /// `px` holds at least `w * h` pixels.
    pub fn new(px: &'a mut [Color], w: usize, h: usize) -> Canvas<'a> {
        Canvas::with_stride(px, w, h, w)
    }

    /// Lines of `stride` pixels, of which the first `w` are drawn on.
    pub fn with_stride(px: &'a mut [Color], w: usize, h: usize, stride: usize) -> Canvas<'a> {
        assert!(stride >= w && px.len() >= stride * h);
        let (w, h, stride) = (w as i32, h as i32, stride as i32);
        Canvas { px, w, h, stride, clip: Rect::new(0, 0, w, h) }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    /// Drawing only touches `r` from now on.
    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(self.bounds());
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    pub fn pixels(&self) -> &[Color] {
        &self.px[..(self.stride * self.h) as usize]
    }

    pub fn get(&self, x: i32, y: i32) -> Color {
        self.px[(y * self.stride + x) as usize]
    }

    /// Line `y`, from its first pixel to its last.
    pub fn row(&self, y: i32) -> &[Color] {
        &self.px[(y * self.stride) as usize..(y * self.stride + self.w) as usize]
    }

    /// The same to write on: whoever does keeps to the clip.
    pub fn row_mut(&mut self, y: i32) -> &mut [Color] {
        &mut self.px[(y * self.stride) as usize..(y * self.stride + self.w) as usize]
    }

    /// Line `y` as the one above it, from `x` to `to`: as `row_mut`.
    pub fn as_above(&mut self, y: i32, x: i32, to: i32) {
        let above = ((y - 1) * self.stride) as usize;
        self.px.copy_within(above + x as usize..above + to as usize, above + self.stride as usize + x as usize);
    }

    fn at(&mut self, x: i32, y: i32) -> &mut Color {
        &mut self.px[(y * self.stride + x) as usize]
    }

    fn put(&mut self, x: i32, y: i32, c: Color, a: u8) {
        if a != 0 && self.clip.contains(x, y) {
            let p = self.at(x, y);
            *p = if a == 255 { c } else { blend(*p, c, a) };
        }
    }

    pub fn fill(&mut self, r: Rect, c: Color) {
        let r = r.intersect(self.clip);
        for y in r.y..r.bottom() {
            let row = (y * self.stride) as usize;
            self.px[row + r.x as usize..row + r.right() as usize].fill(c);
        }
    }

    /// `r` covered by `c` at `a`/255.
    #[cfg_attr(target_os = "none", link_section = ".text.page_gfx")]
    pub fn fill_alpha(&mut self, r: Rect, c: Color, a: u8) {
        let r = r.intersect(self.clip);
        for y in r.y..r.bottom() {
            let (px, last) = self.row_mut(y)[r.x as usize..r.right() as usize].as_chunks_mut::<2>();
            for p in px {
                *p = apart(blend_2(two(p), two(&[c; 2]), a));
            }
            for p in last {
                *p = blend(*p, c, a);
            }
        }
    }

    /// A 1-pixel outline just inside `r`.
    /// `r` with round corners, covered by `c` at `a`/255.
    pub fn round(&mut self, r: Rect, radius: i32, c: Color, a: u8) {
        self.corners(r, radius, |s, x, y, part| s.put(x, y, c, (part as u32 * a as u32 / 255) as u8));
        // All of it between the corners.
        let n = radius.clamp(0, r.w.min(r.h).max(0) / 2);
        for part in [Rect::new(r.x + n, r.y, r.w - 2 * n, n), Rect::new(r.x, r.y + n, r.w, r.h - 2 * n), Rect::new(r.x + n, r.bottom() - n, r.w - 2 * n, n)] {
            if a == 255 { self.fill(part, c) } else { self.fill_alpha(part, c, a) }
        }
    }

    /// `each` pixel in the four corners of `r`, with how much of it is in.
    fn corners(&mut self, r: Rect, radius: i32, each: impl Fn(&mut Self, i32, i32, u8)) {
        let n = radius.clamp(0, r.w.min(r.h).max(0) / 2);
        for (x, y) in [(r.x, r.y), (r.right() - n, r.y), (r.x, r.bottom() - n), (r.right() - n, r.bottom() - n)] {
            let area = Rect::new(x, y, n, n).intersect(self.clip);
            for y in area.y..area.bottom() {
                for x in area.x..area.right() {
                    each(self, x, y, cover(x - r.x, y - r.y, r.w, r.h, radius));
                }
            }
        }
    }

    /// A picture as large as `r` over what is there: blue, green, red (each
    /// at most the coverage, and times it) and coverage.
    pub fn over(&mut self, r: Rect, px: &[u8]) {
        let area = r.intersect(self.clip);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let k = ((y - r.y) * r.w + x - r.x) as usize * 4;
                let Some(&[b, g, red, a]) = px.get(k..k + 4) else { return };
                let out = self.at(x, y);
                *out = over(u32::from_le_bytes([b, g, red, a]), *out);
            }
        }
    }

    /// `c` on what a round corner leaves out of `r`.
    pub fn round_off(&mut self, r: Rect, radius: i32, c: Color) {
        self.corners(r, radius, |s, x, y, part| s.put(x, y, c, 255 - part));
    }

    pub fn frame(&mut self, r: Rect, c: Color) {
        self.fill(Rect::new(r.x, r.y, r.w, 1), c);
        self.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), c);
        self.fill(Rect::new(r.x, r.y, 1, r.h), c);
        self.fill(Rect::new(r.right() - 1, r.y, 1, r.h), c);
    }

    /// An antialiased line between two points in 1/256 pixel units.
    pub fn line_fx(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Color) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let steep = dy.abs() > dx.abs();
        // Walk the long axis one pixel at a time; split each step's
        // coverage between the two pixels across the short axis.
        let (a0, b0, a1, b1) = if steep { (y0, x0, y1, x1) } else { (x0, y0, x1, y1) };
        let (a0, b0, a1, b1) = if a1 < a0 { (a1, b1, a0, b0) } else { (a0, b0, a1, b1) };
        let len = a1 - a0;
        let first = a0 >> 8;
        let last = a1 >> 8;
        for a in first..=last {
            let centre = (a << 8) + 128;
            let b = if len == 0 { b0 } else { b0 + ((b1 - b0) as i64 * (centre - a0) as i64 / len as i64) as i32 };
            let b = b - 128;
            let lo = b >> 8;
            let frac = (b & 255) as u8;
            let (p, q) = if steep { ((lo, a), (lo + 1, a)) } else { ((a, lo), (a, lo + 1)) };
            self.put(p.0, p.1, c, 255 - frac);
            self.put(q.0, q.1, c, frac);
        }
    }

    /// An antialiased line between pixel centres.
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Color) {
        let f = |v: i32| (v << 8) + 128;
        self.line_fx(f(x0), f(y0), f(x1), f(y1), c);
    }

    /// A filled circle with a soft edge.
    pub fn disc(&mut self, cx: i32, cy: i32, r: i32, c: Color) {
        let area = Rect::new(cx - r - 1, cy - r - 1, 2 * r + 3, 2 * r + 3).intersect(self.clip);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                // Distance from the pixel centre, in 1/256 pixel.
                let (dx, dy) = ((x - cx) as i64 * 256 + 128, (y - cy) as i64 * 256 + 128);
                let d = isqrt((dx * dx + dy * dy) as u64) as i64;
                let cover = (r as i64 * 256 + 128 - d).clamp(0, 255);
                self.put(x, y, c, cover as u8);
            }
        }
    }

    /// `m` in colour `c` with its top-left at `x, y`, at `opacity`/255.
    pub fn mask(&mut self, x: i32, y: i32, m: &Mask, c: Color, opacity: u8) {
        self.mask_scaled(x, y, m, c, opacity, 1, false);
    }

    /// `m` drawn `scale` times larger. `scanlines`: every third row of the
    /// result is left out, as in the mockup's large text.
    #[cfg_attr(target_os = "none", link_section = ".text.page_gfx")]
    fn mask_scaled(&mut self, x: i32, y: i32, m: &Mask, c: Color, opacity: u8, scale: i32, scanlines: bool) {
        let area = Rect::new(x, y, m.w as i32 * scale, m.h as i32 * scale).intersect(self.clip);
        for py in area.y..area.bottom() {
            if scanlines && (py - y) % 3 == 2 {
                continue;
            }
            let row = ((py - y) / scale) as usize * m.w;
            if scale == 1 {
                // All of jyu's text comes through here: a line at a time.
                let from = row + (area.x - x) as usize;
                let at = (py * self.stride + area.x) as usize;
                for (p, &a) in self.px[at..at + area.w as usize].iter_mut().zip(&m.a[from..from + area.w as usize]) {
                    match (a as u32 * opacity as u32 / 255) as u8 {
                        0 => {}
                        255 => *p = c,
                        a => *p = blend(*p, c, a),
                    }
                }
                continue;
            }
            for px in area.x..area.right() {
                let a = m.a[row + ((px - x) / scale) as usize] as u32 * opacity as u32 / 255;
                self.put(px, py, c, a as u8);
            }
        }
    }

    /// `m` twice as large.
    pub fn mask_2x(&mut self, x: i32, y: i32, m: &Mask, c: Color, opacity: u8) {
        self.mask_scaled(x, y, m, c, opacity, 2, false);
    }

    /// `s` with the top-left of its first cell at `x, y`. Returns the x
    /// after the last character.
    pub fn text(&mut self, x: i32, y: i32, s: &str, c: Color, font: &Font) -> i32 {
        #[cfg(test)]
        tests::texts::drawn(Rect::new(x, y, font.width(s), CELL_H), s);
        if let Some(l) = font.letters {
            let h = l.height() as usize;
            return l.each(x, s, |x, m| self.mask(x + m.left, y, &Mask { w: m.w as usize, h, a: m.a }, c, 255));
        }
        let mut x = x;
        for ch in s.chars() {
            self.mask_scaled(x, y, &font.glyph(ch, &mut [0; GLYPH]), c, 255, 1, false);
            x += CELL_W;
        }
        x
    }

    /// `s` twice as large, with scanlines. Returns the x after it.
    pub fn text_2x(&mut self, x: i32, y: i32, s: &str, c: Color, font: &Font) -> i32 {
        #[cfg(test)]
        tests::texts::drawn(Rect::new(x, y, 2 * width(s), 2 * CELL_H), s);
        let mut x = x;
        for ch in s.chars() {
            self.mask_scaled(x, y, &font.glyph(ch, &mut [0; GLYPH]), c, 255, 2, true);
            x += 2 * CELL_W;
        }
        x
    }

    /// `s` twice as large, solid. Returns the x after it.
    pub fn text_big(&mut self, x: i32, y: i32, s: &str, c: Color, font: &Font) -> i32 {
        #[cfg(test)]
        tests::texts::drawn(Rect::new(x, y, 2 * width(s), 2 * CELL_H), s);
        let mut x = x;
        for ch in s.chars() {
            self.mask_scaled(x, y, &font.glyph(ch, &mut [0; GLYPH]), c, 255, 2, false);
            x += 2 * CELL_W;
        }
        x
    }

    /// `px` (`w` x `h` pixels, row after row) with its top-left at `x, y`.
    pub fn image(&mut self, x: i32, y: i32, w: i32, h: i32, px: &[Color]) {
        if w <= 0 || h <= 0 || px.len() < (w * h) as usize {
            return;
        }
        let r = Rect::new(x, y, w, h).intersect(self.clip);
        for py in r.y..r.bottom() {
            let from = ((py - y) * w + (r.x - x)) as usize;
            let at = (py * self.stride + r.x) as usize;
            self.px[at..at + r.w as usize].copy_from_slice(&px[from..from + r.w as usize]);
        }
    }

    /// `image`, over glass already drawn: each pixel's top byte says how
    /// much of the glass shows, and its colours are what is added to that.
    pub fn image_over(&mut self, x: i32, y: i32, w: i32, h: i32, px: &[Color]) {
        if w <= 0 || h <= 0 || px.len() < (w as i64 * h as i64) as usize {
            return;
        }
        let r = Rect::new(x, y, w, h).intersect(self.clip);
        for py in r.y..r.bottom() {
            let from = ((py - y) * w + (r.x - x)) as usize;
            let at = (py * self.stride + r.x) as usize;
            lay(&mut self.px[at..at + r.w as usize], &px[from..from + r.w as usize]);
        }
    }

    /// Copies `r` of `src` (same size as this canvas) to the same place.
    pub fn copy_from(&mut self, src: &Canvas, r: Rect) {
        let r = r.intersect(self.clip).intersect(src.bounds());
        for y in r.y..r.bottom() {
            let at = (y * self.stride + r.x) as usize;
            let from = (y * src.stride + r.x) as usize;
            self.px[at..at + r.w as usize].copy_from_slice(&src.px[from..from + r.w as usize]);
        }
    }

    /// Like `copy_from`, for a screen that keeps red in the low byte.
    pub fn copy_from_rgb(&mut self, src: &Canvas, r: Rect) {
        let r = r.intersect(self.clip).intersect(src.bounds());
        for y in r.y..r.bottom() {
            let at = (y * self.stride + r.x) as usize;
            let from = (y * src.stride + r.x) as usize;
            for (d, &c) in self.px[at..at + r.w as usize].iter_mut().zip(&src.px[from..from + r.w as usize]) {
                *d = (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF);
            }
        }
    }
}

/// Copies `data` (rows of `w` pixels, 4 bytes each: blue, green, red, and
/// how much of the glass behind shows, if `clear`) to `px`, and returns the
/// smallest rectangle that changed.
pub fn update(px: &mut [Color], w: usize, data: &[u8], clear: bool) -> Rect {
    let mask = if clear { u32::MAX } else { 0x00FF_FFFF };
    let mut changed = Rect::EMPTY;
    for (y, (row, new)) in px.chunks_exact_mut(w).zip(data.chunks_exact(4 * w)).enumerate() {
        let at = |x: usize| u32::from_le_bytes([new[4 * x], new[4 * x + 1], new[4 * x + 2], new[4 * x + 3]]) & mask;
        let Some(first) = (0..w).find(|&x| row[x] != at(x)) else { continue };
        let end = (first..w).rfind(|&x| row[x] != at(x)).map_or(w, |x| x + 1);
        for (x, p) in row[first..end].iter_mut().enumerate() {
            *p = at(first + x);
        }
        changed = changed.union(Rect::new(first as i32, y as i32, (end - first) as i32, 1));
    }
    changed
}

/// The integer square root (rounded down).
pub fn isqrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    // A power of two that is not below the root.
    let mut x = 1 << (64 - n.leading_zeros()).div_ceil(2);
    let mut y = (x + n / x) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

#[cfg(test)]
pub(crate) mod tests;
