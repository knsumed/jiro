//! A line of text being typed, with its cursor: a name, words to find.

use alloc::string::String;

use crate::{key, look, Canvas, Rect, CELL_H, CELL_W};

/// The most a field holds, in bytes.
const MAX: usize = 1000;

pub struct Field {
    pub text: String,
    /// In bytes, at a character's start.
    pub cursor: usize,
    /// The bytes before the cursor that what is typed takes the place of.
    chosen: usize,
}

/// Where the word before `at` starts, and where the next one does: Ctrl and
/// the arrows go there.
pub fn word_before(text: &str, at: usize) -> usize {
    let start = text[..at].trim_end_matches(|c: char| !c.is_alphanumeric());
    start.trim_end_matches(char::is_alphanumeric).len()
}

pub fn word_after(text: &str, at: usize) -> usize {
    let rest = text[at..].trim_start_matches(char::is_alphanumeric);
    text.len() - rest.trim_start_matches(|c: char| !c.is_alphanumeric()).len()
}

impl Field {
    /// Holds `text`, the cursor at its end.
    pub fn new(text: &str) -> Field {
        Field { text: String::from(text), cursor: text.len(), chosen: 0 }
    }

    /// Holds the path or name `text`, its last name chosen (without the
    /// extension, unless it is a folder's): typing gives another.
    pub fn renaming(text: &str, folder: bool) -> Field {
        let from = text.rfind('/').map_or(0, |i| i + 1);
        let to = text[from..].rfind('.').filter(|&i| i > 0 && !folder).map_or(text.len(), |i| from + i);
        Field { text: String::from(text), cursor: to, chosen: to - from }
    }

    fn drop_chosen(&mut self) -> bool {
        let from = self.cursor - core::mem::take(&mut self.chosen).min(self.cursor);
        let some = from < self.cursor;
        self.text.replace_range(from..self.cursor, "");
        self.cursor = from;
        some
    }

    fn insert(&mut self, s: &str) {
        self.drop_chosen();
        for c in s.chars().filter(|c| !c.is_control()) {
            if self.text.len() + c.len_utf8() > MAX {
                return;
            }
            self.text.insert(self.cursor, c);
            self.cursor += c.len_utf8();
        }
    }

    fn before(&self) -> usize {
        self.text[..self.cursor].chars().next_back().map_or(0, char::len_utf8)
    }

    fn after(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(0, char::len_utf8)
    }

    /// Characters, arrows (by words with Ctrl), Home, End, Backspace, Delete,
    /// and Ctrl+A, Ctrl+C, X (all of the text) and V. True if `k` was one of them: Enter, Tab and
    /// Escape are the app's.
    pub fn key(&mut self, k: u32) -> bool {
        const ALL: u32 = key::ctrl('a');
        const COPY: u32 = key::ctrl('c');
        const CUT: u32 = key::ctrl('x');
        const PASTE: u32 = key::ctrl('v');
        if matches!(k, key::LEFT | key::RIGHT | key::HOME | key::END) {
            self.chosen = 0;
        }
        let words = jrt::window::ctrl();
        match k {
            ALL => (self.cursor, self.chosen) = (self.text.len(), self.text.len()),
            key::LEFT if words => self.cursor = word_before(&self.text, self.cursor),
            key::RIGHT if words => self.cursor = word_after(&self.text, self.cursor),
            key::BACKSPACE | key::DELETE if self.drop_chosen() => {}
            key::LEFT => self.cursor -= self.before(),
            key::RIGHT => self.cursor += self.after(),
            key::HOME => self.cursor = 0,
            key::END => self.cursor = self.text.len(),
            key::BACKSPACE if self.cursor > 0 => {
                self.cursor -= self.before();
                self.text.remove(self.cursor);
            }
            key::DELETE if self.cursor < self.text.len() => {
                self.text.remove(self.cursor);
            }
            key::BACKSPACE | key::DELETE => {}
            COPY | CUT => {
                if jrt::sys::clip_set(&self.text) && k == CUT {
                    *self = Field::new("");
                }
            }
            PASTE => self.insert(&jrt::sys::clip_get().unwrap_or_default()),
            key::UP | key::DOWN | key::PAGE_UP | key::PAGE_DOWN => return false,
            _ if k < 0x20 => return false,
            _ => match char::from_u32(k) {
                Some(c) => self.insert(c.encode_utf8(&mut [0; 4])),
                None => return false,
            },
        }
        true
    }

    /// The characters left out before the first one shown in `r`, so that
    /// the cursor shows.
    fn skipped(&self, r: Rect) -> usize {
        let fit = ((r.w - 12) / CELL_W).max(1) as usize;
        (self.text[..self.cursor].chars().count() + 1).saturating_sub(fit)
    }

    /// A click at `x` in the field drawn in `r`: the cursor goes there.
    pub fn click(&mut self, x: i32, r: Rect) {
        self.chosen = 0;
        let n = self.skipped(r) + ((x - r.x - 6 + CELL_W / 2) / CELL_W).max(0) as usize;
        self.cursor = self.text.char_indices().nth(n).map_or(self.text.len(), |(i, _)| i);
    }

    /// Draws it in `r` (24 pixels high or more), with the cursor and an
    /// accent outline if it gets the keys.
    pub fn draw(&self, c: &mut Canvas, r: Rect, keys: bool, accent: u32) {
        if crate::ui::glass() {
            crate::ui::round(c, r, 7, if keys { accent } else { look::LINE }, 255);
            crate::ui::round(c, Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2), 6, crate::ui::mac::FIELD, 255);
        } else {
            c.fill(r, look::BLACK);
            c.frame(r, if keys { accent } else { look::LINE });
        }
        let old = c.clip;
        c.set_clip(Rect::new(r.x + 2, r.y, r.w - 4, r.h).intersect(old));
        let (skip, y) = (self.skipped(r), r.y + (r.h - CELL_H) / 2);
        let shown: String = self.text.chars().skip(skip).take((r.w / CELL_W) as usize).collect();
        let at = self.text[..self.cursor].chars().count() - skip;
        if keys && self.chosen > 0 {
            let n = self.text[self.cursor - self.chosen..self.cursor].chars().count().min(at) as i32;
            c.fill(Rect::new(r.x + 6 + (at as i32 - n) * CELL_W, y, n * CELL_W, CELL_H), look::LINE);
        }
        c.text(r.x + 6, y, &shown, look::TEXT, 1, false);
        if keys {
            c.fill(Rect::new(r.x + 6 + at as i32 * CELL_W, y, 1, CELL_H), look::TEXT);
        }
        c.set_clip(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_moving() {
        let mut f = Field::new("été.txt");
        f.cursor = f.text.find('.').unwrap();
        for k in ['s' as u32, key::LEFT, key::LEFT, key::BACKSPACE, key::HOME, key::DELETE, 'E' as u32, key::BACKSPACE, key::BACKSPACE] {
            assert!(f.key(k));
        }
        assert_eq!((f.text.as_str(), f.cursor), ("és.txt", 0));
        assert!(f.key(key::END) && f.key(key::RIGHT) && f.key(key::DELETE));
        assert_eq!(f.cursor, f.text.len());
        assert!(!f.key(key::ENTER) && !f.key(key::ESCAPE) && !f.key(key::UP));
        f.insert(&"é".repeat(MAX));
        assert!(f.text.len() <= MAX);
        f.insert("a\nb\u{1b}");
        assert!(!f.text.contains('\n'));
    }

    #[test]
    fn all_of_it_and_words() {
        let mut f = Field::new("un été, là");
        assert!(f.key(key::HOME) && f.key(key::ctrl('a')) && f.key('x' as u32));
        assert_eq!(f.text, "x");
        let t = "un été, là";
        assert_eq!((word_after(t, 0), word_after(t, 3), word_after(t, 10)), (3, 10, t.len()));
        assert_eq!((word_before(t, t.len()), word_before(t, 10), word_before(t, 5), word_before(t, 0)), (10, 3, 3, 0));
    }

    #[test]
    fn a_chosen_name_gives_way_to_what_is_typed() {
        let mut f = Field::renaming("/arcane/home/a.b.txt", false);
        assert!(f.key('é' as u32) && f.key('t' as u32));
        assert_eq!(f.text, "/arcane/home/ét.txt");
        let mut f = Field::renaming("v1.2", true);
        assert!(f.key(key::BACKSPACE) && f.text.is_empty());
        let mut f = Field::renaming("v1.2", false);
        assert!(f.key(key::END) && f.key('3' as u32) && f.key(key::BACKSPACE));
        assert_eq!(f.text, "v1.2");
    }

    #[test]
    fn a_long_text_scrolls_to_the_cursor() {
        // Ten characters fit.
        let r = Rect::new(0, 0, 92, 24);
        let mut f = Field::new("0123456789abcdef");
        assert_eq!(f.skipped(r), 7);
        f.click(6 + 8 * 3, r);
        assert_eq!(f.cursor, 10, "the third character shown is 9");
        f.cursor = 2;
        assert_eq!(f.skipped(r), 0);
        f.click(500, r);
        assert_eq!(f.cursor, 16);
        let mut px = [0u32; 100 * 24];
        f.draw(&mut Canvas::new(&mut px, 100, 24), r, true, 0x48b4dc);
        assert_eq!(px[0], 0x48b4dc);
    }
}
