//! The same window in the glass look: tabs and buttons with round corners on
//! the glass, the page below.

use super::*;
use crate::glass::{self, mac};

const WHITE: u32 = 0xffffff;

fn right(cv: &mut Canvas, x: i32, y: i32, s: &str, colour: u32) {
    glass::words(cv, x - glass::width(s), y, s, colour);
}

/// Of the pop-ups: a sheet over the page.
fn sheet(cv: &mut Canvas, r: Rect) {
    glass::round(cv, Rect::new(r.x - 1, r.y + 1, r.w + 2, r.h + 2), 12, 0, 70);
    glass::round(cv, r, 11, mac::CARD_EDGE, 255);
    glass::round(cv, Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2), 10, mac::CARD, 255);
}

fn rule(cv: &mut Canvas, r: Rect, y: i32) {
    cv.line_h(r.x + 12, r.y + y, r.w - 24, mac::RULE);
}

fn tabs(b: &Browser, cv: &mut Canvas, l: &Layout) {
    for (k, (r, close)) in l.tabs.iter().enumerate() {
        let on = k == b.current;
        let pill = Rect::new(r.x, r.y, r.w, r.h - 2);
        glass::round(cv, pill, 8, WHITE, if on { 46 } else { 14 });
        let title = glass::fit(b.tabs[k].title(), r.w - 40);
        glass::text(cv, r.x + 12, r.y + 5, &title, if on { mac::TEXT } else { mac::DIM });
        glass::text(cv, close.x + 3, r.y + 5, "✕", mac::GREY);
    }
    if b.tabs.len() < super::super::MAX_TABS {
        let (x, y) = (l.plus.x + 11, l.plus.y + 9);
        cv.fill(Rect::new(x - 5, y, 11, 1), mac::DIM);
        cv.fill(Rect::new(x, y - 5, 1, 11), mac::DIM);
    }
}

fn address(b: &Browser, cv: &mut Canvas, l: &Layout) {
    let a = l.address;
    let focused = b.focus == Focus::Address;
    if focused {
        glass::round(cv, Rect::new(a.x - 2, a.y - 2, a.w + 4, a.h + 4), 10, b.accent, 170);
    }
    glass::round(cv, a, 8, mac::FIELD, if focused { 255 } else { 150 });
    let (chip, text) = address_text(b);
    let mut x = a.x + 10;
    if !chip.is_empty() {
        // A long host keeps its end (the part that says whose it is).
        let chip = glass::fit_left(&chip, (a.w / 3).max(48));
        let w = glass::width(&chip) + 14;
        glass::round(cv, Rect::new(a.x + 5, a.y + 4, w, a.h - 8), 6, WHITE, 32);
        glass::text(cv, a.x + 12, a.y + 6, &chip, mac::TEXT);
        x = a.x + 5 + w + 8;
    }
    let room = a.right() - 10 - x;
    let start = b.doc().is_none_or(|d| d.address == "about:start");
    if focused {
        // The end shows: that is where one types.
        let end = glass::text(cv, x, a.y + 6, &glass::fit_left(&b.typed, room - 4), mac::TEXT);
        cv.fill(Rect::new(end + 1, a.y + 6, 1, 16), mac::TEXT);
    } else if text.is_empty() {
        glass::text(cv, x, a.y + 6, &glass::fit(t!("Search, or type an address"), room), mac::GREY);
    } else {
        glass::text(cv, x, a.y + 6, &glass::fit(&text, room), if start { mac::GREY } else { mac::DIM });
    }
}

fn menu(cv: &mut Canvas, r: Rect) {
    sheet(cv, r);
    for (k, item) in menu_items().into_iter().enumerate() {
        glass::words(cv, r.x + 16, r.y + POPUP_PAD + k as i32 * MENU_ROW + 6, item, mac::TEXT);
    }
}

fn shield(b: &Browser, cv: &mut Canvas, r: Rect, off: bool) {
    let doc = b.doc();
    sheet(cv, r);
    shield_icon(cv, r.x + 14, r.y + 12, b.accent);
    glass::letters(cv, mac::STRONG.capital(), r.x + 36, r.y + 12, t!("blocker"), mac::TEXT);
    rule(cv, r, 38);
    let blocked = doc.map_or(0, |d| d.stats.blocked());
    let this = if blocked == 0 { String::from(t!("nothing blocked")) } else { text!("{} blocked", blocked) };
    let all = b.today.ads + b.today.trackers + b.today.popups;
    let so_far = text!("{} on {} page{|s}", all, b.today.pages);
    for (y, name, value) in [(48, t!("this page"), &this), (68, t!("so far"), &so_far)] {
        glass::words(cv, r.x + 14, r.y + y, name, mac::GREY);
        right(cv, r.right() - 14, r.y + y, value, mac::TEXT);
    }
    rule(cv, r, 88);
    let site = doc.is_some_and(|d| d.url.is_some());
    glass::words(cv, r.x + 14, r.y + 100, t!("block on this site"), if site { mac::TEXT } else { mac::OFF });
    // At the right end of what takes the click.
    let s = shield_switch().offset(r.x, r.y);
    let s = Rect::new(s.right() - 40, s.y + 1, 38, 22);
    glass::round(cv, s, 11, if off { mac::BUTTON } else { b.accent }, if site { 255 } else { 120 });
    glass::round(cv, Rect::new(if off { s.x + 2 } else { s.right() - 20 }, s.y + 2, 18, 18), 9, WHITE, if site { 255 } else { 120 });
    rule(cv, r, 132);
    let rules = text!("{} rule{|s} · EasyList, EasyPrivacy", b.blocker.rules());
    glass::text(cv, r.x + 14, r.y + 146, &glass::fit(&rules, r.w - 28), mac::GREY);
}

pub fn draw(b: &Browser, cv: &mut Canvas) {
    let l = b.layout();
    cv.fill(cv.bounds(), glass::CLEAR);
    glass::side(cv, Rect::new(0, 0, b.w, TABS_H + BAR_H));
    tabs(b, cv, &l);
    let t = b.tab();
    let doc = b.doc();
    for (r, on) in [(l.menu, b.popup == Some(Popup::Menu)), (l.shield, b.popup == Some(Popup::Shield))] {
        glass::round(cv, r, 8, WHITE, if on { 60 } else { 24 });
    }
    icons(cv, &l, t.at > 0 && !t.history.is_empty(), t.at + 1 < t.history.len());
    address(b, cv, &l);
    let off = site_off(b);
    let blocked = doc.map_or(0, |d| d.stats.blocked());
    shield_icon(cv, l.shield.x + 10, l.shield.y + 7, if blocked > 0 { b.accent } else { mac::TEXT });
    let label = if off { String::from(pick(&web::OFF)) } else { text!("{} blocked", blocked) };
    glass::words(cv, l.shield.x + 30, l.shield.y + 6, &glass::fit(&label, l.shield.w - 36), if off { mac::GREY } else { mac::TEXT });
    for k in 0..3 {
        cv.line_h(l.menu.x + 8, l.menu.y + 9 + k * 5, 12, mac::TEXT);
    }
    glass::rule(cv, Rect::new(0, TABS_H + BAR_H, b.w, 1));

    if let Some(d) = doc {
        page(cv, &l, d, t.scroll);
        let bar = Rect::new(l.page.right() - SCROLLBAR, l.page.y, SCROLLBAR, l.page.h);
        if let Some((y, h)) = thumb(&l, d, t.scroll) {
            glass::round(cv, Rect::new(bar.x + 1, y, SCROLLBAR - 3, h), 2, WHITE, 90);
        }
    }
    status(cv, &l, doc.map_or(t!("ready"), |d| d.status.as_str()), doc.is_some_and(|d| d.secure), b.accent);
    match b.popup {
        Some(Popup::Menu) => menu(cv, l.popup(Popup::Menu)),
        Some(Popup::Shield) => shield(b, cv, l.popup(Popup::Shield), off),
        None => {}
    }
}

pub fn status(cv: &mut Canvas, l: &Layout, text: &str, secure: bool, accent: u32) {
    let r = l.status;
    // Drawn again on its own while a page loads.
    cv.fill(r, glass::CLEAR);
    glass::side(cv, r);
    glass::rule(cv, Rect::new(r.x, r.y, r.w, 1));
    let words = if secure { t!("secure connection · https") } else { "" };
    let w = glass::width(words);
    glass::words(cv, r.x + 14, r.y + 3, &glass::fit(text, r.w - w - 48), mac::DIM);
    if secure {
        right(cv, r.right() - 14, r.y + 3, words, mac::DIM);
        glass::round(cv, Rect::new(r.right() - 26 - w, r.y + 8, 6, 6), 3, accent, 255);
    }
}
