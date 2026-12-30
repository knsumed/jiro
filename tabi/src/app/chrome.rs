//! Where tabi's own parts are in the window, and how they look: the tab
//! row, the address row, the shield, the status row, the pop-ups. The
//! look is the mockup's (`docs/mockups/browser.html`).

use alloc::format;
use alloc::string::String;
use lang::{pick, t, text, web};

use super::{Browser, Focus, Popup};

mod glass;
use crate::paint::{text_width, Canvas, Rect};

/// Key codes from the window (jinxed's, as jrt passes them on).
pub mod keys {
    pub const CTRL_A: u32 = 1;
    pub const CTRL_C: u32 = 3;
    pub const CTRL_R: u32 = 18;
    pub const CTRL_T: u32 = 20;
    pub const CTRL_W: u32 = 23;
    pub const CTRL_V: u32 = 22;
    pub const CTRL_X: u32 = 24;
    pub const BACKSPACE: u32 = 8;
    pub const TAB: u32 = 9;
    pub const ENTER: u32 = 10;
    pub const CTRL_L: u32 = 12;
    pub const ESCAPE: u32 = 27;
    pub const SPACE: u32 = 32;
    pub const UP: u32 = 0x100;
    pub const DOWN: u32 = 0x101;
    pub const HOME: u32 = 0x104;
    pub const END: u32 = 0x105;
    pub const PAGE_UP: u32 = 0x106;
    pub const PAGE_DOWN: u32 = 0x107;
    pub const F5: u32 = 0xDF05;
}

pub const BG: u32 = 0x0d0d0d;
pub const PANEL: u32 = 0x111111;
pub const LINE: u32 = 0x2a2a2a;
pub const LINE_HI: u32 = 0x3a3a3a;
pub const TEXT: u32 = 0xd8d8d8;
pub const DIM: u32 = 0x8a8a8a;
pub const FAINT: u32 = 0x555555;

pub const TABS_H: i32 = 34;
pub const BAR_H: i32 = 42;
pub const STATUS_H: i32 = 22;
pub const SCROLLBAR: i32 = 8;
const TAB_MAX_W: i32 = 200;
const BUTTON: i32 = 28;
pub const POPUP_PAD: i32 = 6;
pub const MENU_ROW: i32 = 28;
const MENU: usize = 5;
const SHIELD_W: i32 = 330;
const SHIELD_H: i32 = 176;

/// The rectangles of the window's parts, for drawing and for clicks.
#[derive(Clone, Debug)]
pub struct Layout {
    /// (tab, its ×) for each tab.
    pub tabs: alloc::vec::Vec<(Rect, Rect)>,
    pub plus: Rect,
    pub back: Rect,
    pub forward: Rect,
    pub reload: Rect,
    pub home: Rect,
    pub address: Rect,
    pub shield: Rect,
    pub menu: Rect,
    pub page: Rect,
    pub status: Rect,
    w: i32,
}

impl Layout {
    pub fn new(w: i32, h: i32, tabs: usize) -> Layout {
        let n = tabs.max(1) as i32;
        let tw = ((w - 48) / n).min(TAB_MAX_W).max(60);
        let mut t = alloc::vec::Vec::new();
        for k in 0..n {
            let r = Rect::new(6 + k * (tw + 4), 6, tw, TABS_H - 6);
            t.push((r, Rect::new(r.right() - 20, r.y + 6, 14, 16)));
        }
        let after = 6 + n * (tw + 4);
        let y = TABS_H + (BAR_H - BUTTON) / 2;
        let b = |k: i32| Rect::new(8 + k * (BUTTON + 4), y, BUTTON, BUTTON);
        let menu = Rect::new(w - 8 - BUTTON, y, BUTTON, BUTTON);
        // Two digits and the word, after the icon.
        let sw = 36 + text_width(&text!("{} blocked", 99), 1);
        let shield = Rect::new(menu.x - 8 - sw, y, sw, BUTTON);
        let ax = b(4).x;
        Layout {
            tabs: t,
            plus: Rect::new(after + 4, 10, 22, 20),
            back: b(0),
            forward: b(1),
            reload: b(2),
            home: b(3),
            address: Rect::new(ax, y, shield.x - 8 - ax, BUTTON),
            shield,
            menu,
            page: Rect::new(0, TABS_H + BAR_H + 1, w, (h - TABS_H - BAR_H - 1 - STATUS_H).max(0)),
            status: Rect::new(0, h - STATUS_H, w, STATUS_H),
            w,
        }
    }

    /// Where a pop-up opens.
    pub fn popup(&self, p: Popup) -> Rect {
        match p {
            Popup::Menu => Rect::new(self.w - 8 - 180, self.menu.bottom() + 4, 180, POPUP_PAD * 2 + MENU_ROW * MENU as i32),
            Popup::Shield => Rect::new(self.shield.right() - SHIELD_W, self.shield.bottom() + 4, SHIELD_W, SHIELD_H),
        }
    }
}

fn menu_items() -> [&'static str; MENU] {
    [t!("new tab"), t!("reload"), t!("downloads"), t!("about tabi"), t!("close tabi")]
}

/// The on/off switch inside the shield pop-up.
pub fn shield_switch() -> Rect {
    let w = 2 * (text_width(pick(&web::ON), 1).max(text_width(pick(&web::OFF), 1)) + 12);
    Rect::new(SHIELD_W - 12 - w, 96, w, 24)
}

/// The tabi logo (arcane's mark, 40x40), drawn on the start page.
static LOGO: &[u8] = include_bytes!("../../../jinxed/assets/logo-40.a8");

fn mask(cv: &mut Canvas, x: i32, y: i32, m: &[u8], c: u32) {
    if m.len() < 4 {
        return;
    }
    let w = u16::from_le_bytes([m[0], m[1]]) as i32;
    let h = u16::from_le_bytes([m[2], m[3]]) as i32;
    let data = &m[4..];
    for yy in 0..h {
        for xx in 0..w {
            let a = data.get((yy * w + xx) as usize).copied().unwrap_or(0);
            if a != 0 {
                cv.fill_alpha(Rect::new(x + xx, y + yy, 1, 1), c, a);
            }
        }
    }
}

fn dot(cv: &mut Canvas, x: i32, y: i32, c: u32) {
    cv.fill(Rect::new(x, y, 1, 1), c);
}

/// A line from (x0, y0) to (x1, y1), one pixel wide.
fn line(cv: &mut Canvas, x0: i32, y0: i32, x1: i32, y1: i32, c: u32) {
    let n = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for k in 0..=n {
        dot(cv, x0 + (x1 - x0) * k / n, y0 + (y1 - y0) * k / n, c);
    }
}

fn button(cv: &mut Canvas, r: Rect, on: bool) {
    cv.fill(r, if on { PANEL } else { BG });
    cv.frame(r, if on { LINE_HI } else { LINE });
}

/// The address row for a web page: the host in the chip, and the address.
/// Only DuckDuckGo itself (not a host that merely ends like it) gets its
/// name and the words searched for; never a page's own title, which the
/// page chooses.
pub fn web_address(u: &crate::url::Url, address: &str) -> (String, String) {
    let ddg = u.host == "duckduckgo.com" || u.host.ends_with(".duckduckgo.com");
    if ddg {
        if let Some(q) = u.query().and_then(|q| q.split('&').find_map(|p| p.strip_prefix("q="))) {
            let words = crate::url::percent_decode(&q.replace('+', " "));
            return (String::from("DuckDuckGo"), words.chars().filter(|c| !c.is_control()).collect());
        }
    }
    (u.host.clone(), String::from(address))
}

/// Text cut to `w` pixels from the left, with "…" first when it does not
/// fit: "…ification.evil.example".
pub fn fit_left(s: &str, w: i32) -> String {
    if text_width(s, 1) <= w {
        return String::from(s);
    }
    let n = (w / 8 - 1).max(0) as usize;
    let count = s.chars().count();
    let mut o = String::from("…");
    o.extend(s.chars().skip(count.saturating_sub(n)));
    o
}

/// Text cut to `w` pixels, with "…" when it does not fit.
pub fn fit(s: &str, w: i32) -> String {
    if text_width(s, 1) <= w {
        return String::from(s);
    }
    let n = (w / 8 - 1).max(0) as usize;
    let mut o: String = s.chars().take(n).collect();
    o.push('…');
    o
}

fn icons(cv: &mut Canvas, l: &Layout, can_back: bool, can_forward: bool) {
    let c = |on: bool| if on { TEXT } else { FAINT };
    // back: <
    let (x, y) = (l.back.x + 11, l.back.y + 14);
    line(cv, x + 5, y - 5, x, y, c(can_back));
    line(cv, x, y, x + 5, y + 5, c(can_back));
    // forward: >
    let (x, y) = (l.forward.x + 16, l.forward.y + 14);
    line(cv, x - 5, y - 5, x, y, c(can_forward));
    line(cv, x, y, x - 5, y + 5, c(can_forward));
    // reload: a ring with a gap and a head
    let (cx, cy) = (l.reload.x + 14, l.reload.y + 14);
    for k in 0..40 {
        // points on a circle of radius 6, from 40° to 330° (integer table)
        const RING: [(i32, i32); 12] = [(6, 0), (5, 3), (3, 5), (0, 6), (-3, 5), (-5, 3), (-6, 0), (-5, -3), (-3, -5), (0, -6), (3, -5), (5, -3)];
        let (a, b) = RING[k % 12];
        if k % 12 < 10 {
            dot(cv, cx + a, cy + b, TEXT);
        }
    }
    line(cv, cx + 5, cy - 3, cx + 7, cy - 6, TEXT);
    line(cv, cx + 5, cy - 3, cx + 1, cy - 4, TEXT);
    // home: a roof and a box
    let (x, y) = (l.home.x + 7, l.home.y + 7);
    line(cv, x, y + 7, x + 7, y, TEXT);
    line(cv, x + 7, y, x + 14, y + 7, TEXT);
    cv.frame(Rect::new(x + 2, y + 7, 11, 8), TEXT);
}

fn shield_icon(cv: &mut Canvas, x: i32, y: i32, c: u32) {
    line(cv, x, y + 2, x + 6, y, c);
    line(cv, x + 6, y, x + 12, y + 2, c);
    line(cv, x, y + 2, x, y + 8, c);
    line(cv, x + 12, y + 2, x + 12, y + 8, c);
    line(cv, x, y + 8, x + 6, y + 14, c);
    line(cv, x + 12, y + 8, x + 6, y + 14, c);
}

/// What the address row says: the chip, and the words after it.
fn address_text(b: &Browser) -> (String, String) {
    let focused = b.focus == Focus::Address;
    match (focused, b.doc()) {
        (true, _) => (String::new(), format!("{}_", b.typed)),
        (false, None) => (String::from(pick(&web::START)), String::new()),
        (false, Some(d)) => match &d.url {
            _ if d.address == "about:start" => (String::from(pick(&web::START)), String::new()),
            _ if d.address.starts_with("about:search") => (String::from(if b.ddg { "DuckDuckGo" } else { t!("arcane search") }), d.title.clone()),
            Some(u) => web_address(u, &d.address),
            None => (String::from("arcane"), d.address.clone()),
        },
    }
}

/// Has the user turned the blocker off for the page's site?
fn site_off(b: &Browser) -> bool {
    b.doc().and_then(|d| d.url.as_ref()).is_some_and(|u| b.blocker.site_allowed(&u.host))
}

/// The page itself, at its scroll.
fn page(cv: &mut Canvas, l: &Layout, d: &super::Doc, scroll: i32) {
    let view = Rect::new(l.page.x, l.page.y, l.page.w - SCROLLBAR, l.page.h);
    cv.set_clip(view);
    d.page.paint_with(cv, &d.pictures, scroll, (view.x, view.y));
    if d.address == "about:start" {
        if let Some(y) = d.page.anchor("logo") {
            let lx = view.x + (view.w - 40 - 8 - 5 * 16) / 2;
            let ly = view.y + y - scroll + 12;
            mask(cv, lx, ly, LOGO, TEXT);
            if crate::glass::glass() {
                crate::glass::letters(cv, crate::glass::mac::TITLE, lx + 52, ly + 4, "Tabi", 0xffffff);
            } else {
                cv.text(lx + 52, ly + 4, ">tabi", TEXT, 2, false);
            }
        }
    }
    cv.set_clip(cv.bounds());
}

/// Where the scroll bar's thumb is (its y and height), if the page is
/// longer than the window.
fn thumb(l: &Layout, d: &super::Doc, scroll: i32) -> Option<(i32, i32)> {
    if d.page.height <= l.page.h || l.page.h <= 0 {
        return None;
    }
    let h = (l.page.h as i64 * l.page.h as i64 / d.page.height as i64).max(20) as i32;
    let range = (d.page.height - l.page.h).max(1);
    Some((l.page.y + ((l.page.h - h) as i64 * scroll as i64 / range as i64) as i32, h))
}

/// Draws the whole window into `px` (`w * h`, 0x00RRGGBB).
pub fn draw(b: &Browser, px: &mut [u32]) {
    let mut cv = Canvas::new(px, b.w, b.h);
    if crate::glass::glass() {
        return glass::draw(b, &mut cv);
    }
    let l = b.layout();
    let accent = b.accent;
    cv.fill(Rect::new(0, 0, b.w, b.h), BG);

    // tabs
    cv.fill(Rect::new(0, 0, b.w, TABS_H), PANEL);
    cv.line_h(0, TABS_H - 1, b.w, LINE);
    for (k, (r, close)) in l.tabs.iter().enumerate() {
        let on = k == b.current;
        cv.fill(*r, if on { BG } else { PANEL });
        cv.frame(Rect::new(r.x, r.y, r.w, r.h + 1), if on { LINE_HI } else { LINE });
        if on {
            cv.fill(Rect::new(r.x, r.y, r.w, 2), accent);
            cv.fill(Rect::new(r.x + 1, r.bottom(), r.w - 2, 1), BG);
        }
        let title = fit(b.tabs[k].title(), r.w - 40);
        cv.text(r.x + 10, r.y + 7, &title, if on { TEXT } else { DIM }, 1, false);
        cv.text(close.x + 3, close.y, "×", DIM, 1, false);
    }
    if b.tabs.len() < super::MAX_TABS {
        cv.text(l.plus.x + 7, l.plus.y + 2, "+", DIM, 1, false);
    }

    // the address row
    let t = b.tab();
    icons(&mut cv, &l, t.at > 0 && !t.history.is_empty(), t.at + 1 < t.history.len());
    for r in [l.back, l.forward, l.reload, l.home] {
        cv.frame(r, LINE);
    }
    let doc = b.doc();
    let focused = b.focus == Focus::Address;
    button(&mut cv, l.address, focused);
    if focused {
        cv.frame(l.address, accent);
    }
    let (chip, text) = address_text(b);
    let mut x = l.address.x + 8;
    if !chip.is_empty() {
        // A long host keeps its end (the part that says whose it is).
        let chip = fit_left(&chip, (l.address.w / 3).max(48));
        let cw = text_width(&chip, 1) + 10;
        let cr = Rect::new(x, l.address.y + 5, cw, l.address.h - 10);
        cv.frame(cr, LINE_HI);
        cv.text(x + 5, l.address.y + 6, &chip, DIM, 1, false);
        x += cw + 8;
    }
    let shown = if text.is_empty() && !focused { String::from(t!("Search, or type an address")) } else { text };
    let colour = if doc.is_none_or(|d| d.address == "about:start") && !focused { FAINT } else { TEXT };
    let room = l.address.right() - 8 - x;
    let shown = if focused && text_width(&shown, 1) > room {
        let keep = (room / 8).max(1) as usize;
        let n = shown.chars().count();
        shown.chars().skip(n.saturating_sub(keep)).collect()
    } else {
        fit(&shown, room)
    };
    if focused && b.whole {
        cv.fill(Rect::new(x, l.address.y + 5, text_width(&shown, 1), 18), LINE_HI);
    }
    cv.text(x, l.address.y + 6, &shown, colour, 1, false);

    // the shield
    let blocked = doc.map_or(0, |d| d.stats.blocked());
    button(&mut cv, l.shield, b.popup == Some(Popup::Shield));
    let off = site_off(b);
    shield_icon(&mut cv, l.shield.x + 10, l.shield.y + 7, if blocked > 0 { accent } else { TEXT });
    let label = if off { String::from(pick(&web::OFF)) } else { text!("{} blocked", blocked) };
    cv.text(l.shield.x + 30, l.shield.y + 6, &label, if off { DIM } else { TEXT }, 1, false);
    button(&mut cv, l.menu, b.popup == Some(Popup::Menu));
    for k in 0..3 {
        cv.line_h(l.menu.x + 8, l.menu.y + 9 + k * 5, 12, TEXT);
    }
    cv.line_h(0, TABS_H + BAR_H, b.w, LINE);

    // the page
    match doc {
        Some(d) => {
            page(&mut cv, &l, d, t.scroll);
            // the scroll bar
            let bar = Rect::new(l.page.right() - SCROLLBAR, l.page.y, SCROLLBAR, l.page.h);
            cv.fill(bar, PANEL);
            if let Some((y, h)) = thumb(&l, d, t.scroll) {
                cv.fill(Rect::new(bar.x + 2, y, SCROLLBAR - 4, h), LINE_HI);
            }
        }
        None => {}
    }

    // the status row
    let s = doc.map_or(t!("ready"), |d| d.status.as_str());
    draw_status_into(&mut cv, &l, s, doc.is_some_and(|d| d.secure), accent);

    // pop-ups
    match b.popup {
        Some(Popup::Menu) => {
            let r = l.popup(Popup::Menu);
            cv.fill(r, PANEL);
            cv.frame(r, LINE_HI);
            for (k, item) in menu_items().into_iter().enumerate() {
                cv.text(r.x + 14, r.y + POPUP_PAD + k as i32 * MENU_ROW + 6, item, TEXT, 1, false);
            }
        }
        Some(Popup::Shield) => {
            let r = l.popup(Popup::Shield);
            cv.fill(r, PANEL);
            cv.frame(r, LINE_HI);
            shield_icon(&mut cv, r.x + 12, r.y + 12, accent);
            cv.text(r.x + 34, r.y + 12, t!("blocker"), TEXT, 1, false);
            cv.line_h(r.x, r.y + 38, r.w, LINE);
            let st = doc.map(|d| d.stats).unwrap_or_default();
            let this = if st.blocked() == 0 { String::from(t!("nothing blocked")) } else { text!("{} blocked", st.blocked()) };
            cv.text(r.x + 12, r.y + 48, t!("this page"), DIM, 1, false);
            cv.text(r.right() - 12 - text_width(&this, 1), r.y + 48, &this, TEXT, 1, false);
            let all = b.today.ads + b.today.trackers + b.today.popups;
            let so_far = text!("{} on {} page{|s}", all, b.today.pages);
            cv.text(r.x + 12, r.y + 68, t!("so far"), DIM, 1, false);
            cv.text(r.right() - 12 - text_width(&so_far, 1), r.y + 68, &so_far, TEXT, 1, false);
            cv.line_h(r.x, r.y + 88, r.w, LINE);
            let site = doc.and_then(|d| d.url.as_ref()).map(|u| u.host.clone());
            cv.text(r.x + 12, r.y + 100, t!("block on this site"), if site.is_some() { TEXT } else { FAINT }, 1, false);
            let sw = shield_switch().offset(r.x, r.y);
            let on = !off;
            let half = sw.w / 2;
            cv.frame(sw, LINE_HI);
            cv.fill(Rect::new(sw.x + if on { 0 } else { half }, sw.y, half, sw.h), if on { TEXT } else { LINE });
            cv.text(sw.x + 8, sw.y + 4, pick(&web::ON), if on { BG } else { DIM }, 1, false);
            cv.text(sw.x + half + 4, sw.y + 4, pick(&web::OFF), if on { DIM } else { TEXT }, 1, false);
            cv.line_h(r.x, r.y + 132, r.w, LINE);
            let rules = text!("{} rule{|s} · EasyList, EasyPrivacy", b.blocker.rules());
            cv.text(r.x + 12, r.y + 146, &fit(&rules, r.w - 24), DIM, 1, false);
        }
        None => {}
    }
}

fn draw_status_into(cv: &mut Canvas, l: &Layout, text: &str, secure: bool, accent: u32) {
    let r = l.status;
    cv.fill(r, PANEL);
    cv.line_h(r.x, r.y, r.w, LINE);
    let right = if secure { t!("secure connection · https") } else { "" };
    let rw = text_width(right, 1);
    cv.text(r.x + 8, r.y + 4, &fit(text, r.w - rw - 32), DIM, 1, false);
    if secure {
        cv.text(r.right() - 10 - rw, r.y + 4, right, DIM, 1, false);
        cv.fill(Rect::new(r.right() - 18 - rw, r.y + 9, 4, 4), accent);
    }
}

/// Redraws only the status row (while a page loads, the rest stays).
pub fn draw_status(px: &mut [u32], w: i32, h: i32, text: &str, accent: u32) {
    let mut cv = Canvas::new(px, w, h);
    let l = Layout::new(w, h, 1);
    if crate::glass::glass() {
        return glass::status(&mut cv, &l, text, false, accent);
    }
    draw_status_into(&mut cv, &l, text, false, accent);
}
