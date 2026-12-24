//! Inline formatting: text runs, line breaking, inline-blocks, images and
//! form controls as atomic boxes on a line.

use alloc::borrow::Cow;
use alloc::string::String;

use super::*;
use crate::style::WhiteSpace;

/// Characters with no width: soft hyphen, zero-width spaces and joiners,
/// direction marks, combining accents, controls.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{0}'..='\u{8}' | '\u{b}' | '\u{e}'..='\u{1f}' | '\u{7f}'..='\u{9f}'
        | '\u{ad}' | '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{feff}')
}

/// `s` without the invisible characters, and its length in characters.
pub(super) fn clean(s: &str) -> (Cow<'_, str>, i32) {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return (Cow::Borrowed(s), s.len().min(i32::MAX as usize) as i32);
    }
    let out: String = s.chars().filter(|&c| !invisible(c)).collect();
    let n = out.chars().count().min(i32::MAX as usize) as i32;
    (Cow::Owned(out), n)
}

/// The byte index after the first `n` characters of `s`.
fn char_index(s: &str, n: i32) -> usize {
    s.char_indices().nth(n.max(0) as usize).map(|(i, _)| i).unwrap_or(s.len())
}

/// What a form control shows and how big it is.
pub(super) struct ControlBox {
    pub kind: ControlKind,
    pub text: String,
    pub placeholder: bool,
    pub w: i32,
    pub h: i32,
}

/// At most `max` characters of `s`, whitespace collapsed.
fn collapsed(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (k, w) in s.split_ascii_whitespace().enumerate() {
        if k > 0 {
            out.push(' ');
        }
        out.push_str(w);
        if out.len() > max * 4 {
            break;
        }
    }
    let (c, n) = clean(&out);
    if n as usize > max {
        String::from(&c[..char_index(&c, max as i32)])
    } else {
        c.into_owned()
    }
}

impl<'a> Engine<'a> {
    fn key(&self, st: &Style) -> RunKey {
        let c = self.ctx.last().copied().unwrap_or(Ctx {
            link: NO_LINK,
            link_node: DOCUMENT,
            underline: false,
            strike: false,
            bg: None,
        });
        RunKey {
            color: st.color,
            scale: st.scale(),
            bold: st.bold,
            italic: st.italic,
            underline: c.underline || st.underline,
            strike: c.strike || st.strike,
            bg: c.bg,
            link: c.link,
            link_node: c.link_node,
            hidden: st.hidden,
        }
    }

    /// The text of a text node whose parent has style `st`.
    pub(super) fn add_text(&mut self, bi: usize, text: &str, st: &Style) {
        let key = self.key(st);
        if st.white_space == WhiteSpace::Pre {
            self.pre_text(bi, text, key);
            return;
        }
        let nowrap = st.white_space == WhiteSpace::NoWrap;
        if text.is_empty() {
            return;
        }
        let starts = text.as_bytes()[0].is_ascii_whitespace();
        let mut first = true;
        for w in text.split(|c: char| c.is_ascii_whitespace()) {
            if self.stop {
                return;
            }
            if w.is_empty() {
                continue;
            }
            if !first || starts {
                self.blocks[bi].line.pending_space = true;
            }
            first = false;
            self.word(bi, w, key, nowrap);
        }
        if text.as_bytes()[text.len() - 1].is_ascii_whitespace() {
            self.blocks[bi].line.pending_space = true;
        }
    }

    /// One word of collapsed text, after a space if one is pending.
    fn word(&mut self, bi: usize, w: &str, key: RunKey, nowrap: bool) {
        let (s, n) = clean(w);
        if n == 0 {
            return;
        }
        let cw = CELL_W * key.scale;
        let ww = n.saturating_mul(cw);
        let b = &self.blocks[bi];
        let has = b.line.has_content();
        let space = if b.line.pending_space && has { cw } else { 0 };
        if nowrap || b.line.x + space + ww <= b.w {
            self.append(bi, &s, n, key, space);
            return;
        }
        if has {
            self.close_line(bi);
        }
        self.place_breaking(bi, &s, n, key);
    }

    /// `s` (`n` characters) on the current line, cut wherever it reaches
    /// the right edge.
    fn place_breaking(&mut self, bi: usize, s: &str, n: i32, key: RunKey) {
        let cw = CELL_W * key.scale;
        let mut rest = s;
        let mut left = n;
        while left > 0 && !self.stop {
            let b = &self.blocks[bi];
            let min = if b.line.has_content() { 0 } else { 1 };
            let fit = ((b.w - b.line.x) / cw).max(min);
            if fit == 0 {
                self.close_line(bi);
                continue;
            }
            let take = fit.min(left);
            let cut = char_index(rest, take);
            self.append(bi, &rest[..cut], take, key, 0);
            rest = &rest[cut..];
            left -= take;
            if left > 0 {
                self.close_line(bi);
            }
        }
    }

    /// Adds `s` (`n` characters) to the line's open run, or starts a run.
    fn append(&mut self, bi: usize, s: &str, n: i32, key: RunKey, space: i32) {
        let w = n.saturating_mul(CELL_W * key.scale);
        let line = &mut self.blocks[bi].line;
        line.pending_space = false;
        if let Some(r) = &mut line.run {
            if r.key == key && r.x + r.w == line.x {
                if space > 0 {
                    r.text.push(' ');
                    r.w += space;
                }
                r.text.push_str(s);
                r.w = r.w.saturating_add(w);
                line.x = r.x + r.w;
                return;
            }
        }
        self.flush_run(bi);
        let line = &mut self.blocks[bi].line;
        let x = line.x + space;
        line.run = Some(Run { text: String::from(s), x, w, key });
        line.x = x.saturating_add(w);
    }

    /// Turns the open run of block `bi` into a piece of its line.
    pub(super) fn flush_run(&mut self, bi: usize) {
        let Some(run) = self.blocks[bi].line.run.take() else { return };
        let item0 = self.page.items.len();
        let hit0 = self.page.hits.len();
        let anc0 = self.page.anchors.len();
        let k = run.key;
        let lh = line_height(k.scale);
        if !k.hidden {
            if let Some(bg) = k.bg {
                self.push(Item::Rect { x: 0, y: 0, w: run.w, h: lh, color: bg });
            }
            self.push(Item::Text {
                x: 0,
                y: text_top(k.scale),
                text: run.text,
                color: k.color,
                scale: k.scale,
                bold: k.bold,
                italic: k.italic,
                underline: k.underline,
                strike: k.strike,
            });
            if k.link != NO_LINK {
                self.page.hits.push(HitBox { r: Rect::new(0, 0, run.w, lh), node: k.link_node, href: k.link, control: false });
            }
        }
        let piece = Piece {
            item0,
            item1: self.page.items.len(),
            hit0,
            hit1: self.page.hits.len(),
            anc0,
            anc1: anc0,
            x: run.x,
            w: run.w,
            h: lh,
        };
        self.blocks[bi].line.pieces.push(piece);
    }

    /// Preformatted text: spaces kept, a newline ends the line, a tab goes
    /// to the next multiple of 8 columns.
    fn pre_text(&mut self, bi: usize, text: &str, key: RunKey) {
        let cw = CELL_W * key.scale;
        for (k, seg) in text.split('\n').enumerate() {
            if self.stop {
                return;
            }
            if k > 0 {
                self.line_break(bi, key.scale);
            }
            let seg = seg.strip_suffix('\r').unwrap_or(seg);
            if seg.is_empty() {
                continue;
            }
            let (s, mut n) = clean(seg);
            let s = if s.contains('\t') {
                let mut col = self.blocks[bi].line.x / cw;
                let mut out = String::new();
                for c in s.chars() {
                    if c == '\t' {
                        let to = (col / 8 + 1) * 8;
                        while col < to {
                            out.push(' ');
                            col += 1;
                        }
                    } else {
                        out.push(c);
                        col += 1;
                    }
                }
                n = out.chars().count() as i32;
                Cow::Owned(out)
            } else {
                s
            };
            self.blocks[bi].line.pending_space = false;
            let b = &self.blocks[bi];
            if b.line.x + n.saturating_mul(cw) <= b.w {
                self.append(bi, &s, n, key, 0);
            } else {
                self.place_breaking(bi, &s, n, key);
            }
        }
    }

    /// `<br>`: ends the line; an empty line gets the height of a line.
    pub(super) fn line_break(&mut self, bi: usize, scale: i32) {
        self.flush_run(bi);
        let line = &mut self.blocks[bi].line;
        line.forced = line.forced.max(line_height(scale));
        self.close_line(bi);
    }

    /// Starts an atomic box `w` wide on the line of block `bi` (on a new
    /// line if it does not fit). Returns where its items, hit boxes and
    /// anchors start.
    fn begin_atomic(&mut self, bi: usize, w: i32) -> (usize, usize, usize) {
        self.flush_run(bi);
        let b = &self.blocks[bi];
        let has = b.line.has_content();
        let space = if b.line.pending_space && has { CELL_W } else { 0 };
        if has && b.line.x + space + w > b.w {
            self.close_line(bi);
        } else {
            self.blocks[bi].line.x += space;
        }
        self.blocks[bi].line.pending_space = false;
        (self.page.items.len(), self.page.hits.len(), self.page.anchors.len())
    }

    fn end_atomic(&mut self, bi: usize, start: (usize, usize, usize), w: i32, h: i32) {
        let line = &mut self.blocks[bi].line;
        let piece = Piece {
            item0: start.0,
            item1: self.page.items.len(),
            hit0: start.1,
            hit1: self.page.hits.len(),
            anc0: start.2,
            anc1: self.page.anchors.len(),
            x: line.x,
            w,
            h,
        };
        line.pieces.push(piece);
        line.x = line.x.saturating_add(w);
    }

    pub(super) fn begin_inline_block(&mut self, n: NodeId, st: &Style) {
        let pi = self.cur();
        let cw = self.blocks[pi].w;
        let width = if st.width == Length::Auto {
            // Shrink to fit: as wide as its content wants, at most the room left.
            let (min, max) = self.measure_content(n, 0);
            let room = cw - st.margin[LEFT].resolve(cw, 0) - st.margin[RIGHT].resolve(cw, 0) - h_extras(st);
            Some(min.max(room).min(max).max(0))
        } else {
            None
        };
        let st2 = Style { margin: [st.margin[0], margin_px(st.margin[1]), st.margin[2], margin_px(st.margin[3])], ..*st };
        let (ml, w, mr) = horizontal(&st2, cw, width, false);
        let mt = st.margin[TOP].resolve(cw, 0);
        let mb = st.margin[BOTTOM].resolve(cw, 0);
        let box_w = w + h_extras(st);
        let start = self.begin_atomic(pi, ml + box_w + mr);
        let kind = Kind::InlineBlock { item0: start.0, hit0: start.1, anc0: start.2, ml, mt, mr, mb };
        self.open_frame(n, st, kind, ml, mt, box_w, None);
        self.ib_depth += 1;
        self.tasks.push(Task::ExitBlock);
        self.tasks.push(Task::Kids(n, 0));
    }

    pub(super) fn finish_inline_block(&mut self, b: &Block, box_h: i32) {
        self.ib_depth = self.ib_depth.saturating_sub(1);
        let Kind::InlineBlock { item0, hit0, anc0, ml, mt, mr, mb } = b.kind else { return };
        let pi = self.cur();
        let h = (mt + box_h + mb).max(0);
        self.end_atomic(pi, (item0, hit0, anc0), ml + b.box_w + mr, h);
    }

    /// The box of an `<img>`: from its width/height (attributes or style),
    /// or its own once it came, at most the line's width `cw` (None when
    /// measuring: percentages then count as unset) and, until it came,
    /// 400x300; None when there is nothing to show (no size, no alt text).
    pub(super) fn image_box(&self, n: NodeId, e: &Element, st: &Style, cw: Option<i32>) -> Option<(i32, i32, String)> {
        let alt = collapsed(e.attr("alt").unwrap_or(""), 200);
        let resolve = |l: Length| match (l, cw) {
            (Length::Px(p), _) => Some(p),
            (Length::Percent(_), Some(cw)) => Some(l.resolve(cw, 0)),
            _ => None,
        };
        let len = |style: Length, attr: Option<&str>| match style {
            Length::Auto => attr_length(attr).and_then(resolve),
            l => resolve(l),
        };
        let w = len(st.width, e.attr("width"));
        let h = len(st.height, e.attr("height"));
        let alt_w = text_width(&alt, 1) + 8;
        let came = self.pictures.size(n);
        let scaled = |a: i32, of: i32, to: i32| (a as i64 * to as i64 / of.max(1) as i64).clamp(1, 100_000) as i32;
        let (mut w, mut h) = match (w, h) {
            (Some(w), Some(h)) => (w, h),
            (w, h) if came.is_some() => {
                let (nw, nh) = came.unwrap_or_default();
                (w.or(h.map(|h| scaled(h, nh, nw))).unwrap_or(nw), h.or(w.map(|w| scaled(w, nw, nh))).unwrap_or(nh))
            }
            (Some(w), None) => (w, if alt.is_empty() { w } else { 20 }),
            (None, Some(h)) => (if alt.is_empty() { h } else { alt_w }, h),
            (None, None) if alt.is_empty() => return None,
            (None, None) => (alt_w, 20),
        };
        let (most_w, most_h) = if came.is_some() { (i32::MAX, i32::MAX) } else { (400, 300) };
        let max_w = most_w.min(cw.unwrap_or(most_w).max(16));
        if w > max_w {
            h = (h as i64 * max_w as i64 / w.max(1) as i64) as i32;
            w = max_w;
        }
        if h > most_h {
            w = (w as i64 * most_h as i64 / h.max(1) as i64) as i32;
            h = most_h;
        }
        if w <= 0 || h <= 0 {
            return None;
        }
        Some((w, h, alt))
    }

    pub(super) fn image(&mut self, n: NodeId, e: &Element, st: &Style) {
        let bi = self.cur();
        let cw = self.blocks[bi].w;
        let Some((w, h, alt)) = self.image_box(n, e, st, Some(cw)) else {
            self.inline_anchor(bi, e);
            return;
        };
        let start = self.begin_atomic(bi, w);
        self.inline_anchor(bi, e);
        let anchors_end = self.page.anchors.len();
        if !st.hidden {
            self.push(Item::Image { x: 0, y: 0, w, h, alt, node: n });
            let c = self.ctx.last().copied();
            if let Some(c) = c.filter(|c| c.link != NO_LINK) {
                self.page.hits.push(HitBox { r: Rect::new(0, 0, w, h), node: c.link_node, href: c.link, control: false });
            }
        }
        // The anchor belongs to the line, not the piece.
        self.end_atomic(bi, (start.0, start.1, anchors_end), w, h);
    }

    /// What form control `n` shows, or None for hidden inputs. `cw`: the
    /// line's width (None when measuring: percentages count as unset).
    pub(super) fn control_box(&self, n: NodeId, e: &Element, st: &Style, cw: Option<i32>) -> Option<ControlBox> {
        let dom = self.dom;
        let value = e.attr("value");
        let placeholder = e.attr("placeholder").unwrap_or("");
        let field = |text: String, size: i32| {
            let placeholder_shown = text.is_empty() && !placeholder.is_empty();
            let text = if placeholder_shown { collapsed(placeholder, 200) } else { text };
            ControlBox { kind: ControlKind::Field, text, placeholder: placeholder_shown, w: size * CELL_W + 8, h: 24 }
        };
        let button = |text: String| {
            let w = (text_width(&text, 1) + 16).max(24);
            ControlBox { kind: ControlKind::Button, text, placeholder: false, w, h: 24 }
        };
        let mut b = match e.name.as_str() {
            "input" => {
                let ty = e.attr("type").unwrap_or("text").trim().to_ascii_lowercase();
                match ty.as_str() {
                    "hidden" => return None,
                    "checkbox" | "radio" => {
                        let checked = e.attr("checked").is_some();
                        let kind = if ty == "radio" { ControlKind::Radio { checked } } else { ControlKind::Checkbox { checked } };
                        ControlBox { kind, text: String::new(), placeholder: false, w: 14, h: 14 }
                    }
                    "submit" => button(collapsed(value.unwrap_or("Submit"), 100)),
                    "reset" => button(collapsed(value.unwrap_or("Reset"), 100)),
                    "button" => button(collapsed(value.unwrap_or(""), 100)),
                    "image" => button(collapsed(value.or(e.attr("alt")).unwrap_or("Submit"), 100)),
                    "file" => button(String::from("Choose file")),
                    _ => {
                        let size = attr_int(e.attr("size")).unwrap_or(20).clamp(1, 80);
                        let v = value.unwrap_or("");
                        let text = if ty == "password" {
                            "•".repeat(v.chars().count().min(200))
                        } else {
                            let (c, n) = clean(v);
                            if n > 1000 {
                                String::from(&c[..char_index(&c, 1000)])
                            } else {
                                c.into_owned()
                            }
                        };
                        field(text, size)
                    }
                }
            }
            "button" => {
                let text = match value {
                    Some(v) if dom.children(n).is_empty() => collapsed(v, 100),
                    _ => collapsed(&dom.text_content(n), 100),
                };
                button(text)
            }
            "select" => {
                let mut options = alloc::vec::Vec::new();
                let mut stack: alloc::vec::Vec<NodeId> = dom.children(n).iter().rev().copied().collect();
                let mut seen = 0;
                while let Some(c) = stack.pop() {
                    seen += 1;
                    if seen > 5000 {
                        break;
                    }
                    match dom.name(c) {
                        Some("option") => options.push(c),
                        Some("optgroup") => stack.extend(dom.children(c).iter().rev().copied()),
                        _ => {}
                    }
                }
                let label = |o: NodeId| match dom.attr(o, "label") {
                    Some(l) => collapsed(l, 60),
                    None => collapsed(&dom.text_content(o), 60),
                };
                let selected = options.iter().copied().find(|&o| dom.attr(o, "selected").is_some()).or(options.first().copied());
                let text = selected.map(label).unwrap_or_default();
                let widest = options.iter().take(200).map(|&o| text_width(&label(o), 1)).max().unwrap_or(0);
                ControlBox { kind: ControlKind::Select, text, placeholder: false, w: widest.max(32) + 28, h: 24 }
            }
            "textarea" => {
                let cols = attr_int(e.attr("cols")).unwrap_or(20).clamp(1, 120);
                let rows = attr_int(e.attr("rows")).unwrap_or(2).clamp(1, 40);
                let raw = match value {
                    Some(v) => String::from(v),
                    None => dom.text_content(n),
                };
                let raw = if raw.len() > 20_000 { String::from(&raw[..char_index(&raw, 5000)]) } else { raw };
                let mut b = field(String::new(), cols);
                if raw.is_empty() {
                    b.text = if placeholder.is_empty() { String::new() } else { collapsed(placeholder, 200) };
                    b.placeholder = !placeholder.is_empty();
                } else {
                    b.text = raw.split('\n').map(|l| clean(l.trim_end_matches('\r')).0.into_owned()).collect::<alloc::vec::Vec<_>>().join("\n");
                }
                b.kind = ControlKind::TextArea;
                b.h = rows * CELL_H + 6;
                b
            }
            _ => return None,
        };
        if !matches!(b.kind, ControlKind::Checkbox { .. } | ControlKind::Radio { .. }) {
            match (st.width, cw) {
                (Length::Px(w), _) => b.w = w + h_extras(st).min(16),
                (Length::Percent(_), Some(cw)) => b.w = st.width.resolve(cw, b.w) + h_extras(st).min(16),
                _ => {}
            }
            if let Length::Px(h) = st.height {
                b.h = h.clamp(8, 2000);
            }
            b.w = b.w.min(cw.unwrap_or(4096).max(24)).max(8);
        }
        Some(b)
    }

    pub(super) fn control(&mut self, n: NodeId, e: &Element, st: &Style) {
        let bi = self.cur();
        let cw = self.blocks[bi].w;
        let Some(cb) = self.control_box(n, e, st, Some(cw)) else { return };
        // One pixel apart from its neighbours, two above and below.
        let (w, h) = (cb.w + 2, cb.h + 4);
        let start = self.begin_atomic(bi, w);
        self.inline_anchor(bi, e);
        let anchors_end = self.page.anchors.len();
        if !st.hidden {
            self.push(Item::Control {
                x: 1,
                y: 2,
                w: cb.w,
                h: cb.h,
                kind: cb.kind,
                text: cb.text,
                placeholder: cb.placeholder,
                color: st.color,
                background: st.background,
                node: n,
            });
            let href = self.ctx.last().map(|c| c.link).unwrap_or(NO_LINK);
            self.page.hits.push(HitBox { r: Rect::new(1, 2, cb.w, cb.h), node: n, href, control: true });
        }
        self.end_atomic(bi, (start.0, start.1, anchors_end), w, h);
    }
}

/// Auto side margins of an inline-block count as 0.
fn margin_px(l: Length) -> Length {
    match l {
        Length::Auto => Length::Px(0),
        l => l,
    }
}
