//! SVG drawings: shapes, paths, groups, `use` and nested `svg`, filled or
//! stroked in plain colours or gradients, with the styles of attributes,
//! `style` and simple `<style>` rules, clips, masks and the opacity of
//! groups. Text, filters, patterns and pictures inside are left out.

mod path;
mod raster;
mod xml;

use super::{carve, check_size, cover, room, Error, Format, Info, MAX_PIXELS, MAX_SIDE, OPAQUE};
use crate::gfx::Color;
use path::{length, Matrix, Outline, Point};
use raster::{Brush, Cap, Join, Pen, Raster, Rule, Spread};
use xml::{Numbers, Tag};

/// Points the outlines of one shape may have.
const MAX_POINTS: usize = 1 << 16;
/// Elements inside each other: more would need much stack.
const MAX_DEPTH: usize = 24;

pub fn is_svg(b: &[u8]) -> bool {
    let text = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b).trim_ascii_start();
    text.starts_with(b"<") && root(text).is_some()
}

fn root(b: &[u8]) -> Option<Tag<'_>> {
    xml::tag(b, 0).filter(|t| t.name == b"svg")
}

/// A drawing says how big it is, or its `viewBox` does.
fn size(t: &Tag) -> (f64, f64) {
    let own = |name: &[u8]| t.attr(name).filter(|v| !v.ends_with(b"%")).and_then(|v| xml::length(v, 0.0)).filter(|v| *v > 0.0);
    let (w, h) = (own(b"width"), own(b"height"));
    match (w, h, view_box(t)) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(v)) => (w, w * v[3] / v[2]),
        (None, Some(h), Some(v)) => (h * v[2] / v[3], h),
        (None, None, Some(v)) => (v[2], v[3]),
        // As browsers have it.
        (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    }
}

fn view_box(t: &Tag) -> Option<[f64; 4]> {
    let mut n = Numbers(t.attr(b"viewBox")?);
    let v = [n.next()?, n.next()?, n.next()?, n.next()?];
    (v[2] > 0.0 && v[3] > 0.0).then_some(v)
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let (w, h) = size(&root(b).ok_or(Error::Damaged)?);
    let less = (1e6 / w.max(h)).min(1.0);
    // Rounded up, but not for what is only not exact.
    let up = |v: f64| (v * less + 0.99) as u32;
    info_at(up(w).max(1), up(h).max(1))
}

/// `info` for a drawing made `w` x `h` big, or as big as may be in that shape.
pub fn info_at(w: u32, h: u32) -> Result<Info, Error> {
    let (mut w, mut h) = (w as u64, h as u64);
    while w > MAX_SIDE as u64 || h > MAX_SIDE as u64 || w * h > MAX_PIXELS * 3 / 8 {
        (w, h) = ((w * 3 / 4).max(1), (h * 3 / 4).max(1));
    }
    check_size(w as u32, h as u32)?;
    let scratch = room::<Point>(MAX_POINTS) + raster::scratch(w as usize, h as usize);
    Ok(Info { format: Format::Svg, w: w as u32, h: h as u32, scratch, moving: false })
}

pub fn decode(b: &[u8], info: &Info, mut scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    let (w, h) = (info.w as usize, info.h as usize);
    let mut work = raster::WORK;
    // Clips and masks need whole layers. When there is no room for them all,
    // it is drawn smaller, where there is room for more, and made bigger.
    for less in 0..5 {
        let (sw, sh) = (w.div_ceil(1 << less), h.div_ceil(1 << less));
        if !draw(b, (sw, sh), raster::layers(w, h), &mut work, &mut *scratch, &mut out[..sw * sh])? {
            continue;
        }
        if less > 0 {
            let small: &mut [Color] = carve(&mut scratch, sw * sh)?;
            small.copy_from_slice(&out[..sw * sh]);
            cover(small, sw as u32, sh as u32, out, info.w, info.h);
        }
        return Ok(());
    }
    Err(Error::TooBig)
}

/// Draws it `pw` x `ph` pixels big, with `pool` pixels for layers; false if
/// they are not enough. Takes what it does from `work`.
fn draw<'a>(b: &[u8], (pw, ph): (usize, usize), pool: usize, work: &mut u64, mut scratch: &'a mut [u8], out: &'a mut [Color]) -> Result<bool, Error> {
    let t = root(b).ok_or(Error::Damaged)?;
    let (w, h) = size(&t);
    let outline = Outline::new(carve(&mut scratch, MAX_POINTS)?);
    let raster = Raster::new(out, pw, ph, pool, *work, &mut scratch)?;
    let mut sheets = [&[] as &[u8]; 4];
    let (mut at, mut n) = (t.end, 0);
    while let Some(s) = xml::tag(b, at).filter(|_| n < sheets.len()) {
        at = s.end;
        if s.name == b"style" && !s.closes && !s.empty {
            sheets[n] = &b[at..xml::find(b, at, b"</").unwrap_or(b.len())];
            n += 1;
        }
    }
    let mut d = Drawing { b, sheets, outline, raster, clipping: false, short: false };
    let (mut s, own) = d.style(&t, &Style { view: [w, h], ..Style::FIRST })?;
    s.alpha = own.alpha;
    let place = Matrix::scale(pw as f64 / w, ph as f64 / h);
    s.m = place.of(s.m).of(fit(&t, w, h, &mut s.view));
    let drawn = d.children(&t, &s, 0);
    *work = d.raster.work;
    if d.short { Ok(false) } else { drawn.map(|_| true) }
}

/// How the `viewBox` of `t` lies in a place `w` x `h` big; `view` becomes
/// its size.
fn fit(t: &Tag, w: f64, h: f64, view: &mut [f64; 2]) -> Matrix {
    let Some([x, y, vw, vh]) = view_box(t) else { return Matrix::SAME };
    *view = [vw, vh];
    let how = t.attr(b"preserveAspectRatio").unwrap_or(b"xMidYMid");
    let (mut sx, mut sy) = (w / vw, h / vh);
    if !how.starts_with(b"none") {
        let s = if how.ends_with(b"slice") { sx.max(sy) } else { sx.min(sy) };
        (sx, sy) = (s, s);
    }
    // Where the room that is left goes: before it, after it or both.
    let part = |min: &[u8], max: &[u8]| {
        let has = |what: &[u8]| how.windows(what.len()).any(|w| w == what);
        if has(min) { 0.0 } else if has(max) { 1.0 } else { 0.5 }
    };
    let (left, top) = (part(b"xMin", b"xMax") * (w - vw * sx), part(b"YMin", b"YMax") * (h - vh * sy));
    Matrix::at(left, top).of(Matrix::scale(sx, sy)).of(Matrix::at(-x, -y))
}

#[derive(Clone, Copy)]
enum Paint<'a> {
    None,
    Plain(Color),
    /// The colour of `color`.
    Current,
    /// The gradient of this name, or what is said for when there is none.
    Named(&'a [u8], Option<Color>),
}

impl<'a> Paint<'a> {
    fn read(v: &'a [u8]) -> Option<Paint<'a>> {
        if v == b"none" || v == b"transparent" {
            return Some(Paint::None);
        } else if v.eq_ignore_ascii_case(b"currentcolor") {
            return Some(Paint::Current);
        }
        let Some(rest) = v.strip_prefix(b"url(") else { return xml::colour(v).map(Paint::Plain) };
        let end = rest.iter().position(|&c| c == b')')?;
        let id = rest[..end].trim_ascii();
        let id = id.strip_prefix(b"\"").and_then(|i| i.strip_suffix(b"\"")).or_else(|| id.strip_prefix(b"'")?.strip_suffix(b"'")).unwrap_or(id);
        Some(Paint::Named(id.strip_prefix(b"#")?, xml::colour(rest[end + 1..].trim_ascii())))
    }
}

/// What an element has from those around it, and what it says itself.
#[derive(Clone, Copy)]
struct Style<'a> {
    m: Matrix,
    /// The width and height that lengths in percent are of.
    view: [f64; 2],
    colour: Color,
    fill: Paint<'a>,
    stroke: Paint<'a>,
    fill_alpha: f64,
    stroke_alpha: f64,
    /// What is left of it all when layers have run out: then shapes of a
    /// group that cover each other shine through.
    alpha: f64,
    rule: Rule,
    clip_rule: Rule,
    width: f64,
    cap: Cap,
    join: Join,
    miter: f64,
    dash: &'a [u8],
    dash_start: f64,
    hidden: bool,
    /// What is in it may be outside of its box; not for those in it.
    spill: bool,
    /// Neither it nor what is in it is drawn.
    gone: bool,
}

/// What an element says for itself, not for those in it.
struct Own<'a> {
    alpha: f64,
    turn: Option<&'a [u8]>,
    clip: Option<&'a [u8]>,
    mask: Option<&'a [u8]>,
    /// Of a mask: it is its alpha that counts, not how bright it is.
    by_alpha: bool,
}

impl<'a> Style<'a> {
    const FIRST: Style<'static> = Style {
        m: Matrix::SAME,
        view: [0.0; 2],
        colour: OPAQUE,
        fill: Paint::Plain(OPAQUE),
        stroke: Paint::None,
        fill_alpha: 1.0,
        stroke_alpha: 1.0,
        alpha: 1.0,
        rule: Rule::NonZero,
        clip_rule: Rule::NonZero,
        width: 1.0,
        cap: Cap::Butt,
        join: Join::Miter,
        miter: 4.0,
        dash: b"",
        dash_start: 0.0,
        hidden: false,
        spill: false,
        gone: false,
    };

    /// The length that percents of neither width nor height are of.
    fn across(&self) -> f64 {
        length(self.view) / core::f64::consts::SQRT_2
    }

    fn set(&mut self, name: &[u8], v: &'a [u8], own: &mut Own<'a>) {
        let part = || xml::length(v, 1.0).map(|a| a.clamp(0.0, 1.0));
        let size = || xml::length(v, self.across());
        fn to<T>(place: &mut T, v: Option<T>) {
            if let Some(v) = v {
                *place = v;
            }
        }
        match name {
            b"fill" => to(&mut self.fill, Paint::read(v)),
            b"stroke" => to(&mut self.stroke, Paint::read(v)),
            b"color" => to(&mut self.colour, xml::colour(v)),
            b"fill-opacity" => to(&mut self.fill_alpha, part()),
            b"stroke-opacity" => to(&mut self.stroke_alpha, part()),
            b"opacity" => to(&mut own.alpha, part()),
            b"transform" => own.turn = Some(v),
            b"stroke-width" => {
                let v = size().filter(|v| *v >= 0.0);
                to(&mut self.width, v);
            }
            b"stroke-dashoffset" => {
                let v = size();
                to(&mut self.dash_start, v);
            }
            b"stroke-dasharray" => self.dash = v,
            b"stroke-miterlimit" => to(&mut self.miter, Numbers(v).next().filter(|v| *v >= 1.0)),
            b"clip-path" | b"mask" => {
                if let Some(Paint::Named(id, _)) = Paint::read(v) {
                    (if name == b"mask" { &mut own.mask } else { &mut own.clip }).replace(id);
                }
            }
            b"mask-type" => own.by_alpha = v == b"alpha",
            b"fill-rule" | b"clip-rule" => to(if name == b"fill-rule" { &mut self.rule } else { &mut self.clip_rule }, match v {
                b"nonzero" => Some(Rule::NonZero),
                b"evenodd" => Some(Rule::EvenOdd),
                _ => None,
            }),
            b"stroke-linecap" => to(&mut self.cap, match v {
                b"butt" => Some(Cap::Butt),
                b"round" => Some(Cap::Round),
                b"square" => Some(Cap::Square),
                _ => None,
            }),
            b"stroke-linejoin" => to(&mut self.join, match v {
                b"round" => Some(Join::Round),
                b"bevel" => Some(Join::Bevel),
                b"miter" => Some(Join::Miter),
                _ => None,
            }),
            b"visibility" => to(&mut self.hidden, match v {
                b"visible" => Some(false),
                b"hidden" | b"collapse" => Some(true),
                _ => None,
            }),
            b"overflow" => self.spill = matches!(v, b"visible" | b"auto"),
            b"display" => self.gone |= v == b"none",
            _ => {}
        }
    }
}

struct Drawing<'a, 'r> {
    b: &'a [u8],
    /// What is in its `<style>` elements.
    sheets: [&'a [u8]; 4],
    outline: Outline<'r>,
    raster: Raster<'r>,
    /// What is drawn is a clip: only where it is counts.
    clipping: bool,
    /// There was no layer left for a clip or mask: all is to be drawn again.
    short: bool,
}

impl<'a> Drawing<'a, '_> {
    /// Calls `f` with everything said about the style of `t`: what comes
    /// later counts more.
    fn said(&mut self, t: &Tag<'a>, mut f: impl FnMut(&'a [u8], &'a [u8])) -> Result<(), Error> {
        // They are gone through again for each length of a shape.
        self.raster.spend(t.attrs.len() * 32)?;
        t.each(&mut f);
        for sheet in self.sheets.into_iter().filter(|s| !s.is_empty()) {
            // Its text is gone through three times, slowly, and each class it
            // names is looked for among those of `t`.
            let names = t.attr(b"class").map_or(0, |c| c.len());
            self.raster.spend(sheet.len().saturating_mul(16 + names * 2))?;
            xml::rules(sheet, t, &mut f);
        }
        if let Some(own) = t.attr(b"style") {
            xml::declarations(own, f);
        }
        Ok(())
    }

    fn style(&mut self, t: &Tag<'a>, over: &Style<'a>) -> Result<(Style<'a>, Own<'a>), Error> {
        let mut s = Style { spill: false, ..*over };
        let mut own = Own { alpha: 1.0, turn: None, clip: None, mask: None, by_alpha: false };
        self.said(t, |name, v| s.set(name, v, &mut own))?;
        if let Some(turn) = own.turn {
            self.raster.spend(turn.len() * 128)?;
            s.m = s.m.of(Matrix::read(turn));
        }
        Ok((s, own))
    }

    /// The next tag from `at` on, which is paid for.
    fn tag(&mut self, at: usize) -> Result<Option<Tag<'a>>, Error> {
        let t = xml::tag(self.b, at);
        self.raster.spend(512 + (t.map_or(self.b.len(), |t| t.end) - at) * 4)?;
        Ok(t)
    }

    /// Draws what is in `t`; gives where that ends.
    fn children(&mut self, t: &Tag<'a>, s: &Style<'a>, depth: usize) -> Result<usize, Error> {
        let mut at = t.end;
        if t.empty {
            return Ok(at);
        }
        while let Some(t) = self.tag(at)? {
            if t.closes {
                return Ok(t.end);
            }
            at = self.element(&t, s, depth + 1)?;
        }
        Ok(self.b.len())
    }

    /// Where `t` and all in it ends.
    fn skip(&mut self, t: &Tag<'a>) -> Result<usize, Error> {
        let (mut at, mut open) = (t.end, !t.empty as usize);
        while open > 0 {
            let Some(t) = self.tag(at)? else { return Ok(self.b.len()) };
            at = t.end;
            if t.closes {
                open -= 1;
            } else if !t.empty {
                open += 1;
            }
        }
        Ok(at)
    }

    fn element(&mut self, t: &Tag<'a>, over: &Style<'a>, depth: usize) -> Result<usize, Error> {
        let group = matches!(t.name, b"g" | b"a" | b"svg" | b"switch");
        let shape = matches!(t.name, b"path" | b"rect" | b"circle" | b"ellipse" | b"line" | b"polyline" | b"polygon");
        if !group && !shape && t.name != b"use" || depth > MAX_DEPTH {
            return self.skip(t);
        }
        let (mut s, own) = self.style(t, over)?;
        if s.gone || own.alpha <= 0.0 {
            return self.skip(t);
        }
        s.alpha *= own.alpha;
        let cut = own.clip.is_some() || own.mask.is_some();
        let apart = cut || own.alpha < 1.0 && !(shape && matches!(s.stroke, Paint::None));
        if !apart || self.clipping {
            return self.inside(t, s, depth);
        } else if !self.raster.push() {
            // An opacity can do without.
            return if cut { self.no_layer() } else { self.inside(t, s, depth) };
        }
        let alpha = core::mem::replace(&mut s.alpha, 1.0);
        let end = self.inside(t, s, depth)?;
        // What a shape was: the marks may be in parts of its size.
        let place = if shape { bounds(self.outline.points()) } else { None };
        for (id, bright) in [(own.clip, false), (own.mask, true)] {
            let Some(mark) = id.map_or(Ok(None), |id| self.named(id))?.filter(|t| t.name == if bright { b"mask" as &[u8] } else { b"clipPath" }) else { continue };
            let mut m = s.m;
            if mark.attr(if bright { b"maskContentUnits" } else { b"clipPathUnits" }) == Some(b"objectBoundingBox") {
                let Some(place) = place else { continue };
                m = m.of(place);
            }
            if !self.raster.push() {
                return self.no_layer();
            }
            self.clipping = !bright;
            let (mut inner, own) = self.style(&mark, &Style { m, view: s.view, ..Style::FIRST })?;
            inner.alpha = own.alpha;
            self.children(&mark, &inner, depth)?;
            self.clipping = false;
            self.raster.mask(bright && !own.by_alpha)?;
        }
        self.raster.over(alpha)?;
        Ok(end)
    }

    fn no_layer(&mut self) -> Result<usize, Error> {
        self.short = true;
        Err(Error::TooBig)
    }

    /// Draws what is in `t`, an `svg` or `symbol`, in a box `w` x `h` big.
    fn boxed(&mut self, t: &Tag<'a>, mut s: Style<'a>, w: f64, h: f64, depth: usize) -> Result<usize, Error> {
        let window = self.raster.window;
        if !s.spill {
            self.raster.narrow(&s.m, w, h);
        }
        s.m = s.m.of(fit(t, w, h, &mut s.view));
        let end = self.children(t, &s, depth)?;
        self.raster.window = window;
        Ok(end)
    }

    /// Draws `t`, whose style is `s`, and what is in it; gives where it ends.
    fn inside(&mut self, t: &Tag<'a>, mut s: Style<'a>, depth: usize) -> Result<usize, Error> {
        let place = |name: &[u8], whole: f64| t.attr(name).and_then(|v| xml::length(v, whole));
        let [vw, vh] = s.view;
        if matches!(t.name, b"g" | b"a" | b"svg" | b"switch") {
            if t.name == b"svg" {
                let (w, h) = (place(b"width", vw).unwrap_or(vw), place(b"height", vh).unwrap_or(vh));
                s.m = s.m.of(Matrix::at(place(b"x", vw).unwrap_or(0.0), place(b"y", vh).unwrap_or(0.0)));
                return self.boxed(t, s, w, h, depth);
            }
            return self.children(t, &s, depth);
        }
        if t.name != b"use" {
            self.shape(t, &s)?;
            return self.skip(t);
        }
        if let Some(t) = t.href().map_or(Ok(None), |id| self.named(id))? {
            s.m = s.m.of(Matrix::at(place(b"x", vw).unwrap_or(0.0), place(b"y", vh).unwrap_or(0.0)));
            if t.name == b"symbol" {
                let (s, _) = self.style(&t, &s)?;
                let (w, h) = (place(b"width", vw).unwrap_or(vw), place(b"height", vh).unwrap_or(vh));
                self.boxed(&t, s, w, h, depth)?;
            } else {
                self.element(&t, &s, depth + 1)?;
            }
        }
        self.skip(t)
    }

    /// The element of this name.
    fn named(&mut self, id: &[u8]) -> Result<Option<Tag<'a>>, Error> {
        let at = xml::by_id(self.b, id);
        self.raster.spend(at.unwrap_or(self.b.len()) * 4)?;
        at.map_or(Ok(None), |at| self.tag(at))
    }

    fn shape(&mut self, t: &Tag<'a>, s: &Style<'a>) -> Result<(), Error> {
        if s.hidden || s.alpha <= 0.0 {
            return Ok(());
        }
        let [vw, vh] = s.view;
        let get = |name: &[u8], whole: f64| t.attr(name).and_then(|v| xml::length(v, whole));
        let (x, y) = (|name| get(name, vw).unwrap_or(0.0), |name| get(name, vh).unwrap_or(0.0));
        let o = &mut self.outline;
        o.clear();
        o.fine = s.m.stretch();
        let mut text = 0;
        match t.name {
            b"path" => {
                let d = t.attr(b"d").unwrap_or(b"");
                text = d.len();
                o.path(d)?;
            }
            b"rect" => {
                let (w, h) = (x(b"width"), y(b"height"));
                // One of them is for both.
                let (rx, ry) = (get(b"rx", vw), get(b"ry", vh));
                if w > 0.0 && h > 0.0 {
                    o.rect(x(b"x"), y(b"y"), w, h, rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0))?;
                }
            }
            b"circle" => {
                let r = get(b"r", s.across()).unwrap_or(0.0);
                if r > 0.0 {
                    o.ellipse(x(b"cx"), y(b"cy"), r, r)?;
                }
            }
            b"ellipse" => {
                let (rx, ry) = (get(b"rx", vw), get(b"ry", vh));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                if rx > 0.0 && ry > 0.0 {
                    o.ellipse(x(b"cx"), y(b"cy"), rx, ry)?;
                }
            }
            b"line" => {
                o.start([x(b"x1"), y(b"y1")])?;
                o.line([x(b"x2"), y(b"y2")])?;
                o.end(false)?;
            }
            _ => {
                let points = t.attr(b"points").unwrap_or(b"");
                text = points.len();
                let mut n = Numbers(points);
                let mut first = true;
                while let (Some(x), Some(y)) = (n.next(), n.next()) {
                    if first { o.start([x, y])? } else { o.line([x, y])? };
                    first = false;
                }
                o.end(t.name == b"polygon")?;
            }
        }
        let count = o.points().len();
        self.raster.spend(text * 32 + count * 64)?;
        if count == 0 {
            return Ok(());
        }
        if self.clipping {
            return self.raster.fill(self.outline.points(), &s.m, s.clip_rule, &Brush::Plain(!0));
        }
        if t.name != b"line" {
            self.paint(s.fill, s.fill_alpha, s, None)?;
        }
        if s.width > 0.0 {
            let mut dash = [0.0; 16];
            let (mut n, mut list) = (0, Numbers(s.dash));
            while let Some(v) = list.next().filter(|v| *v >= 0.0 && n < dash.len()) {
                dash[n] = v;
                n += 1;
                list.0 = list.0.strip_prefix(b"px").unwrap_or(list.0);
            }
            // An odd list is used twice.
            if n % 2 == 1 && n <= dash.len() / 2 {
                dash.copy_within(..n, n);
                n *= 2;
            }
            let pen = Pen { width: s.width, cap: s.cap, join: s.join, miter: s.miter, dash: &dash[..n & !1], start: s.dash_start };
            self.paint(s.stroke, s.stroke_alpha, s, Some(&pen))?;
        }
        Ok(())
    }

    /// Fills the shape with `paint`, or strokes it with `pen`.
    fn paint(&mut self, paint: Paint<'a>, alpha: f64, s: &Style<'a>, pen: Option<&Pen>) -> Result<(), Error> {
        let alpha = alpha * s.alpha;
        let plain = match paint {
            Paint::None => return Ok(()),
            Paint::Plain(c) => c,
            Paint::Current => s.colour,
            Paint::Named(id, other) => {
                let mut colours = [0; 256];
                if let Some(brush) = self.gradient(id, alpha, s, &mut colours)? {
                    return self.lay(&brush, s, pen);
                }
                match other {
                    Some(c) => c,
                    None => return Ok(()),
                }
            }
        };
        self.lay(&Brush::Plain(faded(plain, alpha)), s, pen)
    }

    /// The gradient `id` for the shape that is there now, if it is one; its
    /// colours go into `colours`.
    fn gradient<'c>(&mut self, id: &[u8], alpha: f64, s: &Style<'a>, colours: &'c mut [Color; 256]) -> Result<Option<Brush<'c>>, Error> {
        // It may take what it does not say from another, and so on.
        let mut from: [Option<Tag<'a>>; 6] = [None; 6];
        let mut next = Some(id);
        for t in &mut from {
            let Some(id) = next else { break };
            *t = self.named(id)?.filter(|t| matches!(t.name, b"linearGradient" | b"radialGradient"));
            self.raster.spend(t.map_or(0, |t| t.attrs.len() * 32))?;
            next = t.and_then(|t| t.href());
        }
        let Some(first) = from[0] else { return Ok(None) };
        let mut any = false;
        for t in from.iter().flatten() {
            any = self.stops(t, alpha, s, colours)?;
            if any {
                break;
            }
        }
        if !any {
            return Ok(Some(Brush::Plain(0)));
        }
        let get = |name: &[u8]| from.iter().flatten().find_map(|t| t.attr(name));
        let mut m = s.m;
        let own = get(b"gradientUnits") == Some(b"userSpaceOnUse");
        let [vw, vh] = if own { s.view } else { [1.0; 2] };
        if !own {
            // 0 to 1 is from one side of the shape to the other.
            m = m.of(bounds(self.outline.points()).unwrap_or(Matrix::SAME));
        }
        m = m.of(get(b"gradientTransform").map_or(Matrix::SAME, Matrix::read));
        let place = |name: &[u8], whole: f64, other: f64| get(name).and_then(|v| xml::length(v, whole)).unwrap_or(other);
        let focus = if first.name == b"linearGradient" {
            let (x, y) = (place(b"x1", vw, 0.0), place(b"y1", vh, 0.0));
            let (dx, dy) = (place(b"x2", vw, vw) - x, place(b"y2", vh, 0.0) - y);
            m = m.of(Matrix([dx, dy, -dy, dx, x, y]));
            None
        } else {
            let (x, y) = (place(b"cx", vw, vw / 2.0), place(b"cy", vh, vh / 2.0));
            let across = if own { s.across() } else { 1.0 };
            let r = place(b"r", across, across / 2.0);
            m = m.of(Matrix([r, 0.0, 0.0, r, x, y]));
            let f = if r > 0.0 { [(place(b"fx", vw, x) - x) / r, (place(b"fy", vh, y) - y) / r] } else { [0.0; 2] };
            // The focus must be inside.
            let far = length(f).max(0.99) / 0.99;
            Some([f[0] / far, f[1] / far])
        };
        let spread = match get(b"spreadMethod") {
            Some(b"repeat") => Spread::Repeat,
            Some(b"reflect") => Spread::Reflect,
            _ => Spread::Pad,
        };
        Ok(Some(match m.inverse() {
            Some(from) => Brush::Gradient { colours, from, spread, focus },
            None => Brush::Plain(colours[255]),
        }))
    }

    /// Makes the 256 steps between the stops in `t`; false if it has none.
    fn stops(&mut self, t: &Tag<'a>, alpha: f64, s: &Style<'a>, colours: &mut [Color; 256]) -> Result<bool, Error> {
        let mut at = t.end;
        let (mut i, mut last) = (0, None::<(f64, Color)>);
        while !t.empty {
            let Some(t) = self.tag(at)?.filter(|t| !t.closes) else { break };
            at = self.skip(&t)?;
            if t.name != b"stop" {
                continue;
            }
            // None is the colour of `color`.
            let (mut colour, mut current, mut own) = (Some(OPAQUE), s.colour, 1.0);
            self.said(&t, |name, v| match name {
                b"stop-color" => colour = if v.eq_ignore_ascii_case(b"currentcolor") { None } else { xml::colour(v).or(colour) },
                b"color" => current = xml::colour(v).unwrap_or(current),
                b"stop-opacity" => own = xml::length(v, 1.0).map_or(own, |v| v.clamp(0.0, 1.0)),
                _ => {}
            })?;
            let c = faded(colour.unwrap_or(current), own * alpha);
            let place = t.attr(b"offset").and_then(|v| xml::length(v, 1.0)).unwrap_or(0.0).clamp(0.0, 1.0);
            let (before, from) = last.unwrap_or((0.0, c));
            let place = place.max(before);
            while i < 256 && i as f64 / 255.0 < place {
                let part = ((i as f64 / 255.0 - before) / (place - before) * 256.0) as u32;
                let mix = |s: u32| ((from >> s & 0xFF) * (256 - part) + (c >> s & 0xFF) * part + 128 >> 8) << s;
                colours[i] = mix(24) | mix(16) | mix(8) | mix(0);
                i += 1;
            }
            last = Some((place, c));
        }
        if let Some((_, c)) = last {
            colours[i..].fill(c);
        }
        Ok(last.is_some())
    }

    fn lay(&mut self, brush: &Brush, s: &Style<'a>, pen: Option<&Pen>) -> Result<(), Error> {
        match pen {
            None => self.raster.fill(self.outline.points(), &s.m, s.rule, brush),
            Some(pen) => self.raster.stroke(self.outline.points(), &s.m, pen, brush),
        }
    }
}

/// What takes 0 to 1 from one side of the outlines to the other.
fn bounds(points: &[Point]) -> Option<Matrix> {
    let (mut min, mut max) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in points.iter().filter(|p| !p[0].is_nan()) {
        for k in 0..2 {
            (min[k], max[k]) = (min[k].min(p[k]), max[k].max(p[k]));
        }
    }
    (min[0] <= max[0]).then_some(Matrix([max[0] - min[0], 0.0, 0.0, max[1] - min[1], min[0], min[1]]))
}

fn faded(c: Color, alpha: f64) -> Color {
    (((c >> 24) as f64 * alpha + 0.5) as u32) << 24 | c & !OPAQUE
}
