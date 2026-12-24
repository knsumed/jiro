//! Where every text of a screen goes: no language may draw one over another
//! or out of its box, or show a text it has no word for.

use super::*;
use std::cell::RefCell;

thread_local! {
    static DRAWN: RefCell<Vec<(Rect, String)>> = const { RefCell::new(Vec::new()) };
    static WRONG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn drawn(r: Rect, s: &str) {
    if !s.trim().is_empty() {
        DRAWN.with_borrow_mut(|d| d.push((r, s.into())));
    }
}

/// Runs `draw` in each language arcane speaks: its texts stay in one of
/// the boxes `within` and off each other.
pub fn fit(what: &str, within: &[Rect], mut draw: impl FnMut()) {
    let mut wrong = Vec::new();
    for l in (0..lang::LANGUAGES.len()).filter(|&l| lang::LANGUAGES[l].3) {
        lang::set(l);
        DRAWN.take();
        lang::missed();
        draw();
        let texts = DRAWN.take();
        for (i, (r, s)) in texts.iter().enumerate() {
            if !within.iter().any(|b| r.intersect(*b) == *r) {
                wrong.push(format!("{what}, language {l}: {s:?} leaves its box at {r:?}"));
            }
            for (other, t) in &texts[..i] {
                if s != t && !r.intersect(*other).is_empty() {
                    wrong.push(format!("{what}, language {l}: {s:?} is over {t:?} by {}", r.intersect(*other).w));
                }
            }
        }
        wrong.extend(lang::missed().iter().map(|s| format!("{what}, language {l}: no word for {s:?}")));
    }
    lang::set(0);
    if !wrong.is_empty() {
        eprintln!("{}", wrong.join("\n"));
        WRONG.set(true);
    }
}

/// Fails if any `fit` before found something.
pub fn all_fit() {
    assert!(!WRONG.take(), "a text has no word or no room (see above)");
}
