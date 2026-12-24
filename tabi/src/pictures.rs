//! The pictures of a page: every `<img>`, in the kinds `jinxed::image`
//! reads. The browser fetches them one at a time once the page shows; each
//! is then kept at the size it is drawn (a photo is far larger), and made
//! again from its file when that size changes.

use alloc::vec::Vec;

use jinxed::image::{self, Info, Play};

use crate::dom::{Dom, NodeId};
use crate::layout::{Item, Page};
use crate::url::Url;

/// The most pictures of a page.
const MAX_PICTURES: usize = 100;
/// The most memory of the pictures of all tabs, with what decoding takes.
pub const MAX_BYTES: usize = 96 << 20;
/// The most a picture that moves takes; a larger one stands still.
const MAX_MOVING: usize = 16 << 20;

#[derive(Default)]
pub struct Pictures {
    list: Vec<Picture>,
    /// Which element shows which picture, in the elements' order.
    nodes: Vec<(NodeId, usize)>,
    /// The page was laid out, or a file came: sizes are to be looked at.
    pub changed: bool,
}

#[derive(Default)]
pub struct Picture {
    pub src: Source,
    state: State,
    file: Vec<u8>,
    natural: (i32, i32),
    /// The box `px` was made for.
    made_for: (i32, i32),
    px: Vec<u32>,
    w: usize,
    h: usize,
    moving: Option<Moving>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Web(Url),
    /// A file of arcane, for arcane's own pages.
    File(alloc::string::String),
    /// Inside the page (`data:`).
    Data(Vec<u8>),
}

impl Default for Source {
    fn default() -> Source {
        Source::Data(Vec::new())
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum State {
    #[default]
    Wanted,
    Here,
    Failed,
}

struct Moving {
    info: Info,
    play: Play,
    scratch: Vec<u8>,
    next: u64,
}

impl Pictures {
    /// The pictures of `dom`; `find` says where the one of an `src` is, or
    /// None for one that is not to be loaded.
    pub fn of(dom: &Dom, mut find: impl FnMut(NodeId, &str) -> Option<Source>) -> Pictures {
        let mut p = Pictures::default();
        for n in dom.elements_named("img") {
            let Some(src) = dom.attr(n, "src").map(str::trim).filter(|s| !s.is_empty()) else { continue };
            let Some(src) = data(src).or_else(|| find(n, src)) else { continue };
            let at = p.list.iter().position(|q| q.src == src).unwrap_or(p.list.len());
            if at == MAX_PICTURES {
                continue;
            }
            if at == p.list.len() {
                p.list.push(Picture { src, ..Picture::default() });
            }
            p.nodes.push((n, at));
        }
        p.nodes.sort_unstable();
        p
    }

    fn at(&self, n: NodeId) -> Option<usize> {
        self.nodes.binary_search_by_key(&n, |p| p.0).ok().map(|i| self.nodes[i].1)
    }

    /// How big the picture of `n` is, once known.
    pub fn size(&self, n: NodeId) -> Option<(i32, i32)> {
        self.at(n).map(|i| &self.list[i]).filter(|p| p.state == State::Here).map(|p| p.natural)
    }

    /// The pixels of `n` and their size.
    pub fn pixels(&self, n: NodeId) -> Option<(&[u32], usize, usize)> {
        self.at(n).map(|i| &self.list[i]).filter(|p| !p.px.is_empty()).map(|p| (&p.px[..], p.w, p.h))
    }

    pub fn bytes(&self) -> usize {
        let one = |p: &Picture| p.file.len() + p.px.len() * 4 + p.moving.as_ref().map_or(0, |m| m.scratch.len());
        self.list.iter().map(one).sum()
    }

    /// The first one still to be fetched.
    pub fn wanted(&self) -> Option<(usize, Source)> {
        self.list.iter().position(|p| p.state == State::Wanted).map(|i| (i, self.list[i].src.clone()))
    }

    /// The file of picture `i` came; its size, or why it is none.
    pub fn arrived(&mut self, i: usize, file: Vec<u8>) -> Result<(i32, i32), &'static str> {
        let p = &mut self.list[i];
        p.state = State::Failed;
        let info = image::info(&file).map_err(|e| e.message())?;
        (p.file, p.natural, p.state) = (file, (info.w as i32, info.h as i32), State::Here);
        self.changed = true;
        Ok(p.natural)
    }

    pub fn failed(&mut self, i: usize) {
        self.list[i].state = State::Failed;
    }

    /// Makes the pixels of one picture whose box on `page` is not the one
    /// they are for, in `room` bytes; false when all are right.
    pub fn make(&mut self, page: &Page, room: usize, now: u64) -> bool {
        if !self.changed {
            return false;
        }
        let mut boxes = alloc::vec![(0, 0); self.list.len()];
        for item in &page.items {
            if let Item::Image { w, h, node, .. } = item {
                if let Some(i) = self.at(*node) {
                    boxes[i] = (boxes[i].0.max(*w), boxes[i].1.max(*h));
                }
            }
        }
        for (p, b) in self.list.iter_mut().zip(boxes) {
            if p.state == State::Here && b != (0, 0) && b != p.made_for {
                p.made_for = b;
                if p.moving.is_none() && p.make(b, room, now).is_err() {
                    p.state = State::Failed;
                    (p.px, p.file) = Default::default();
                }
                return true;
            }
        }
        self.changed = false;
        false
    }

    /// Moves the pictures seen between the rows `top` and `bottom` of
    /// `page`; false if none changed.
    pub fn step(&mut self, page: &Page, top: i32, bottom: i32, now: u64) -> bool {
        if self.list.iter().all(|p| p.moving.as_ref().is_none_or(|m| now < m.next)) {
            return false;
        }
        let mut moved = false;
        for k in page.visible(top, bottom) {
            if let Item::Image { node, .. } = &page.items[k] {
                if let Some(i) = self.at(*node) {
                    moved |= self.list[i].step(now);
                }
            }
        }
        moved
    }
}

impl Picture {
    fn make(&mut self, (w, h): (i32, i32), room: usize, now: u64) -> Result<(), image::Error> {
        // The old pixels are in the way.
        self.px = Vec::new();
        let i = image::info_filling(&self.file, w as u32, h as u32)?;
        let bytes = i.w as usize * i.h as usize * 4;
        let need = i.scratch.saturating_add(bytes);
        if need > room {
            return Err(image::Error::TooBig);
        }
        let mut scratch = alloc::vec![0; i.scratch];
        let mut px = alloc::vec![0; bytes / 4];
        if i.moving && need <= MAX_MOVING {
            self.moving = Some(Moving { info: i, play: Play::default(), scratch, next: 0 });
            (self.px, self.w, self.h) = (px, i.w as usize, i.h as usize);
            return if self.step(now) { Ok(()) } else { Err(image::Error::Damaged) };
        }
        image::decode(&self.file, &i, &mut scratch, &mut px)?;
        (self.w, self.h) = ((w as usize).min(i.w as usize), (h as usize).min(i.h as usize));
        self.px = if bytes == self.w * self.h * 4 { px } else { shrink(&px, (i.w as usize, i.h as usize), (self.w, self.h)) };
        Ok(())
    }

    /// Makes the next frame if it is time. At the end, or at a damaged
    /// frame, the last one stays.
    fn step(&mut self, now: u64) -> bool {
        let Some(m) = self.moving.as_mut().filter(|m| now >= m.next) else { return false };
        match image::next(&self.file, &m.info, &mut m.play, &mut m.scratch, &mut self.px) {
            Ok(Some(ms)) => {
                m.next = now + ms as u64;
                true
            }
            _ => {
                m.next = u64::MAX;
                false
            }
        }
    }
}

/// `src` at `w` x `h`, which is not larger: averages, see-through pixels
/// counting less.
fn shrink(src: &[u32], (sw, sh): (usize, usize), (w, h): (usize, usize)) -> Vec<u32> {
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (y0, y1) = image::span(y, h, sh, 0);
        for x in 0..w {
            let (x0, x1) = image::span(x, w, sw, 0);
            let mut sum = [0u64; 4];
            for row in y0..y1 {
                for p in &src[row * sw + x0..row * sw + x1] {
                    let [a, rgb @ ..] = p.to_be_bytes();
                    sum[0] += a as u64;
                    (0..3).for_each(|i| sum[i + 1] += rgb[i] as u64 * a as u64);
                }
            }
            let (a, n) = (sum[0].max(1), ((y1 - y0) * (x1 - x0)) as u64);
            let c = |i: usize| ((sum[i] + a / 2) / a) as u32;
            out.push(((sum[0] + n / 2) / n) as u32 * (1 << 24) | c(1) << 16 | c(2) << 8 | c(3));
        }
    }
    out
}

/// What a `data:` address holds.
fn data(src: &str) -> Option<Source> {
    let rest = src.get(..5).filter(|s| s.eq_ignore_ascii_case("data:")).map(|_| &src[5..])?;
    let bytes = rest.split_once(',').and_then(|(kind, body)| {
        let body = crate::url::decoded(body);
        if !kind.to_ascii_lowercase().ends_with(";base64") {
            return Some(body);
        }
        // The "=" at the end may be missing.
        let mut text: Vec<u8> = body.into_iter().filter(|c| !c.is_ascii_whitespace() && *c != b'=').collect();
        text.resize(text.len().next_multiple_of(4), b'=');
        let mut out = alloc::vec![0; text.len() / 4 * 3];
        let n = jinxed::x509::pem::decode(&text, &mut out)?;
        out.truncate(n);
        Some(out)
    });
    // One that cannot be read is no address to fetch either.
    Some(Source::Data(bytes.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_inside_the_page() {
        let of = |s| match data(s) {
            Some(Source::Data(b)) => Some(b),
            _ => None,
        };
        assert_eq!(of("data:image/png;base64,YWJj"), Some(b"abc".to_vec()));
        assert_eq!(of("DATA:image/png;base64,YWI"), Some(b"ab".to_vec()));
        assert_eq!(of("data:image/svg+xml,%3Csvg%3E a"), Some(b"<svg> a".to_vec()));
        for bad in ["data:", "data:x", "data:;base64,*", "data:;base64,Y"] {
            assert_eq!(of(bad), Some(Vec::new()), "{bad}");
        }
        assert_eq!(of("a.png"), None);
        assert_eq!(of("d\u{e9}\u{e9}\u{e9}"), None);
    }

    #[test]
    fn shrinking_leaves_out_what_is_not_seen() {
        let px = [0xFF0000FF, 0x00FF0000, 0xFF0000FF, 0xFF0000FF, 0, 0, 0xFF000000, 0xFFFFFFFF];
        assert_eq!(shrink(&px, (4, 2), (2, 1)), [0x400000FF, 0xFF4040BF]);
        assert_eq!(shrink(&px, (4, 2), (4, 1))[0], 0x800000FF);
    }
}
