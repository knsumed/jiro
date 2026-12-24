//! Layout: from a [`Dom`] and its computed styles to a [`Page`], a display
//! list of boxes and text runs in page coordinates (x right, y down, 0 at
//! the top of the page), ready for [`Page::paint`].
//!
//! - Block formatting: margins (adjoining vertical margins collapse),
//!   padding, borders, width / max-width / min-width, `margin: auto`
//!   centring, list markers.
//! - Inline formatting in the 8x16 font (16x32 at scale 2): white-space
//!   normal (collapsed, wrapped at spaces, words longer than the line cut),
//!   pre (kept, cut at the right edge), nowrap; `<br>`; text-align; every
//!   box of a line sits on the line's bottom; inline-block; images as
//!   framed boxes with their alt text; form controls showing their value.
//! - Simple tables: columns sized from their cells' content, capped to the
//!   table's width; colspan; no rowspan.
//!
//! The tree is walked with an explicit stack, never by recursion, so a
//! 10 000-deep tree cannot overflow a small stack (only measuring nested
//! tables and inline-blocks recurses, at most [`MAX_NESTED_MEASURE`] deep).
//! A page stops growing at [`MAX_HEIGHT`] pixels or [`MAX_ITEMS`] items
//! ([`Page::truncated`] says so).

use alloc::string::String;
use alloc::vec::Vec;

use crate::dom::{Dom, Element, NodeId, NodeKind, DOCUMENT};
use crate::font::{CELL_H, CELL_W};
use crate::paint::{text_width, Rect};
use crate::pictures::Pictures;
use crate::style::{Align, Display, Length, ListStyle, Style, BOTTOM, LEFT, RIGHT, TOP};

mod inline;
mod table;

/// A page is cut at this height, in pixels.
pub const MAX_HEIGHT: i32 = 200_000;
/// No more items are added after this many.
pub const MAX_ITEMS: usize = 200_000;
/// Inline-blocks inside more inline-blocks than this, or tables inside more
/// tables than this, are laid out as plain inline or block boxes.
pub const MAX_NESTED: u32 = 32;
/// Depth of the (recursive) measuring of nested tables and inline-blocks;
/// deeper ones are measured as if they were plain boxes.
pub const MAX_NESTED_MEASURE: u32 = 8;
/// Nodes visited to measure content widths, for the whole page.
const MEASURE_BUDGET: usize = 4_000_000;
/// Items taller than this are kept apart from the y-sorted index.
const TALL: i32 = 1024;
const NO_LINK: u32 = u32::MAX;

/// The height of a line of text at `scale` (1 or 2): the 16*scale cell and
/// 2*scale of leading above and below.
pub const fn line_height(scale: i32) -> i32 {
    20 * scale
}

/// Where a glyph cell starts below the top of its line.
const fn text_top(scale: i32) -> i32 {
    2 * scale
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlKind {
    /// Text, search, password (shown as bullets), email, ... fields.
    Field,
    /// submit, reset, button inputs and `<button>`.
    Button,
    Checkbox { checked: bool },
    Radio { checked: bool },
    /// Shows the selected option.
    Select,
    TextArea,
}

/// One thing to draw, in page coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Rect { x: i32, y: i32, w: i32, h: i32, color: u32 },
    /// Borders inside the box `x, y, w, h`, widths and colours in CSS
    /// order (top, right, bottom, left).
    Border { x: i32, y: i32, w: i32, h: i32, widths: [i32; 4], colors: [u32; 4] },
    /// `x, y` is the top-left of the first glyph cell.
    Text {
        x: i32,
        y: i32,
        text: String,
        color: u32,
        scale: i32,
        bold: bool,
        italic: bool,
        underline: bool,
        strike: bool,
    },
    /// The picture of `node`; without it, a framed box with its alt text.
    Image { x: i32, y: i32, w: i32, h: i32, alt: String, node: NodeId },
    /// A form control holding `text` (the value, the selected option, the
    /// button's label; a placeholder, greyed, when `placeholder`).
    Control {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        kind: ControlKind,
        text: String,
        placeholder: bool,
        color: u32,
        background: Option<u32>,
        node: NodeId,
    },
}

impl Item {
    /// The area the item may draw on.
    pub fn bounds(&self) -> Rect {
        match self {
            Item::Rect { x, y, w, h, .. }
            | Item::Border { x, y, w, h, .. }
            | Item::Image { x, y, w, h, .. }
            | Item::Control { x, y, w, h, .. } => Rect::new(*x, *y, *w, *h),
            Item::Text { x, y, text, scale, .. } => {
                // Bold and italic draw a few pixels past the cells.
                Rect::new(*x, *y, text_width(text, *scale) + 3 * scale, CELL_H * scale)
            }
        }
    }

    fn shift(&mut self, dx: i32, dy: i32) {
        match self {
            Item::Rect { x, y, .. }
            | Item::Border { x, y, .. }
            | Item::Text { x, y, .. }
            | Item::Image { x, y, .. }
            | Item::Control { x, y, .. } => {
                *x = x.saturating_add(dx);
                *y = y.saturating_add(dy);
            }
        }
    }
}

/// What is under a point of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The link (`<a>`) or the form control.
    pub node: NodeId,
    /// The href of the nearest `<a href>` at or above the point's box.
    pub link: Option<String>,
    /// A form control (input, button, select, textarea).
    pub control: bool,
}

#[derive(Clone, Copy, Debug)]
struct HitBox {
    r: Rect,
    node: NodeId,
    href: u32,
    control: bool,
}

/// A laid-out page.
#[derive(Clone, Debug, Default)]
pub struct Page {
    /// The width it was laid out for.
    pub width: i32,
    /// The height of the content (at most [`MAX_HEIGHT`]).
    pub height: i32,
    /// The canvas colour: the html element's background, else the body's,
    /// else white.
    pub background: u32,
    /// In painting order. After changing items, call [`Page::reindex`].
    pub items: Vec<Item>,
    /// True when the page was cut ([`MAX_HEIGHT`] or [`MAX_ITEMS`]).
    pub truncated: bool,
    hits: Vec<HitBox>,
    hrefs: Vec<String>,
    anchors: Vec<(String, i32)>,
    /// (top, item) of the items up to TALL high, sorted by top.
    order: Vec<(i32, u32)>,
    /// The taller items.
    tall: Vec<u32>,
}

impl Page {
    fn new(width: i32) -> Page {
        Page {
            width,
            height: 0,
            background: 0xffffff,
            items: Vec::new(),
            truncated: false,
            hits: Vec::new(),
            hrefs: Vec::new(),
            anchors: Vec::new(),
            order: Vec::new(),
            tall: Vec::new(),
        }
    }

    /// Rebuilds the index [`Page::paint`] uses to find the visible items.
    pub fn reindex(&mut self) {
        self.order.clear();
        self.tall.clear();
        for (k, item) in self.items.iter().enumerate() {
            let b = item.bounds();
            if b.h > TALL {
                self.tall.push(k as u32);
            } else {
                self.order.push((b.y, k as u32));
            }
        }
        self.order.sort_by_key(|&(y, k)| (y, k));
    }

    /// The indexes of the items meeting the rows `top..bottom`, in
    /// painting order.
    pub fn visible(&self, top: i32, bottom: i32) -> Vec<usize> {
        let mut out = Vec::new();
        let from = top.saturating_sub(TALL);
        let start = self.order.partition_point(|&(y, _)| y < from);
        for &(y, k) in &self.order[start..] {
            if y >= bottom {
                break;
            }
            if let Some(item) = self.items.get(k as usize) {
                if item.bounds().bottom() > top {
                    out.push(k as usize);
                }
            }
        }
        for &k in &self.tall {
            if let Some(item) = self.items.get(k as usize) {
                let b = item.bounds();
                if b.y < bottom && b.bottom() > top {
                    out.push(k as usize);
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// The link or form control at page point `x, y` (window point minus
    /// the page's origin, plus the scroll offset).
    pub fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let h = self.hits.iter().rev().find(|h| h.r.contains(x, y))?;
        Some(Hit {
            node: h.node,
            link: self.hrefs.get(h.href as usize).cloned(),
            control: h.control,
        })
    }

    /// The y of the element with `id=name`, or of `<a name=name>`.
    pub fn anchor(&self, name: &str) -> Option<i32> {
        self.anchors.iter().find(|(n, _)| n == name).map(|&(_, y)| y)
    }
}

/// Lays out `dom` (with `styles[node]` the computed style of each node; a
/// missing entry counts as the initial style) for a page `width` pixels
/// wide.
pub fn layout(dom: &Dom, styles: &[Style], width: i32) -> Page {
    layout_with(dom, styles, &Pictures::default(), width)
}

/// The same, with the sizes of the pictures that came.
pub fn layout_with(dom: &Dom, styles: &[Style], pictures: &Pictures, width: i32) -> Page {
    let width = width.clamp(CELL_W, 16384);
    let mut e = Engine {
        dom,
        styles,
        pictures,
        page: Page::new(width),
        blocks: Vec::new(),
        ctx: Vec::new(),
        tables: Vec::new(),
        tasks: Vec::new(),
        stop: false,
        budget: MEASURE_BUDGET,
        canvas_bg: None,
        ib_depth: 0,
        table_depth: 0,
        markers: 0,
    };
    e.run();
    e.page
}

#[derive(Clone, Copy, Debug)]
enum Task {
    /// Lay out the children of a node from this one on.
    Kids(NodeId, u32),
    ExitBlock,
    /// End of an inline element: its right margin, border and padding.
    ExitInline(i32),
    /// The next cell (or the end of a row) of the innermost table.
    TableStep,
}

/// What the text inside an element inherits for drawing.
#[derive(Clone, Copy, Debug)]
struct Ctx {
    link: u32,
    link_node: NodeId,
    underline: bool,
    strike: bool,
    /// Background of the inline elements around the text.
    bg: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Root,
    Normal,
    ListItem,
    /// Laid out at (0, 0) and moved into its parent's line when done.
    InlineBlock { item0: usize, hit0: usize, anc0: usize, ml: i32, mt: i32, mr: i32, mb: i32 },
    Cell,
    Table,
}

/// Text drawn the same way can share one run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RunKey {
    color: u32,
    scale: i32,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    bg: Option<u32>,
    link: u32,
    link_node: NodeId,
    hidden: bool,
}

#[derive(Clone, Debug)]
struct Run {
    text: String,
    x: i32,
    w: i32,
    key: RunKey,
}

/// A box of a line: items, hit boxes and anchors placed relative to the
/// piece's top-left, moved into place when the line is done.
#[derive(Clone, Copy, Debug)]
struct Piece {
    item0: usize,
    item1: usize,
    hit0: usize,
    hit1: usize,
    anc0: usize,
    anc1: usize,
    x: i32,
    w: i32,
    h: i32,
}

#[derive(Clone, Debug, Default)]
struct Line {
    pieces: Vec<Piece>,
    run: Option<Run>,
    /// Next x, from the content's left edge.
    x: i32,
    pending_space: bool,
    /// Height of a line ended by `<br>` or a newline in pre text.
    forced: i32,
    /// Anchors of inline elements on this line: they get its top.
    anchors: Vec<usize>,
}

impl Line {
    fn has_content(&self) -> bool {
        self.run.is_some() || !self.pieces.is_empty()
    }
}

#[derive(Clone, Debug)]
struct Marker {
    text: String,
    color: u32,
    scale: i32,
}

/// A box being laid out: the containing block of what is inside it.
#[derive(Clone, Debug)]
struct Block {
    node: NodeId,
    kind: Kind,
    style: Style,
    /// Border box.
    box_x: i32,
    box_y: i32,
    box_w: i32,
    /// Content box: left, width, top.
    x: i32,
    w: i32,
    top: i32,
    /// Where the next child goes (before `pending`).
    y: i32,
    /// Bottom margin of the last child, not added yet (it collapses with
    /// the next child's top margin).
    pending: i32,
    /// While nothing is in the box and its top has no border or padding:
    /// the margin just above, which a first child's top margin joins.
    top_collapse: Option<i32>,
    /// The parent's y before this box's top margin, and the margin it got:
    /// an empty box gives its margins back.
    y_before: i32,
    margin_in: i32,
    revertable: bool,
    mb: i32,
    bg_item: Option<usize>,
    border_item: Option<usize>,
    /// List items numbered so far (ol, ul).
    counter: i32,
    marker: Option<Marker>,
    line: Line,
}

struct Engine<'a> {
    dom: &'a Dom,
    styles: &'a [Style],
    pictures: &'a Pictures,
    page: Page,
    blocks: Vec<Block>,
    ctx: Vec<Ctx>,
    tables: Vec<table::TableState>,
    tasks: Vec<Task>,
    /// Set at a cap: the rest of the tree is skipped.
    stop: bool,
    budget: usize,
    /// The element whose background became the canvas's.
    canvas_bg: Option<NodeId>,
    ib_depth: u32,
    table_depth: u32,
    /// List markers waiting for their first line.
    markers: usize,
}

/// Elements never drawn, whatever their style says: metadata, scripts,
/// and embedded content tabi does not show (whose fallback content a
/// browser that has them does not show either).
fn never_drawn(name: &str) -> bool {
    matches!(
        name,
        "head" | "script" | "style" | "title" | "template" | "meta" | "link" | "base"
            | "svg" | "iframe" | "video" | "audio" | "canvas" | "object" | "embed"
            | "noembed" | "noframes" | "datalist" | "area" | "param" | "source" | "track"
            | "col" | "colgroup"
    )
}

/// `never_drawn`, or hidden by an attribute (`hidden`, a closed dialog).
fn skipped(e: &Element) -> bool {
    never_drawn(&e.name) || e.attr("hidden").is_some() || (e.name == "dialog" && e.attr("open").is_none())
}

/// Two adjoining vertical margins as one.
fn collapse(a: i32, b: i32) -> i32 {
    if a >= 0 && b >= 0 {
        a.max(b)
    } else if a < 0 && b < 0 {
        a.min(b)
    } else {
        a + b
    }
}

/// A presentational length attribute: "120" or "50%".
fn attr_length(v: Option<&str>) -> Option<Length> {
    let v = v?.trim();
    let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).take(6).collect();
    let n: i32 = digits.parse().ok()?;
    if v[digits.len()..].trim_start().starts_with('%') {
        Some(Length::Percent(n.min(1000) * 100))
    } else {
        Some(Length::Px(n))
    }
}

fn attr_int(v: Option<&str>) -> Option<i32> {
    let v = v?.trim();
    let (neg, v) = match v.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, v),
    };
    let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).take(9).collect();
    let n: i32 = digits.parse().ok()?;
    Some(if neg { -n } else { n })
}

/// Horizontal border and padding of a style.
fn h_extras(st: &Style) -> i32 {
    st.padding[LEFT] + st.padding[RIGHT] + st.border_width[LEFT] + st.border_width[RIGHT]
}

/// The left margin, content width and right margin of a block box in a
/// containing block `cw` wide. `width`: a width decided by the caller
/// (tables) instead of the style's. `center`: both margins auto.
fn horizontal(st: &Style, cw: i32, width: Option<i32>, center: bool) -> (i32, i32, i32) {
    let ml_auto = center || st.margin[LEFT] == Length::Auto;
    let mr_auto = center || st.margin[RIGHT] == Length::Auto;
    let mut ml = if ml_auto { 0 } else { st.margin[LEFT].resolve(cw, 0) };
    let mut mr = if mr_auto { 0 } else { st.margin[RIGHT].resolve(cw, 0) };
    let extras = h_extras(st);
    let mut w = match (width, st.width) {
        (Some(w), _) => w,
        (None, Length::Auto) => cw - ml - mr - extras,
        (None, l) => l.resolve(cw, 0),
    };
    if st.max_width != Length::Auto {
        w = w.min(st.max_width.resolve(cw, i32::MAX));
    }
    if st.min_width != Length::Auto {
        w = w.max(st.min_width.resolve(cw, 0));
    }
    let w = w.max(0);
    let free = cw - ml - mr - extras - w;
    if free > 0 {
        if ml_auto && mr_auto {
            ml += free / 2;
            mr += free - free / 2;
        } else if ml_auto {
            ml += free;
        } else if mr_auto {
            mr += free;
        }
    }
    (ml, w, mr)
}

impl<'a> Engine<'a> {
    /// The style of `n`, its lengths clamped so that no sum overflows.
    fn style(&self, n: NodeId) -> Style {
        let mut st = self.styles.get(n as usize).copied().unwrap_or(Style::INITIAL);
        let len = |l: Length, lo: i32| match l {
            Length::Px(p) => Length::Px(p.clamp(lo, 100_000)),
            Length::Percent(p) => Length::Percent(p.clamp(lo.max(-100) * 100, 100_000)),
            Length::Auto => Length::Auto,
        };
        st.margin = st.margin.map(|m| len(m, -10_000));
        st.padding = st.padding.map(|p| p.clamp(0, 10_000));
        st.border_width = st.border_width.map(|b| b.clamp(0, 1000));
        st.width = len(st.width, 0);
        st.max_width = len(st.max_width, 0);
        st.min_width = len(st.min_width, 0);
        st.height = len(st.height, 0);
        st
    }

    fn cur(&self) -> usize {
        self.blocks.len() - 1
    }

    /// Adds an item unless the page is full.
    fn push(&mut self, item: Item) -> Option<usize> {
        if self.page.items.len() >= MAX_ITEMS {
            self.cut();
            return None;
        }
        self.page.items.push(item);
        Some(self.page.items.len() - 1)
    }

    fn cut(&mut self) {
        self.stop = true;
        self.page.truncated = true;
    }

    fn run(&mut self) {
        let root_style = Style { display: Display::Block, ..Style::INITIAL };
        let w = self.page.width;
        self.blocks.push(Block {
            node: DOCUMENT,
            kind: Kind::Root,
            style: root_style,
            box_x: 0,
            box_y: 0,
            box_w: w,
            x: 0,
            w,
            top: 0,
            y: 0,
            pending: 0,
            top_collapse: None,
            y_before: 0,
            margin_in: 0,
            revertable: false,
            mb: 0,
            bg_item: None,
            border_item: None,
            counter: 0,
            marker: None,
            line: Line::default(),
        });
        self.ctx.push(Ctx { link: NO_LINK, link_node: DOCUMENT, underline: false, strike: false, bg: None });
        self.canvas_background();
        self.tasks.push(Task::Kids(DOCUMENT, 0));
        while let Some(t) = self.tasks.pop() {
            match t {
                Task::Kids(n, i) => {
                    if self.stop {
                        continue;
                    }
                    let kids = self.dom.children(n);
                    if let Some(&c) = kids.get(i as usize) {
                        self.tasks.push(Task::Kids(n, i + 1));
                        self.enter(c);
                    }
                }
                Task::ExitBlock => self.end_block(),
                Task::ExitInline(right) => {
                    self.ctx.pop();
                    let bi = self.cur();
                    self.blocks[bi].line.x += right;
                }
                Task::TableStep => self.table_step(),
            }
        }
        self.close_line(0);
        let root = &self.blocks[0];
        let h = root.y + root.pending.max(0);
        if h > MAX_HEIGHT {
            self.page.truncated = true;
        }
        self.page.height = h.clamp(0, MAX_HEIGHT);
        self.page.reindex();
    }

    /// CSS paints the root's background (or else the body's) on the whole
    /// canvas.
    fn canvas_background(&mut self) {
        let dom = self.dom;
        let Some(&html) = dom.children(DOCUMENT).iter().find(|&&c| dom.element(c).is_some()) else {
            return;
        };
        if let Some(bg) = self.style(html).background {
            self.page.background = bg;
            self.canvas_bg = Some(html);
            return;
        }
        let body = dom.children(html).iter().copied().find(|&c| dom.name(c) == Some("body"));
        if let Some(body) = body {
            if let Some(bg) = self.style(body).background {
                self.page.background = bg;
                self.canvas_bg = Some(body);
            }
        }
    }

    fn enter(&mut self, n: NodeId) {
        let dom = self.dom;
        match &dom.node(n).kind {
            NodeKind::Text(t) => {
                let st = match dom.parent(n) {
                    Some(p) => self.style(p),
                    None => Style::INITIAL,
                };
                let bi = self.cur();
                self.add_text(bi, t, &st);
            }
            NodeKind::Element(e) => self.element(n, e),
            _ => {}
        }
    }

    fn element(&mut self, n: NodeId, e: &Element) {
        let st = self.style(n);
        if st.display == Display::None || skipped(e) {
            return;
        }
        match e.name.as_str() {
            "br" => {
                let bi = self.cur();
                self.inline_anchor(bi, e);
                self.line_break(bi, st.scale());
                return;
            }
            "img" => {
                self.image(n, e, &st);
                return;
            }
            "input" | "button" | "select" | "textarea" => {
                self.control(n, e, &st);
                return;
            }
            _ => {}
        }
        match st.display {
            Display::Inline => self.begin_inline(n, e, &st),
            Display::InlineBlock if self.ib_depth < MAX_NESTED => self.begin_inline_block(n, &st),
            Display::InlineBlock => self.begin_inline(n, e, &st),
            Display::Table if self.table_depth < MAX_NESTED => self.begin_table(n, &st),
            Display::ListItem => {
                self.begin_block(n, &st, Kind::ListItem, None, false);
                self.tasks.push(Task::ExitBlock);
                self.tasks.push(Task::Kids(n, 0));
            }
            _ => {
                self.begin_block(n, &st, Kind::Normal, None, false);
                self.tasks.push(Task::ExitBlock);
                self.tasks.push(Task::Kids(n, 0));
            }
        }
    }

    /// The context of an element's content.
    fn child_ctx(&mut self, n: NodeId, st: &Style, inline: bool) -> Ctx {
        let mut c = *self.ctx.last().unwrap_or(&Ctx {
            link: NO_LINK,
            link_node: DOCUMENT,
            underline: false,
            strike: false,
            bg: None,
        });
        c.underline |= st.underline;
        c.strike |= st.strike;
        if inline {
            if st.background.is_some() && !st.hidden {
                c.bg = st.background;
            }
        } else {
            c.bg = None;
        }
        if self.dom.name(n) == Some("a") {
            if let Some(href) = self.dom.attr(n, "href") {
                self.page.hrefs.push(String::from(href.trim()));
                c.link = (self.page.hrefs.len() - 1) as u32;
                c.link_node = n;
            }
        }
        c
    }

    /// The name an element can be jumped to by.
    fn anchor_name(e: &Element) -> Option<&str> {
        e.id().filter(|s| !s.is_empty()).or_else(|| if e.name == "a" { e.attr("name") } else { None })
    }

    /// An anchor on the current line of block `bi` (its y is set when the
    /// line is done).
    fn inline_anchor(&mut self, bi: usize, e: &Element) {
        if let Some(name) = Self::anchor_name(e) {
            self.page.anchors.push((String::from(name), 0));
            let k = self.page.anchors.len() - 1;
            self.blocks[bi].line.anchors.push(k);
        }
    }

    fn begin_inline(&mut self, n: NodeId, e: &Element, st: &Style) {
        let bi = self.cur();
        let c = self.child_ctx(n, st, true);
        self.ctx.push(c);
        self.inline_anchor(bi, e);
        let cw = self.blocks[bi].w;
        let left = st.margin[LEFT].resolve(cw, 0) + st.padding[LEFT] + st.border_width[LEFT];
        let right = st.margin[RIGHT].resolve(cw, 0) + st.padding[RIGHT] + st.border_width[RIGHT];
        self.blocks[bi].line.x += left.clamp(0, 512);
        self.tasks.push(Task::ExitInline(right.clamp(0, 512)));
        self.tasks.push(Task::Kids(n, 0));
    }

    /// Starts a block box `n` in the current block: ends the current line,
    /// collapses margins, pushes the box. The caller pushes the tasks.
    fn begin_block(&mut self, n: NodeId, st: &Style, kind: Kind, width: Option<i32>, center: bool) {
        let pi = self.cur();
        self.close_line(pi);
        let cw = self.blocks[pi].w;
        let (ml, w, _mr) = horizontal(st, cw, width, center);
        let mt = match st.margin[TOP] {
            Length::Auto => 0,
            l => l.resolve(cw, 0),
        };
        let mb = match st.margin[BOTTOM] {
            Length::Auto => 0,
            l => l.resolve(cw, 0),
        };
        let p = &mut self.blocks[pi];
        let y_before = p.y;
        let (applied, combined, revertable) = match p.top_collapse {
            Some(c) => {
                let comb = collapse(c, mt);
                (comb - c, comb, false)
            }
            None => {
                let comb = collapse(p.pending, mt);
                (comb, comb, true)
            }
        };
        p.y += applied;
        p.pending = 0;
        p.top_collapse = None;
        let box_y = p.y;
        let box_x = p.x + ml;
        let box_w = w + h_extras(st);
        let own_collapse = if st.border_width[TOP] == 0 && st.padding[TOP] == 0 && matches!(kind, Kind::Normal | Kind::ListItem) {
            Some(combined)
        } else {
            None
        };
        self.open_frame(n, st, kind, box_x, box_y, box_w, own_collapse);
        let b = self.blocks.last_mut().unwrap();
        b.y_before = y_before;
        b.margin_in = combined;
        b.revertable = revertable;
        b.mb = mb;
        if kind == Kind::ListItem {
            self.list_marker(pi, n, st);
        }
    }

    /// Pushes the frame of a box whose border box starts at `box_x, box_y`
    /// and is `box_w` wide; draws (later) its background and borders.
    #[allow(clippy::too_many_arguments)]
    fn open_frame(&mut self, n: NodeId, st: &Style, kind: Kind, box_x: i32, box_y: i32, box_w: i32, top_collapse: Option<i32>) {
        let x = box_x + st.border_width[LEFT] + st.padding[LEFT];
        let w = (box_w - h_extras(st)).max(0);
        let top = box_y + st.border_width[TOP] + st.padding[TOP];
        let draw = !st.hidden;
        let bg_item = match st.background {
            Some(color) if draw && Some(n) != self.canvas_bg => self.push(Item::Rect { x: box_x, y: box_y, w: box_w, h: 0, color }),
            _ => None,
        };
        let border_item = if draw && st.border_width.iter().any(|&b| b > 0) {
            self.push(Item::Border {
                x: box_x,
                y: box_y,
                w: box_w,
                h: 0,
                widths: st.border_width.map(|b| b.max(0)),
                colors: st.border_color,
            })
        } else {
            None
        };
        if let Some(e) = self.dom.element(n) {
            if let Some(name) = Self::anchor_name(e) {
                self.page.anchors.push((String::from(name), box_y));
            }
        }
        let c = self.child_ctx(n, st, false);
        self.ctx.push(c);
        let counter = if self.dom.name(n) == Some("ol") {
            attr_int(self.dom.attr(n, "start")).unwrap_or(1).saturating_sub(1)
        } else {
            0
        };
        self.blocks.push(Block {
            node: n,
            kind,
            style: *st,
            box_x,
            box_y,
            box_w,
            x,
            w,
            top,
            y: top,
            pending: 0,
            top_collapse,
            y_before: box_y,
            margin_in: 0,
            revertable: false,
            mb: 0,
            bg_item,
            border_item,
            counter,
            marker: None,
            line: Line::default(),
        });
    }

    /// The marker of list item `n` (now on top of the stack), numbered in
    /// its parent box `pi`.
    fn list_marker(&mut self, pi: usize, n: NodeId, st: &Style) {
        let p = &mut self.blocks[pi];
        p.counter = match attr_int(self.dom.attr(n, "value")) {
            Some(v) => v,
            None => p.counter.saturating_add(1),
        };
        let num = p.counter;
        let text = match st.list_style {
            ListStyle::None => return,
            ListStyle::Disc => String::from("•"),
            ListStyle::Circle => String::from("◦"),
            ListStyle::Square => String::from("▪"),
            ListStyle::Decimal => alloc::format!("{num}."),
        };
        if st.hidden {
            return;
        }
        self.blocks.last_mut().unwrap().marker = Some(Marker { text, color: st.color, scale: st.scale() });
        self.markers += 1;
    }

    /// Draws the list markers waiting in block `bi` and the blocks around
    /// it (same coordinates) beside a line at `y`, `h` high.
    fn place_markers(&mut self, bi: usize, y: i32, h: i32) {
        let mut k = bi;
        for _ in 0..64 {
            if self.markers == 0 {
                return;
            }
            let b = &mut self.blocks[k];
            let (bx, kind) = (b.x, b.kind);
            if let Some(m) = b.marker.take() {
                self.markers -= 1;
                let cw = CELL_W * m.scale;
                let w = text_width(&m.text, m.scale);
                let x = bx - w - cw;
                let ty = y + h - line_height(m.scale) + text_top(m.scale);
                self.push(Item::Text {
                    x,
                    y: ty,
                    text: m.text,
                    color: m.color,
                    scale: m.scale,
                    bold: false,
                    italic: false,
                    underline: false,
                    strike: false,
                });
            }
            if !matches!(kind, Kind::Normal | Kind::ListItem) || k == 0 {
                return;
            }
            k -= 1;
        }
    }

    fn end_block(&mut self) {
        let bi = self.cur();
        if bi == 0 {
            return;
        }
        self.close_line(bi);
        if self.blocks[bi].marker.is_some() {
            let (top, scale) = (self.blocks[bi].top, self.blocks[bi].style.scale());
            self.place_markers(bi, top, line_height(scale));
        }
        if self.blocks[bi].kind == Kind::Table {
            if let Some(ts) = self.tables.pop() {
                self.table_depth = self.table_depth.saturating_sub(1);
                let b = &mut self.blocks[bi];
                b.y = b.y.max(ts.row_top + ts.row_h);
            }
        }
        let Some(b) = self.blocks.pop() else { return };
        self.ctx.pop();
        let st = &b.style;
        let (bt, bb) = (st.border_width[TOP], st.border_width[BOTTOM]);
        let (pt, pb) = (st.padding[TOP], st.padding[BOTTOM]);
        let mut content_h = b.y - b.top;
        let mut mb_out = b.mb;
        let collapsible = bb == 0 && pb == 0 && st.height == Length::Auto && matches!(b.kind, Kind::Normal | Kind::ListItem);
        if collapsible {
            mb_out = collapse(b.mb, b.pending);
        } else {
            content_h += b.pending;
        }
        if let Length::Px(h) = st.height {
            content_h = content_h.max(h.min(MAX_HEIGHT));
        }
        if content_h == 0 && bt + bb == 0 && self.dom.name(b.node) == Some("hr") && !st.hidden {
            // A rule with no style of its own: a thin grey line.
            self.push(Item::Rect { x: b.box_x, y: b.box_y, w: b.box_w, h: 1, color: 0x9a9a9a });
            self.push(Item::Rect { x: b.box_x, y: b.box_y + 1, w: b.box_w, h: 1, color: 0xdddddd });
            content_h = 2;
        }
        let content_h = content_h.max(0);
        let box_h = bt + pt + content_h + pb + bb;
        self.set_height(b.bg_item, box_h);
        self.set_height(b.border_item, box_h);
        match b.kind {
            Kind::InlineBlock { .. } => self.finish_inline_block(&b, box_h),
            Kind::Cell => {
                if let Some(ts) = self.tables.last_mut() {
                    ts.row_h = ts.row_h.max(box_h);
                    ts.cells.push((b.bg_item, b.border_item));
                }
            }
            _ => {
                let empty = content_h == 0 && bt + bb + pt + pb == 0 && st.height == Length::Auto;
                let p = self.blocks.last_mut().unwrap();
                if empty && b.revertable && b.kind != Kind::Table {
                    p.y = b.y_before;
                    p.pending = collapse(b.margin_in, mb_out);
                } else {
                    p.y = b.box_y.saturating_add(box_h);
                    p.pending = mb_out;
                }
                if p.y > MAX_HEIGHT {
                    self.cut();
                }
            }
        }
    }

    fn set_height(&mut self, item: Option<usize>, h: i32) {
        if let Some(k) = item {
            match self.page.items.get_mut(k) {
                Some(Item::Rect { h: ih, .. }) | Some(Item::Border { h: ih, .. }) => *ih = h,
                _ => {}
            }
        }
    }

    /// Moves the items, hit boxes and anchors of a piece by `dx, dy`.
    fn shift(&mut self, p: &Piece, dx: i32, dy: i32) {
        for it in &mut self.page.items[p.item0..p.item1] {
            it.shift(dx, dy);
        }
        for h in &mut self.page.hits[p.hit0..p.hit1] {
            h.r = h.r.offset(dx, dy);
        }
        for a in &mut self.page.anchors[p.anc0..p.anc1] {
            a.1 = a.1.saturating_add(dy);
        }
    }

    /// Ends the current line of block `bi`: places its pieces (aligned,
    /// on the line's bottom) and moves the block's y below it.
    fn close_line(&mut self, bi: usize) {
        self.flush_run(bi);
        let mut line = core::mem::take(&mut self.blocks[bi].line);
        if !line.pieces.is_empty() || line.forced > 0 {
            let b = &mut self.blocks[bi];
            b.y += b.pending;
            b.pending = 0;
            b.top_collapse = None;
            let h = line.pieces.iter().map(|p| p.h).max().unwrap_or(0).max(line.forced);
            let used = line.pieces.iter().map(|p| p.x + p.w).max().unwrap_or(0);
            let dx = match b.style.text_align {
                Align::Left => 0,
                Align::Center => (b.w - used) / 2,
                Align::Right => b.w - used,
            }
            .max(0);
            let (bx, by) = (b.x, b.y);
            for p in &line.pieces {
                self.shift(p, bx + p.x + dx, by + h - p.h);
            }
            for &a in &line.anchors {
                self.page.anchors[a].1 = by;
            }
            if self.markers > 0 {
                self.place_markers(bi, by, h);
            }
            let b = &mut self.blocks[bi];
            b.y = b.y.saturating_add(h);
            if b.y > MAX_HEIGHT {
                self.cut();
            }
        } else {
            let y = self.blocks[bi].y + self.blocks[bi].pending;
            for &a in &line.anchors {
                self.page.anchors[a].1 = y;
            }
        }
        line.pieces.clear();
        line.anchors.clear();
        line.run = None;
        line.x = 0;
        line.pending_space = false;
        line.forced = 0;
        self.blocks[bi].line = line;
    }
}

#[cfg(test)]
mod tests;
