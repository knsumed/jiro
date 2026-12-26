//! What is on the pages: text in arcane's letters, a picture as large as it
//! fits, or the test page.

use alloc::string::String;
use alloc::vec::Vec;

use jinxed::image;
use tabi::paint::{Canvas, Rect};

const WHITE: u32 = 0xFF_FFFF;
/// More than this is a mistake, not a text to print.
pub const PAGES_MAX: usize = 200;
const TAB: usize = 8;

/// The paper as it is drawn: its size and its dots an inch.
#[derive(Clone, Copy)]
pub struct Paper {
    pub w: i32,
    pub h: i32,
    pub dpi: i32,
}

impl Paper {
    /// Half an inch from each edge, where any printer reaches.
    fn inside(&self) -> Rect {
        let m = (self.dpi / 2).min(self.w.min(self.h) / 4);
        Rect::new(m, m, self.w - 2 * m, self.h - 2 * m)
    }

    /// Letters of an eighth of an inch and less: 12 or more in it.
    fn scale(&self) -> i32 {
        (self.dpi / 100).max(1)
    }

    fn cells(&self) -> (usize, usize) {
        let (r, s) = (self.inside(), self.scale());
        ((r.w / (8 * s)).max(1) as usize, (r.h / (17 * s)).max(1) as usize)
    }

    pub fn blank(&self) -> Vec<u32> {
        alloc::vec![WHITE; self.w as usize * self.h as usize]
    }
}

/// The lines of each page of `text`: cut where the paper ends, a new page at
/// a form feed.
pub fn pages(text: &str, p: &Paper) -> Vec<Vec<String>> {
    let (cols, rows) = p.cells();
    let mut all = alloc::vec![Vec::new()];
    for (i, sheet) in text.split('\u{c}').enumerate() {
        if i > 0 {
            all.push(Vec::new());
        }
        for l in sheet.lines() {
            let mut line = String::new();
            let mut n = 0;
            let mut add = |line: String| {
                if all.last().is_some_and(|p| p.len() == rows) {
                    all.push(Vec::new());
                }
                all.last_mut().into_iter().for_each(|p| p.push(line.clone()));
                // The one after the last says that there are too many.
                all.len() <= PAGES_MAX
            };
            for c in l.chars() {
                let k = if c == '\t' { TAB - n % TAB } else { 1 };
                if n + k > cols {
                    if !add(core::mem::take(&mut line)) {
                        return all;
                    }
                    n = 0;
                }
                (0..k).for_each(|_| line.push(if c.is_control() { ' ' } else { c }));
                n += k;
            }
            if !add(line) {
                return all;
            }
        }
    }
    all
}

pub fn text(lines: &[String], p: &Paper) -> Vec<u32> {
    let mut px = p.blank();
    let (r, s) = (p.inside(), p.scale());
    let mut c = Canvas::new(&mut px, p.w, p.h);
    for (i, l) in lines.iter().enumerate() {
        c.text(r.x, r.y + i as i32 * 17 * s, l, 0, s, false);
    }
    px
}

/// The picture `b`, turned if it is wide.
pub fn picture(b: &[u8], p: &Paper) -> Result<Vec<u32>, &'static str> {
    let r = p.inside();
    let i = image::info_filling(b, r.w.max(r.h) as u32, r.w.max(r.h) as u32).map_err(|e| e.message())?;
    // What a program's heap has, less the page and the file.
    if i.w as u64 * i.h as u64 * 4 + i.scratch as u64 > 120 << 20 {
        return Err(image::Error::TooBig.message());
    }
    let mut from = alloc::vec![0; i.w as usize * i.h as usize];
    image::decode(b, &i, &mut alloc::vec![0; i.scratch], &mut from).map_err(|e| e.message())?;
    let turned = i.w > i.h;
    let (w, h) = if turned { (i.h as usize, i.w as usize) } else { (i.w as usize, i.h as usize) };
    let (rw, rh) = (r.w as usize, r.h as usize);
    let (dw, dh) = if rw * h <= rh * w { (rw, (rw * h / w).max(1)) } else { ((rh * w / h).max(1), rh) };
    let mut px = p.blank();
    let (x0, y0) = (r.x as usize + (rw - dw) / 2, r.y as usize + (rh - dh) / 2);
    for y in 0..dh {
        let ys = image::span(y, dh, h, 0);
        for x in 0..dw {
            let xs = image::span(x, dw, w, 0);
            // A quarter turn to the right.
            let (xs, ys) = if turned { (ys, (w - xs.1, w - xs.0)) } else { (xs, ys) };
            px[(y0 + y) * p.w as usize + x0 + x] = image::average_over(&from, i.w as usize, xs, ys, WHITE) & WHITE;
        }
    }
    Ok(px)
}

/// The test page: a frame where printing begins, the printer's name, colours
/// and greys.
pub fn test(p: &Paper, lines: &[String]) -> Vec<u32> {
    let mut px = p.blank();
    let (r, s) = (p.inside(), p.scale());
    let mut c = Canvas::new(&mut px, p.w, p.h);
    c.fill(r, 0);
    c.fill(Rect::new(r.x + s, r.y + s, r.w - 2 * s, r.h - 2 * s), WHITE);
    c.text(r.x + 16 * s, r.y + 16 * s, "arcane", 0x48B4DC, 4 * s, true);
    for (i, l) in lines.iter().enumerate() {
        c.text(r.x + 16 * s, r.y + (96 + 20 * i as i32) * s, l, 0, s, false);
    }
    let w = (r.w - 32 * s) / 8;
    for (k, col) in [0x00FFFF, 0xFF00FF, 0xFFFF00, 0, 0xFF0000, 0x00FF00, 0x0000FF, 0x808080].into_iter().enumerate() {
        c.fill(Rect::new(r.x + 16 * s + k as i32 * w, r.y + 220 * s, w, 60 * s), col);
    }
    for k in 0..32 {
        c.fill(Rect::new(r.x + 16 * s + k * w / 4, r.y + 290 * s, w / 4, 40 * s), k as u32 * 8 * 0x10101);
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    const A4: Paper = Paper { w: 2480, h: 3508, dpi: 300 };

    #[test]
    fn a_text_is_cut_into_lines_and_pages() {
        let (cols, rows) = A4.cells();
        assert!(cols >= 80 && rows >= 55, "{cols} x {rows}");
        let long = "a".repeat(cols + 1) + "\n\tb\n\nc\x1b\u{c}d";
        let p = pages(&long, &A4);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0], [&"a".repeat(cols), "a", "        b", "", "c "]);
        assert_eq!(p[1], ["d"]);
        assert_eq!(pages(&"x\n".repeat(2 * rows + 1), &A4).iter().map(Vec::len).collect::<Vec<_>>(), [rows, rows, 1]);
        assert_eq!(pages(&"\u{c}".repeat(9999), &A4).len(), 10_000);
        assert_eq!(pages(&"x".repeat(1 << 21), &A4).len(), PAGES_MAX + 1);
        assert_eq!(pages("", &A4).len(), 1);
        let px = text(&p[1], &A4);
        assert!(px.contains(&0) && px.iter().all(|c| *c <= WHITE));
    }

    #[test]
    fn a_picture_fills_the_paper_and_a_wide_one_is_turned() {
        // 2 x 1: red, then blue.
        let bmp = |w: u32, h: u32, px: &[u8]| {
            let mut b = b"BM".to_vec();
            for n in [54 + px.len() as u32, 0, 54, 40, w, h, 1 | 24 << 16, 0, px.len() as u32, 0, 0, 0, 0] {
                b.extend(n.to_le_bytes());
            }
            b.extend(px);
            b
        };
        let small = Paper { w: 100, h: 200, dpi: 20 };
        let px = picture(&bmp(2, 1, &[0, 0, 255, 255, 0, 0, 0, 0]), &small).unwrap();
        let at = |x: usize, y: usize| px[y * 100 + x];
        assert_eq!((at(50, 40), at(50, 160), at(5, 100), at(50, 12)), (0xFF0000, 0x0000FF, WHITE, WHITE));
        assert!(picture(b"nothing", &small).is_err());
        assert!(test(&A4, &["a".into()]).contains(&0xFF00FF));
    }
}
