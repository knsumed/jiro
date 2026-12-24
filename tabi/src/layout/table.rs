//! Simple tables (columns sized from their cells' content, capped to the
//! table's width, colspan, no rowspan), and the measuring of content
//! widths that tables and inline-blocks need.

use alloc::vec;
use alloc::vec::Vec;

use super::*;
use crate::style::WhiteSpace;

/// At most this many columns; cells further right are left out.
const MAX_COLS: usize = 256;
const MAX_SPAN: usize = 64;
/// Wider than any page: "as wide as it likes".
const HUGE: i32 = 1 << 24;

#[derive(Clone, Copy, Debug)]
pub(super) struct CellPlan {
    node: NodeId,
    col: usize,
    span: usize,
}

#[derive(Clone, Debug)]
pub(super) struct RowPlan {
    node: Option<NodeId>,
    cells: Vec<CellPlan>,
    /// A caption: one cell over every column, not measured with them.
    caption: bool,
}

pub(super) struct Plan {
    rows: Vec<RowPlan>,
    cols: usize,
    spacing: i32,
    padding: Option<i32>,
}

pub(super) struct TableState {
    rows: Vec<RowPlan>,
    /// Column lefts from the table's content left, and widths.
    col_x: Vec<i32>,
    col_w: Vec<i32>,
    spacing: i32,
    padding: Option<i32>,
    x: i32,
    r: usize,
    c: usize,
    pub row_top: i32,
    pub row_h: i32,
    /// Background and border items of the row's cells, made as high as
    /// the row when it ends.
    pub cells: Vec<(Option<usize>, Option<usize>)>,
}

impl<'a> Engine<'a> {
    fn is_row(&self, n: NodeId) -> bool {
        self.dom.name(n) == Some("tr") || self.style(n).display == Display::TableRow
    }

    fn is_cell(&self, n: NodeId) -> bool {
        matches!(self.dom.name(n), Some("td") | Some("th")) || self.style(n).display == Display::TableCell
    }

    fn shown(&self, n: NodeId) -> bool {
        match self.dom.element(n) {
            Some(e) => self.style(n).display != Display::None && !skipped(e),
            None => false,
        }
    }

    /// The rows and cells of table `t`: rows are its `tr` children or those
    /// of its row groups (thead, tbody, tfoot, and any other element up to
    /// three levels down); cells outside a row make rows of their own.
    pub(super) fn plan(&self, t: NodeId) -> Plan {
        let dom = self.dom;
        let mut rows: Vec<RowPlan> = Vec::new();
        let mut caption = None;
        let mut loose: Vec<NodeId> = Vec::new();
        let mut stack: Vec<(NodeId, usize, u32)> = vec![(t, 0, 0)];
        while let Some((n, i, depth)) = stack.pop() {
            let Some(&c) = dom.children(n).get(i) else { continue };
            stack.push((n, i + 1, depth));
            if !self.shown(c) {
                continue;
            }
            if self.is_row(c) {
                if !loose.is_empty() {
                    rows.push(self.row(None, core::mem::take(&mut loose)));
                }
                let cells = dom.children(c).iter().copied().filter(|&k| self.shown(k) && self.is_cell(k)).collect();
                rows.push(self.row(Some(c), cells));
            } else if self.is_cell(c) {
                loose.push(c);
            } else if dom.name(c) == Some("caption") {
                caption = caption.or(Some(c));
            } else if depth < 3 && self.style(c).display != Display::Table {
                stack.push((c, 0, depth + 1));
            }
        }
        if !loose.is_empty() {
            rows.push(self.row(None, loose));
        }
        let cols = rows.iter().map(|r| r.cells.last().map(|c| c.col + c.span).unwrap_or(0)).max().unwrap_or(0);
        if let Some(c) = caption {
            rows.insert(0, RowPlan { node: None, cells: vec![CellPlan { node: c, col: 0, span: cols.max(1) }], caption: true });
        }
        let spacing = attr_int(dom.attr(t, "cellspacing")).unwrap_or(2).clamp(0, 64);
        let padding = attr_int(dom.attr(t, "cellpadding")).map(|p| p.clamp(0, 64));
        Plan { rows, cols: cols.max(1), spacing, padding }
    }

    fn row(&self, node: Option<NodeId>, cells: Vec<NodeId>) -> RowPlan {
        let mut out = Vec::new();
        let mut col = 0;
        for c in cells {
            let span = attr_int(self.dom.attr(c, "colspan")).unwrap_or(1).clamp(1, MAX_SPAN as i32) as usize;
            if col >= MAX_COLS {
                break;
            }
            let span = span.min(MAX_COLS - col);
            out.push(CellPlan { node: c, col, span });
            col += span;
        }
        RowPlan { node, cells: out, caption: false }
    }

    /// The style a cell is laid out with: the table's cellpadding, the
    /// row's background when the cell has none.
    fn cell_style(&self, cell: NodeId, row: Option<NodeId>, padding: Option<i32>) -> Style {
        let mut st = self.style(cell);
        if let Some(p) = padding {
            if st.padding.iter().all(|&q| q <= 1) {
                st.padding = [p; 4];
            }
        }
        if st.background.is_none() {
            if let Some(r) = row {
                st.background = self.style(r).background;
            }
        }
        st.display = Display::TableCell;
        st
    }

    /// The width a cell asks for with its width (style or attribute).
    fn cell_width(&self, cell: NodeId, st: &Style) -> Option<i32> {
        match st.width {
            Length::Px(w) => Some(w),
            Length::Auto => match attr_length(self.dom.attr(cell, "width")) {
                Some(Length::Px(w)) => Some(w),
                _ => None,
            },
            _ => None,
        }
    }

    /// Minimum and preferred widths of each column (cell padding and
    /// borders included).
    fn columns(&mut self, plan: &Plan, depth: u32) -> (Vec<i32>, Vec<i32>) {
        let n = plan.cols;
        let mut mins = vec![0; n];
        let mut maxs = vec![0; n];
        let mut spans = Vec::new();
        for row in plan.rows.iter().filter(|r| !r.caption) {
            for cell in &row.cells {
                let st = self.cell_style(cell.node, row.node, plan.padding);
                let extra = h_extras(&st);
                let (mut a, mut b) = match self.cell_width(cell.node, &st) {
                    Some(w) => {
                        let (a, _) = self.measure_content(cell.node, depth);
                        (a.max(w), w.max(a))
                    }
                    None => self.measure_content(cell.node, depth),
                };
                a = a.saturating_add(extra);
                b = b.saturating_add(extra);
                if cell.span == 1 {
                    mins[cell.col] = mins[cell.col].max(a);
                    maxs[cell.col] = maxs[cell.col].max(b);
                } else {
                    spans.push((cell.col, cell.span, a, b));
                }
            }
        }
        for (col, span, a, b) in spans {
            let gaps = plan.spacing * (span as i32 - 1);
            let have_min: i32 = mins[col..col + span].iter().sum::<i32>() + gaps;
            let have_max: i32 = maxs[col..col + span].iter().sum::<i32>() + gaps;
            if a > have_min {
                let more = (a - have_min) / span as i32 + 1;
                mins[col..col + span].iter_mut().for_each(|m| *m += more);
            }
            if b > have_max {
                let more = (b - have_max) / span as i32 + 1;
                maxs[col..col + span].iter_mut().for_each(|m| *m += more);
            }
        }
        for (a, b) in mins.iter_mut().zip(maxs.iter_mut()) {
            *a = (*a).min(HUGE);
            *b = (*b).max(*a).min(HUGE);
        }
        (mins, maxs)
    }

    /// Minimum (longest word) and preferred (no wrapping) widths of the
    /// content of `n`, padding and borders of `n` left out. Walks with a
    /// stack; nested tables and inline-blocks are measured by a recursive
    /// call, at most [`MAX_NESTED_MEASURE`] deep.
    pub(super) fn measure_content(&mut self, n: NodeId, depth: u32) -> (i32, i32) {
        let dom = self.dom;
        let (mut min, mut max, mut line) = (0i32, 0i32, 0i32);
        let mut extra = 0i32;
        enum Step {
            Kids(NodeId, usize),
            Close(i32),
        }
        let mut stack = vec![Step::Kids(n, 0)];
        while let Some(s) = stack.pop() {
            if self.budget == 0 {
                return (0, HUGE);
            }
            self.budget -= 1;
            let (p, i) = match s {
                Step::Close(e) => {
                    max = max.max(line + extra);
                    line = 0;
                    extra -= e;
                    continue;
                }
                Step::Kids(p, i) => (p, i),
            };
            let Some(&c) = dom.children(p).get(i) else { continue };
            stack.push(Step::Kids(p, i + 1));
            match &dom.node(c).kind {
                NodeKind::Text(t) => {
                    let st = self.style(p);
                    let cw = CELL_W * st.scale();
                    match st.white_space {
                        WhiteSpace::Pre => {
                            for (k, seg) in t.split('\n').enumerate() {
                                if k > 0 {
                                    max = max.max(line + extra);
                                    line = 0;
                                }
                                let w = inline::clean(seg).1.saturating_mul(cw);
                                line = line.saturating_add(w);
                                min = min.max(line + extra);
                            }
                        }
                        ws => {
                            let mut count = 0i32;
                            let mut words = 0i32;
                            for w in t.split_ascii_whitespace() {
                                let n = inline::clean(w).1;
                                min = min.max(n.saturating_mul(cw).saturating_add(extra));
                                count = count.saturating_add(n);
                                words += 1;
                            }
                            let lead = t.starts_with(|c: char| c.is_ascii_whitespace()) && line > 0;
                            let gaps = (words - 1).max(0) + lead as i32;
                            let w = count.saturating_add(gaps).saturating_mul(cw);
                            if ws == WhiteSpace::NoWrap {
                                min = min.max(w + extra);
                            }
                            line = line.saturating_add(w);
                            if words > 0 && t.ends_with(|c: char| c.is_ascii_whitespace()) {
                                line = line.saturating_add(cw);
                            }
                        }
                    }
                }
                NodeKind::Element(e) => {
                    let st = self.style(c);
                    if st.display == Display::None || skipped(e) {
                        continue;
                    }
                    let atomic = match e.name.as_str() {
                        "br" => {
                            max = max.max(line + extra);
                            line = 0;
                            continue;
                        }
                        "img" => Some(self.image_box(c, e, &st, None).map(|b| b.0).unwrap_or(0)),
                        "input" | "button" | "select" | "textarea" => {
                            Some(self.control_box(c, e, &st, None).map(|b| b.w + 2).unwrap_or(0))
                        }
                        _ => None,
                    };
                    if let Some(w) = atomic {
                        line = line.saturating_add(w);
                        min = min.max(w + extra);
                        continue;
                    }
                    let own = h_extras(&st) + margin_px(st.margin[LEFT]) + margin_px(st.margin[RIGHT]);
                    let fixed = match st.width {
                        Length::Px(w) => Some(w + own),
                        _ => None,
                    };
                    match st.display {
                        Display::Inline => {
                            line = line.saturating_add(own.max(0));
                            stack.push(Step::Kids(c, 0));
                        }
                        Display::InlineBlock => {
                            let (a, b) = match fixed {
                                Some(w) => (w, w),
                                None if depth < MAX_NESTED_MEASURE => {
                                    let (a, b) = self.measure_content(c, depth + 1);
                                    (a + own, b + own)
                                }
                                None => {
                                    stack.push(Step::Kids(c, 0));
                                    continue;
                                }
                            };
                            line = line.saturating_add(b);
                            min = min.max(a + extra);
                        }
                        Display::Table if depth < MAX_NESTED_MEASURE => {
                            max = max.max(line + extra);
                            line = 0;
                            let (a, b) = match fixed {
                                Some(w) => (w, w),
                                None => self.measure_table(c, depth + 1),
                            };
                            min = min.max(a + extra);
                            max = max.max(b + extra);
                        }
                        _ => {
                            max = max.max(line + extra);
                            line = 0;
                            if let Some(w) = fixed {
                                min = min.max(w + extra);
                                max = max.max(w + extra);
                            } else {
                                extra += own;
                                stack.push(Step::Close(own));
                                stack.push(Step::Kids(c, 0));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        max = max.max(line + extra).max(min);
        (min.clamp(0, HUGE), max.clamp(0, HUGE))
    }

    /// Minimum and preferred widths of table `t`'s border box.
    fn measure_table(&mut self, t: NodeId, depth: u32) -> (i32, i32) {
        let st = self.style(t);
        let plan = self.plan(t);
        let (mins, maxs) = self.columns(&plan, depth);
        let gaps = plan.spacing * (plan.cols as i32 + 1) + h_extras(&st);
        let sum = |v: &[i32]| v.iter().fold(0i32, |a, &b| a.saturating_add(b));
        (sum(&mins).saturating_add(gaps).min(HUGE), sum(&maxs).saturating_add(gaps).min(HUGE))
    }

    pub(super) fn begin_table(&mut self, n: NodeId, st: &Style) {
        let pi = self.cur();
        let cw = self.blocks[pi].w;
        let plan = self.plan(n);
        let (mins, maxs) = self.columns(&plan, 0);
        let ncols = plan.cols;
        let sp = plan.spacing;
        let gaps = sp * (ncols as i32 + 1);
        let extras = h_extras(st);
        let margins = margin_px(st.margin[LEFT]).saturating_add(margin_px(st.margin[RIGHT]));
        let wanted = match st.width {
            Length::Auto => attr_length(self.dom.attr(n, "width")),
            l => Some(l),
        };
        let target = wanted.map(|l| (l.resolve(cw, 0) - extras).max(0));
        let room = (target.unwrap_or(cw - margins - extras) - gaps).max(0);
        let col_w = distribute(&mins, &maxs, room, target.is_some());
        let mut col_x = Vec::with_capacity(ncols);
        let mut x = sp;
        for &w in &col_w {
            col_x.push(x);
            x += w + sp;
        }
        let content_w = match target {
            Some(t) => t.max(x),
            None => x,
        };
        let center = self.dom.attr(n, "align").map(|a| a.eq_ignore_ascii_case("center")).unwrap_or(false);
        let st = Style { width: Length::Auto, min_width: Length::Auto, max_width: Length::Auto, ..*st };
        self.begin_block(n, &st, Kind::Table, Some(content_w), center);
        let b = self.blocks.last_mut().unwrap();
        b.y = b.top;
        let (tx, top) = (b.x, b.top);
        self.tables.push(TableState {
            rows: plan.rows,
            col_x,
            col_w,
            spacing: sp,
            padding: plan.padding,
            x: tx,
            r: 0,
            c: 0,
            row_top: top + sp,
            row_h: 0,
            cells: Vec::new(),
        });
        self.table_depth += 1;
        self.tasks.push(Task::ExitBlock);
        self.tasks.push(Task::TableStep);
    }

    pub(super) fn table_step(&mut self) {
        if self.stop {
            return;
        }
        let Some(ts) = self.tables.last_mut() else { return };
        let Some(row) = ts.rows.get(ts.r) else { return };
        if ts.c >= row.cells.len() {
            let h = ts.row_h;
            let had_cells = !row.cells.is_empty();
            let cells = core::mem::take(&mut ts.cells);
            if had_cells {
                ts.row_top = ts.row_top.saturating_add(h + ts.spacing);
            }
            ts.r += 1;
            ts.c = 0;
            ts.row_h = 0;
            let over = ts.row_top > MAX_HEIGHT;
            for (bg, border) in cells {
                self.set_height(bg, h);
                self.set_height(border, h);
            }
            if over {
                self.cut();
                return;
            }
            self.tasks.push(Task::TableStep);
            return;
        }
        let cell = row.cells[ts.c];
        let row_node = row.node;
        ts.c += 1;
        let last = (cell.col + cell.span).min(ts.col_x.len());
        let x = ts.x + ts.col_x.get(cell.col).copied().unwrap_or(0);
        let w = match (ts.col_x.get(cell.col), last.checked_sub(1)) {
            (Some(&x0), Some(l)) if l >= cell.col => ts.col_x[l] + ts.col_w[l] - x0,
            _ => 0,
        };
        let y = ts.row_top;
        let padding = ts.padding;
        self.tasks.push(Task::TableStep);
        let st = self.cell_style(cell.node, row_node, padding);
        self.open_frame(cell.node, &st, Kind::Cell, x, y, w.max(0), None);
        self.tasks.push(Task::ExitBlock);
        self.tasks.push(Task::Kids(cell.node, 0));
    }
}

/// Column widths for `room` pixels: preferred widths when they fit (grown
/// to fill `room` when the table's width is set), else between minimum and
/// preferred, else the minimums scaled down to fit.
fn distribute(mins: &[i32], maxs: &[i32], room: i32, fill: bool) -> Vec<i32> {
    let sum = |v: &[i32]| v.iter().map(|&x| x as i64).sum::<i64>();
    let (smin, smax, room64) = (sum(mins), sum(maxs), room as i64);
    if smax <= room64 {
        let mut out: Vec<i32> = maxs.to_vec();
        if fill && !out.is_empty() {
            let extra = room64 - smax;
            if smax > 0 {
                for w in out.iter_mut() {
                    *w += (extra * *w as i64 / smax) as i32;
                }
            } else {
                let each = (extra / out.len() as i64) as i32;
                out.iter_mut().for_each(|w| *w += each);
            }
        }
        out
    } else if smin <= room64 {
        let spread = (smax - smin).max(1);
        mins.iter().zip(maxs).map(|(&a, &b)| a + ((b - a) as i64 * (room64 - smin) / spread) as i32).collect()
    } else {
        let smin = smin.max(1);
        mins.iter().map(|&a| (a as i64 * room64 / smin) as i32).collect()
    }
}

/// A side margin in pixels for measuring (auto and percentages count 0).
fn margin_px(l: Length) -> i32 {
    match l {
        Length::Px(p) => p,
        _ => 0,
    }
}
