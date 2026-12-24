//! Layout tests on hand-built trees with hand-made styles (the HTML parser
//! and the CSS engine are tested on their own).

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::*;
use crate::dom::{Dom, Element, NodeKind, DOCUMENT};
use crate::paint::Canvas;
use crate::style::{Align, Display, Length, ListStyle, Style, WhiteSpace};

/// A little user-agent style sheet, applied by tag name.
fn ua(dom: &Dom) -> Vec<Style> {
    let mut styles = vec![Style { display: Display::Block, ..Style::INITIAL }; dom.len()];
    for n in dom.descendants(DOCUMENT) {
        let parent = dom.parent(n).unwrap();
        let mut st = styles[parent as usize].inherit();
        if let Some(name) = dom.name(n) {
            match name {
                "html" | "div" | "form" | "center" | "blockquote" | "section" | "hr" => st.display = Display::Block,
                "body" => {
                    st.display = Display::Block;
                    st.margin = [Length::Px(8); 4];
                }
                "p" => {
                    st.display = Display::Block;
                    st.margin[TOP] = Length::Px(16);
                    st.margin[BOTTOM] = Length::Px(16);
                }
                "h1" => {
                    st.display = Display::Block;
                    st.font_size = 32;
                    st.bold = true;
                    st.margin[TOP] = Length::Px(21);
                    st.margin[BOTTOM] = Length::Px(21);
                }
                "ul" | "ol" => {
                    st.display = Display::Block;
                    st.padding[LEFT] = 40;
                    st.list_style = if name == "ol" { ListStyle::Decimal } else { ListStyle::Disc };
                }
                "li" => st.display = Display::ListItem,
                "pre" => {
                    st.display = Display::Block;
                    st.white_space = WhiteSpace::Pre;
                }
                "a" => {
                    if dom.attr(n, "href").is_some() {
                        st.color = 0x0000ee;
                        st.underline = true;
                    }
                }
                "b" | "strong" => st.bold = true,
                "i" | "em" => st.italic = true,
                "table" => st.display = Display::Table,
                "tr" => st.display = Display::TableRow,
                "td" | "th" => {
                    st.display = Display::TableCell;
                    st.padding = [1; 4];
                }
                "head" | "script" | "style" => st.display = Display::None,
                "input" | "button" | "select" | "textarea" => st.display = Display::InlineBlock,
                _ => st.display = Display::Inline,
            }
        }
        styles[n as usize] = st;
    }
    styles
}

fn el(d: &mut Dom, parent: NodeId, name: &str, attrs: &[(&str, &str)]) -> NodeId {
    let mut e = Element::new(name);
    for (k, v) in attrs {
        e.set_attr(k, v);
    }
    d.append(parent, NodeKind::Element(e))
}

fn txt(d: &mut Dom, parent: NodeId, s: &str) -> NodeId {
    d.append(parent, NodeKind::Text(s.to_string()))
}

/// html > body with no margin; returns (dom, body).
fn doc() -> (Dom, NodeId) {
    let mut d = Dom::new();
    let html = el(&mut d, DOCUMENT, "html", &[]);
    let body = el(&mut d, html, "body", &[]);
    (d, body)
}

fn no_body_margin(d: &Dom, s: &mut [Style]) {
    let body = d.elements_named("body")[0];
    s[body as usize].margin = [Length::Px(0); 4];
}

/// The text items: (x, y, text).
fn texts(p: &Page) -> Vec<(i32, i32, String)> {
    p.items
        .iter()
        .filter_map(|i| match i {
            Item::Text { x, y, text, .. } => Some((*x, *y, text.clone())),
            _ => None,
        })
        .collect()
}

fn text_at(p: &Page, s: &str) -> (i32, i32) {
    texts(p).into_iter().find(|t| t.2 == s).map(|t| (t.0, t.1)).unwrap_or_else(|| panic!("no text {s:?} in {:?}", texts(p)))
}

fn rects(p: &Page) -> Vec<(i32, i32, i32, i32, u32)> {
    p.items
        .iter()
        .filter_map(|i| match i {
            Item::Rect { x, y, w, h, color } => Some((*x, *y, *w, *h, *color)),
            _ => None,
        })
        .collect()
}

#[test]
fn block_with_margins_padding_borders() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, "hello");
    let mut s = ua(&d);
    let st = &mut s[div as usize];
    st.margin = [Length::Px(10); 4];
    st.padding = [5; 4];
    st.border_width = [2; 4];
    st.border_color = [0xff0000; 4];
    st.background = Some(0x00ff00);
    let p = layout(&d, &s, 400);
    // body margin 8 and div margin 10 collapse to 10 at the top.
    assert_eq!(rects(&p), [(18, 10, 364, 34, 0x00ff00)]);
    assert!(p.items.iter().any(|i| matches!(i, Item::Border { x: 18, y: 10, w: 364, h: 34, widths: [2, 2, 2, 2], .. })));
    // Content box at 18+2+5, 10+2+5; the glyphs 2 px below the line top.
    assert_eq!(text_at(&p, "hello"), (25, 19));
    // Bottom: div margin 10 and body margin 8 collapse to 10.
    assert_eq!(p.height, 10 + 34 + 10);
}

#[test]
fn sibling_margins_collapse_and_empty_blocks() {
    let (mut d, body) = doc();
    let a = el(&mut d, body, "p", &[]);
    txt(&mut d, a, "a");
    let empty = el(&mut d, body, "p", &[]);
    let b = el(&mut d, body, "p", &[]);
    txt(&mut d, b, "b");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[empty as usize].margin[BOTTOM] = Length::Px(30);
    let p = layout(&d, &s, 400);
    assert_eq!(text_at(&p, "a"), (0, 16 + 2));
    // a's bottom 16, the empty p's 16 and 30, b's top 16: one margin of 30.
    assert_eq!(text_at(&p, "b"), (0, 16 + 20 + 30 + 2));
    assert_eq!(p.height, 16 + 20 + 30 + 20 + 16);
}

#[test]
fn margin_auto_centres_and_max_width() {
    let (mut d, body) = doc();
    let a = el(&mut d, body, "div", &[]);
    let b = el(&mut d, body, "div", &[]);
    let c = el(&mut d, body, "div", &[]);
    let pct = el(&mut d, body, "div", &[]);
    for n in [a, b, c, pct] {
        txt(&mut d, n, "x");
    }
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[a as usize].width = Length::Px(200);
    s[a as usize].margin[LEFT] = Length::Auto;
    s[a as usize].margin[RIGHT] = Length::Auto;
    s[b as usize].max_width = Length::Px(100);
    s[b as usize].margin[LEFT] = Length::Auto;
    s[b as usize].margin[RIGHT] = Length::Auto;
    s[c as usize].max_width = Length::Px(100);
    s[c as usize].padding[LEFT] = 4;
    s[pct as usize].width = Length::Percent(5000);
    s[pct as usize].margin[LEFT] = Length::Auto;
    for n in [a, b, c, pct] {
        s[n as usize].background = Some(0x100 + n);
    }
    let p = layout(&d, &s, 400);
    let r = rects(&p);
    assert_eq!(r[0], (100, 0, 200, 20, 0x100 + a));
    assert_eq!(r[1], (150, 20, 100, 20, 0x100 + b));
    assert_eq!(r[2], (0, 40, 104, 20, 0x100 + c));
    assert_eq!(r[3], (200, 60, 200, 20, 0x100 + pct));
    // min-width beats max-width; a negative room gives 0, never a panic.
    s[c as usize].min_width = Length::Px(150);
    let p = layout(&d, &s, 400);
    assert_eq!(rects(&p)[2], (0, 40, 154, 20, 0x100 + c));
    let p = layout(&d, &s, 8);
    assert!(p.height > 0);
}

#[test]
fn text_wraps_at_spaces_and_cuts_long_words() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, "  aaa   bbb\n ccc ");
    let b = el(&mut d, div, "b", &[]);
    txt(&mut d, b, "ddd");
    txt(&mut d, div, " abcdefghijklmnopqrstuvwxy");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[div as usize].width = Length::Px(80); // 10 cells
    let p = layout(&d, &s, 400);
    assert_eq!(
        texts(&p),
        [
            (0, 2, "aaa bbb".to_string()),
            (0, 22, "ccc".to_string()),
            (32, 22, "ddd".to_string()),
            (0, 42, "abcdefghij".to_string()),
            (0, 62, "klmnopqrst".to_string()),
            (0, 82, "uvwxy".to_string()),
        ]
    );
    assert_eq!(p.height, 100);
}

#[test]
fn text_align_nowrap_and_scale_2() {
    let (mut d, body) = doc();
    let c = el(&mut d, body, "div", &[]);
    txt(&mut d, c, "mid");
    let r = el(&mut d, body, "div", &[]);
    txt(&mut d, r, "end");
    let nw = el(&mut d, body, "div", &[]);
    txt(&mut d, nw, "one two three four five six");
    let h1 = el(&mut d, body, "h1", &[]);
    txt(&mut d, h1, "Big title");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[c as usize].text_align = Align::Center;
    s[r as usize].text_align = Align::Right;
    s[nw as usize].white_space = WhiteSpace::NoWrap;
    s[h1 as usize].margin = [Length::Px(0); 4];
    let p = layout(&d, &s, 100);
    assert_eq!(text_at(&p, "mid"), ((100 - 24) / 2, 2));
    assert_eq!(text_at(&p, "end"), (100 - 24, 22));
    assert_eq!(text_at(&p, "one two three four five six"), (0, 42));
    // Scale 2: 16x32 cells, 40 px lines, cut at 6 cells of 16 px.
    assert_eq!(text_at(&p, "Big"), (0, 60 + 4));
    assert_eq!(text_at(&p, "title"), (0, 100 + 4));
    assert_eq!(p.height, 140);
    let big = p.items.iter().find(|i| matches!(i, Item::Text { text, .. } if text == "Big")).unwrap();
    assert!(matches!(big, Item::Text { scale: 2, bold: true, .. }));
}

#[test]
fn pre_keeps_spaces_and_lines() {
    let (mut d, body) = doc();
    let pre = el(&mut d, body, "pre", &[]);
    txt(&mut d, pre, "a  b\n\n\tc\n0123456789AB\n");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    let p = layout(&d, &s, 80);
    assert_eq!(
        texts(&p),
        [
            (0, 2, "a  b".to_string()),
            (0, 42, "        c".to_string()),
            (0, 62, "0123456789".to_string()),
            (0, 82, "AB".to_string()),
        ]
    );
    // The last newline does not add a line.
    assert_eq!(p.height, 100);
}

#[test]
fn br_breaks_lines() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, "a");
    el(&mut d, div, "br", &[]);
    txt(&mut d, div, "b");
    el(&mut d, div, "br", &[]);
    el(&mut d, div, "br", &[]);
    txt(&mut d, div, "c");
    el(&mut d, div, "br", &[]);
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    let p = layout(&d, &s, 400);
    assert_eq!(text_at(&p, "a").1, 2);
    assert_eq!(text_at(&p, "b").1, 22);
    assert_eq!(text_at(&p, "c").1, 62);
    // A last <br> adds nothing.
    assert_eq!(p.height, 80);
}

#[test]
fn list_numbers_and_bullets() {
    let (mut d, body) = doc();
    let ol = el(&mut d, body, "ol", &[("start", "3")]);
    for (k, t) in ["one", "two", "three"].iter().enumerate() {
        let li = el(&mut d, ol, "li", if k == 2 { &[("value", "10")] } else { &[] });
        txt(&mut d, li, t);
    }
    let ul = el(&mut d, body, "ul", &[]);
    let li = el(&mut d, ul, "li", &[]);
    txt(&mut d, li, "dot");
    let none = el(&mut d, ul, "li", &[]);
    txt(&mut d, none, "plain");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[none as usize].list_style = ListStyle::None;
    let p = layout(&d, &s, 400);
    assert_eq!(text_at(&p, "one"), (40, 2));
    // "3." right-aligned one cell before the text.
    assert_eq!(text_at(&p, "3."), (40 - 16 - 8, 2));
    assert_eq!(text_at(&p, "4."), (40 - 24, 22));
    assert_eq!(text_at(&p, "10."), (40 - 24 - 8, 42));
    assert_eq!(text_at(&p, "•"), (40 - 16, 62));
    assert_eq!(texts(&p).len(), 3 + 3 + 2 + 1);
}

#[test]
fn nested_lists_indent() {
    let (mut d, body) = doc();
    let ul = el(&mut d, body, "ul", &[]);
    let li = el(&mut d, ul, "li", &[]);
    txt(&mut d, li, "outer");
    let inner = el(&mut d, li, "ul", &[]);
    let li2 = el(&mut d, inner, "li", &[]);
    txt(&mut d, li2, "inner");
    // An item whose first content is a nested list: both markers on its line.
    let li3 = el(&mut d, ul, "li", &[]);
    let inner2 = el(&mut d, li3, "ul", &[]);
    let li4 = el(&mut d, inner2, "li", &[]);
    txt(&mut d, li4, "deep");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[inner as usize].list_style = ListStyle::Circle;
    s[li2 as usize].list_style = ListStyle::Circle;
    let p = layout(&d, &s, 400);
    assert_eq!(text_at(&p, "outer"), (40, 2));
    assert_eq!(text_at(&p, "inner"), (80, 22));
    assert_eq!(text_at(&p, "◦"), (80 - 16, 22));
    assert_eq!(text_at(&p, "deep"), (80, 42));
    let mut bullets: Vec<_> = texts(&p).into_iter().filter(|t| t.2 == "•").map(|t| (t.0, t.1)).collect();
    bullets.sort_by_key(|b| (b.1, b.0));
    assert_eq!(bullets, [(24, 2), (24, 42), (64, 42)]);
}

#[test]
fn table_columns_from_content() {
    let (mut d, body) = doc();
    let table = el(&mut d, body, "table", &[]);
    let tbody = el(&mut d, table, "tbody", &[]);
    let rows = [["a", "bbbbbbbb"], ["cc", "d"]];
    for r in rows {
        let tr = el(&mut d, tbody, "tr", &[]);
        for c in r {
            let td = el(&mut d, tr, "td", &[]);
            txt(&mut d, td, c);
        }
    }
    let tr = el(&mut d, tbody, "tr", &[]);
    let wide = el(&mut d, tr, "td", &[("colspan", "2")]);
    txt(&mut d, wide, "spanning");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[wide as usize].background = Some(0xeeeeee);
    let p = layout(&d, &s, 400);
    // Spacing 2, padding 1: column 0 is 2+16 wide, column 1 2+64.
    assert_eq!(text_at(&p, "a"), (3, 2 + 1 + 2));
    assert_eq!(text_at(&p, "bbbbbbbb"), (2 + 18 + 2 + 1, 5));
    assert_eq!(text_at(&p, "cc"), (3, 2 + 22 + 2 + 3));
    assert_eq!(text_at(&p, "d"), (23, 29));
    assert_eq!(text_at(&p, "spanning"), (3, 2 + 22 + 2 + 22 + 2 + 3));
    // The spanning cell covers both columns and the gap between them.
    assert!(rects(&p).contains(&(2, 50, 18 + 2 + 66, 22, 0xeeeeee)));
    assert_eq!(p.height, 2 + 3 * 24);
}

#[test]
fn table_is_capped_to_its_width() {
    let (mut d, body) = doc();
    let table = el(&mut d, body, "table", &[("cellspacing", "0"), ("cellpadding", "0")]);
    let tr = el(&mut d, table, "tr", &[]);
    let a = el(&mut d, tr, "td", &[]);
    txt(&mut d, a, "short");
    let b = el(&mut d, tr, "td", &[]);
    txt(&mut d, b, "many words that will need to wrap in a narrow table");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    let p = layout(&d, &s, 160);
    // Column 0 keeps its longest word, column 1 gets the rest and wraps.
    assert_eq!(text_at(&p, "short"), (0, 2));
    let first = texts(&p).into_iter().find(|t| t.2.starts_with("many")).unwrap();
    assert_eq!((first.0, first.1, first.2.as_str()), (40, 2, "many words that"));
    for (x, _, t) in texts(&p) {
        assert!(x + text_width(&t, 1) <= 160, "{t} overflows");
    }
    // A table with a width fills it.
    let mut s2 = s.clone();
    s2[table as usize].width = Length::Px(400);
    let p = layout(&d, &s2, 1000);
    assert!(p.items.is_empty() || texts(&p).iter().all(|t| t.0 < 400));
}

#[test]
fn display_none_and_visibility_hidden() {
    let (mut d, body) = doc();
    let gone = el(&mut d, body, "div", &[]);
    txt(&mut d, gone, "gone");
    let div = el(&mut d, body, "div", &[]);
    let hid = el(&mut d, div, "span", &[]);
    txt(&mut d, hid, "hid");
    txt(&mut d, div, "shown");
    let script = el(&mut d, body, "script", &[]);
    txt(&mut d, script, "var x = '</div>';");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[gone as usize].display = Display::None;
    s[hid as usize].hidden = true;
    s[script as usize].display = Display::Inline; // drawn never all the same
    let p = layout(&d, &s, 400);
    assert_eq!(texts(&p).len(), 1);
    // The hidden text keeps its room.
    assert_eq!(text_at(&p, "shown"), (24, 2));
    assert_eq!(p.height, 20);
}

#[test]
fn inline_block_on_the_line() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, "ab");
    let ib = el(&mut d, div, "span", &[]);
    txt(&mut d, ib, "in");
    txt(&mut d, div, "cd");
    let shrink = el(&mut d, div, "span", &[]);
    txt(&mut d, shrink, "xyz");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[ib as usize].display = Display::InlineBlock;
    s[ib as usize].width = Length::Px(50);
    s[ib as usize].height = Length::Px(30);
    s[ib as usize].background = Some(0xff00ff);
    s[shrink as usize].display = Display::InlineBlock;
    s[shrink as usize].background = Some(0x00ffff);
    s[shrink as usize].padding = [2; 4];
    let p = layout(&d, &s, 400);
    // Every box of the line sits on its bottom: the line is 30 high.
    assert_eq!(rects(&p)[0], (16, 0, 50, 30, 0xff00ff));
    assert_eq!(text_at(&p, "in"), (16, 2));
    assert_eq!(text_at(&p, "ab"), (0, 12));
    assert_eq!(text_at(&p, "cd"), (66, 12));
    // Shrink-to-fit: 3 cells and the padding.
    assert_eq!(rects(&p)[1], (82, 6, 28, 24, 0x00ffff));
    assert_eq!(text_at(&p, "xyz"), (84, 10));
    assert_eq!(p.height, 30);
}

#[test]
fn hit_tests_find_links_and_controls() {
    let (mut d, body) = doc();
    let para = el(&mut d, body, "p", &[]);
    txt(&mut d, para, "go ");
    let a = el(&mut d, para, "a", &[("href", "/next")]);
    txt(&mut d, a, "here ");
    let b = el(&mut d, a, "b", &[]);
    txt(&mut d, b, "now");
    let input = el(&mut d, para, "input", &[("value", "typed")]);
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[para as usize].margin = [Length::Px(0); 4];
    let p = layout(&d, &s, 400);
    let line_y = 10; // line of 28 (control 24 + 4), text on its bottom
    assert_eq!(text_at(&p, "here"), (24, line_y));
    let h = p.hit(30, line_y + 5).unwrap();
    assert_eq!(h, Hit { node: a, link: Some("/next".into()), control: false });
    // Bold text inside the link: its own run, the same link, underlined.
    let (bx, by) = text_at(&p, "now");
    assert_eq!(p.hit(bx + 1, by + 1).unwrap().link.as_deref(), Some("/next"));
    assert!(p.items.iter().any(|i| matches!(i, Item::Text { text, underline: true, bold: true, color: 0x0000ee, .. } if text == "now")));
    assert_eq!(p.hit(2, line_y + 5), None);
    assert_eq!(p.hit(1000, 5), None);
    // The input after "now ".
    let c = p.items.iter().find_map(|i| match i {
        Item::Control { x, y, w, h, text, node, .. } => Some((*x, *y, *w, *h, text.clone(), *node)),
        _ => None,
    });
    let (cx, cy, cw, ch, text, node) = c.unwrap();
    assert_eq!((text.as_str(), node), ("typed", input));
    assert_eq!((cy, ch), (2, 24));
    assert_eq!(cw, 20 * 8 + 8);
    let h = p.hit(cx + 3, cy + 3).unwrap();
    assert_eq!(h, Hit { node: input, link: None, control: true });
}

#[test]
fn controls_show_their_state() {
    let (mut d, body) = doc();
    let f = el(&mut d, body, "form", &[]);
    el(&mut d, f, "input", &[("type", "checkbox"), ("checked", "")]);
    el(&mut d, f, "input", &[("type", "radio")]);
    el(&mut d, f, "input", &[("type", "submit")]);
    el(&mut d, f, "input", &[("type", "hidden"), ("value", "secret")]);
    el(&mut d, f, "input", &[("type", "password"), ("value", "abc")]);
    el(&mut d, f, "input", &[("placeholder", "Search…")]);
    let button = el(&mut d, f, "button", &[]);
    txt(&mut d, button, " Go  now ");
    let sel = el(&mut d, f, "select", &[]);
    let o1 = el(&mut d, sel, "option", &[]);
    txt(&mut d, o1, "first");
    let o2 = el(&mut d, sel, "option", &[("selected", "")]);
    txt(&mut d, o2, "second one");
    let ta = el(&mut d, f, "textarea", &[("rows", "3")]);
    txt(&mut d, ta, "line 1\nline 2");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    let p = layout(&d, &s, 2000);
    let controls: Vec<_> = p
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Control { kind, text, placeholder, h, .. } => Some((*kind, text.clone(), *placeholder, *h)),
            _ => None,
        })
        .collect();
    assert_eq!(
        controls,
        [
            (ControlKind::Checkbox { checked: true }, "".into(), false, 14),
            (ControlKind::Radio { checked: false }, "".into(), false, 14),
            (ControlKind::Button, "Submit".into(), false, 24),
            (ControlKind::Field, "•••".into(), false, 24),
            (ControlKind::Field, "Search…".into(), true, 24),
            (ControlKind::Button, "Go now".into(), false, 24),
            (ControlKind::Select, "second one".into(), false, 24),
            (ControlKind::TextArea, "line 1\nline 2".into(), false, 3 * 16 + 6),
        ]
    );
    // The option and textarea text are not laid out as page text.
    assert!(texts(&p).is_empty());
}

#[test]
fn images_are_framed_boxes() {
    let (mut d, body) = doc();
    el(&mut d, body, "img", &[("src", "a.png"), ("alt", "A cat"), ("width", "100"), ("height", "50")]);
    el(&mut d, body, "img", &[("src", "spacer.gif")]);
    el(&mut d, body, "img", &[("src", "huge.png"), ("width", "1600"), ("height", "600")]);
    el(&mut d, body, "img", &[("src", "x.png"), ("alt", "logo")]);
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    let p = layout(&d, &s, 2000);
    let imgs: Vec<_> = p
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Image { x, y, w, h, alt, .. } => Some((*x, *y, *w, *h, alt.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        imgs,
        [
            (0, 150 - 50, 100, 50, "A cat".into()),
            (100, 0, 400, 150, "".into()),
            (500, 150 - 20, 40, 20, "logo".into()),
        ]
    );
}

#[test]
fn rules_inline_backgrounds_and_decorations() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    let mark = el(&mut d, div, "span", &[]);
    txt(&mut d, mark, "lit");
    let del = el(&mut d, div, "s", &[]);
    txt(&mut d, del, "old");
    el(&mut d, body, "hr", &[]);
    let svg = el(&mut d, body, "svg", &[]);
    txt(&mut d, svg, "icon");
    el(&mut d, body, "div", &[("hidden", "")]);
    let after = el(&mut d, body, "div", &[]);
    txt(&mut d, after, "after");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[mark as usize].background = Some(0xffff00);
    s[del as usize].strike = true;
    s[del as usize].italic = true;
    let p = layout(&d, &s, 200);
    let r = rects(&p);
    assert_eq!(r[0], (0, 0, 24, 20, 0xffff00));
    // The rule: two grey lines, 2 px high in all.
    assert_eq!(r[1], (0, 20, 200, 1, 0x9a9a9a));
    assert_eq!(r[2], (0, 21, 200, 1, 0xdddddd));
    assert_eq!(text_at(&p, "after"), (0, 22 + 2));
    assert!(p.items.iter().any(|i| matches!(i, Item::Text { text, strike: true, italic: true, .. } if text == "old")));
    assert_eq!(texts(&p).len(), 3);
    let mut px = vec![0u32; 200 * 50];
    let mut c = Canvas::new(&mut px, 200, 50);
    p.paint(&mut c, 0, (0, 0));
    assert_eq!(c.get(1, 1), 0xffff00);
    assert_eq!(c.get(100, 20), 0x9a9a9a);
    // The strike line through "old" (x 24..48, glyphs from y 2, line at 2+8).
    assert_eq!(c.get(30, 10), 0x000000);
    assert_eq!(c.get(30, 1), 0xffffff);
}

#[test]
fn images_and_controls_in_table_cells() {
    let (mut d, body) = doc();
    let table = el(&mut d, body, "table", &[("cellspacing", "0"), ("cellpadding", "0")]);
    let tr = el(&mut d, table, "tr", &[]);
    let a = el(&mut d, tr, "td", &[]);
    el(&mut d, a, "img", &[("width", "120"), ("height", "10"), ("alt", "pic")]);
    let b = el(&mut d, tr, "td", &[]);
    el(&mut d, b, "input", &[("style", "width:100%")]);
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    let input = d.elements_named("input")[0];
    s[input as usize].width = Length::Percent(10000);
    let p = layout(&d, &s, 600);
    let img = p.items.iter().find_map(|i| match i {
        Item::Image { x, w, .. } => Some((*x, *w)),
        _ => None,
    });
    assert_eq!(img, Some((0, 120)));
    let ctl = p.items.iter().find_map(|i| match i {
        Item::Control { x, w, .. } => Some((*x, *w)),
        _ => None,
    });
    // The field keeps its natural width (168 + 2) for the column, then fills it.
    assert_eq!(ctl, Some((121, 170)));
}

#[test]
fn anchors_give_y() {
    let (mut d, body) = doc();
    for k in 0..3 {
        let para = el(&mut d, body, "p", &[]);
        txt(&mut d, para, "text");
        if k == 2 {
            let a = el(&mut d, para, "a", &[("name", "deep")]);
            txt(&mut d, a, "x");
        }
    }
    let sec = el(&mut d, body, "div", &[("id", "sec")]);
    txt(&mut d, sec, "section");
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    let p = layout(&d, &s, 400);
    // p: margin 16, line 20; three of them with collapsed margins.
    assert_eq!(p.anchor("deep"), Some(16 + 2 * 36));
    assert_eq!(p.anchor("sec"), Some(16 + 3 * 36));
    assert_eq!(p.anchor("nope"), None);
}

#[test]
fn canvas_background_comes_from_body() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, "x");
    let mut s = ua(&d);
    s[body as usize].background = Some(0x202020);
    let p = layout(&d, &s, 100);
    assert_eq!(p.background, 0x202020);
    // Not drawn again as a box.
    assert!(rects(&p).is_empty());
    let html = d.elements_named("html")[0];
    s[html as usize].background = Some(0x303030);
    let p = layout(&d, &s, 100);
    assert_eq!(p.background, 0x303030);
    assert_eq!(rects(&p), [(8, 8, 84, 20, 0x202020)]);
}

#[test]
fn paint_draws_the_visible_part() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, "H");
    let tall = el(&mut d, body, "div", &[]);
    let red = el(&mut d, body, "div", &[]);
    let mut s = ua(&d);
    no_body_margin(&d, &mut s);
    s[body as usize].background = Some(0x112233);
    s[div as usize].color = 0xffffff;
    s[tall as usize].height = Length::Px(1000);
    s[red as usize].height = Length::Px(10);
    s[red as usize].width = Length::Px(10);
    s[red as usize].background = Some(0xff0000);
    let p = layout(&d, &s, 64);
    assert_eq!(p.height, 20 + 1000 + 10);
    let mut px = vec![0u32; 80 * 50];
    let mut c = Canvas::new(&mut px, 80, 50);
    p.paint(&mut c, 0, (16, 10));
    // Left of the origin: untouched. Inside: the canvas colour.
    assert_eq!(c.get(5, 5), 0);
    assert_eq!(c.get(5, 30), 0);
    assert_eq!(c.get(79, 49), 0x112233);
    // 'H': its left stem is white somewhere in the first cell.
    let ink = (12..28).flat_map(|y| (16..24).map(move |x| (x, y))).filter(|&(x, y)| c.get(x, y) == 0xffffff).count();
    assert!(ink > 8, "{ink}");
    // Scrolled to the red box.
    p.paint(&mut c, 1015, (16, 10));
    assert_eq!(c.get(16 + 5, 10 + 5 + 5), 0xff0000);
    assert_eq!(c.get(16 + 12, 10 + 10), 0x112233);
    assert_eq!(c.get(16 + 5, 10 + 2), 0x112233);
    // Only what meets the view is looked at.
    assert_eq!(p.visible(500, 540), vec![]);
    assert_eq!(p.visible(0, 10).len(), 1);
    // A clip keeps drawing inside it.
    c.set_clip(crate::paint::Rect::new(0, 0, 80, 50));
    c.fill(crate::paint::Rect::new(0, 0, 80, 50), 0);
    c.set_clip(crate::paint::Rect::new(16, 10, 10, 10));
    p.paint(&mut c, 1015, (16, 10));
    assert_eq!(c.get(30, 30), 0);
    assert_eq!(c.get(17, 16), 0xff0000);
}

#[test]
fn long_page_paints_only_visible_items() {
    let (mut d, body) = doc();
    for k in 0..3000 {
        let para = el(&mut d, body, "div", &[]);
        txt(&mut d, para, &alloc::format!("line {k}"));
    }
    let mut s = ua(&d);
    s[body as usize].background = Some(0xffffff);
    let p = layout(&d, &s, 400);
    assert_eq!(p.height, 8 + 3000 * 20 + 8);
    let v = p.visible(30_000, 30_400);
    assert!(v.len() >= 20 && v.len() <= 22, "{}", v.len());
    let mut px = vec![0u32; 400 * 400];
    let mut c = Canvas::new(&mut px, 400, 400);
    p.paint(&mut c, 30_000, (0, 0));
}

fn deep(d: &mut Dom, body: NodeId, name: &str, depth: usize) -> NodeId {
    let mut n = body;
    for _ in 0..depth {
        n = el(d, n, name, &[]);
    }
    txt(d, n, "bottom");
    n
}

#[test]
fn deep_trees_on_a_small_stack() {
    let t = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            for (name, display) in [
                ("div", Display::Block),
                ("span", Display::Inline),
                ("span", Display::InlineBlock),
                ("table", Display::Table),
                ("li", Display::ListItem),
            ] {
                let (mut d, body) = doc();
                deep(&mut d, body, name, 10_000);
                let mut s = ua(&d);
                for st in s.iter_mut().skip(3) {
                    st.display = display;
                    st.padding[LEFT] = 1;
                    st.margin[TOP] = Length::Px(1);
                }
                let p = layout(&d, &s, 800);
                assert!(p.height > 0 && p.height <= MAX_HEIGHT, "{name}");
                let mut px = vec![0u32; 100 * 100];
                p.paint(&mut Canvas::new(&mut px, 100, 100), 0, (0, 0));
            }
            // Nested tables whose cells hold tables.
            let (mut d, body) = doc();
            let mut n = body;
            for _ in 0..200 {
                let t = el(&mut d, n, "table", &[]);
                let tr = el(&mut d, t, "tr", &[]);
                let td = el(&mut d, tr, "td", &[]);
                txt(&mut d, td, "cell");
                n = el(&mut d, tr, "td", &[]);
            }
            let s = ua(&d);
            let p = layout(&d, &s, 800);
            assert!(texts(&p).len() >= 32);
        })
        .unwrap();
    t.join().unwrap();
}

fn five_mb() -> String {
    let words = ["lorem", "ipsum", "dolor", "sit", "amet,", "consectetur", "élan", "x\u{ad}y"];
    let mut s = String::new();
    let mut k = 0;
    while s.len() < 5 << 20 {
        s.push_str(words[k % words.len()]);
        s.push(if k % 17 == 0 { '\n' } else { ' ' });
        k += 1;
    }
    s
}

#[test]
fn five_megabytes_of_text_stop_at_the_cap() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, &five_mb());
    let s = ua(&d);
    let p = layout(&d, &s, 1024);
    assert!(p.truncated);
    assert!(p.height <= MAX_HEIGHT && p.height > MAX_HEIGHT - 100);
    assert!(texts(&p).iter().all(|t| !t.2.contains('\u{ad}')));
}

#[test]
fn item_count_is_capped() {
    let (mut d, body) = doc();
    for _ in 0..(MAX_ITEMS + 10) {
        el(&mut d, body, "img", &[("width", "1"), ("height", "1")]);
    }
    let s = ua(&d);
    let p = layout(&d, &s, 16384);
    assert!(p.truncated);
    assert_eq!(p.items.len(), MAX_ITEMS);
}

#[test]
fn styles_shorter_than_the_tree_and_odd_input() {
    let (mut d, body) = doc();
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, "\u{0}\u{200b}漢字 tab\there 🙂");
    let p = layout(&d, &[], 100);
    assert!(!texts(&p).is_empty());
    let mut s = ua(&d);
    s[div as usize].margin = [Length::Px(-50), Length::Percent(-90000), Length::Px(i32::MIN / 4), Length::Auto];
    s[div as usize].padding = [100, 100, 100, 100];
    s[div as usize].width = Length::Percent(1_000_000);
    let p = layout(&d, &s, 100);
    let mut px = vec![0u32; 50 * 50];
    p.paint(&mut Canvas::new(&mut px, 50, 50), -100, (-10, -10));
    p.paint(&mut Canvas::new(&mut px, 50, 50), i32::MAX, (0, 0));
}

#[test]
#[ignore = "timing: run with cargo test --release -- --ignored"]
fn five_megabytes_lay_out_fast() {
    let (mut d, body) = doc();
    let text = five_mb();
    // One text node, and the same text in 50 000 paragraphs.
    let div = el(&mut d, body, "div", &[]);
    txt(&mut d, div, &text);
    let (mut d2, body2) = doc();
    for chunk in text.as_bytes().chunks(100) {
        let para = el(&mut d2, body2, "p", &[]);
        txt(&mut d2, para, core::str::from_utf8(chunk).unwrap_or("x"));
    }
    let (s, s2) = (ua(&d), ua(&d2));
    let t = std::time::Instant::now();
    let p = layout(&d, &s, 1024);
    let p2 = layout(&d2, &s2, 1024);
    let ms = t.elapsed().as_millis();
    std::println!("5 MB: {} + {} items in {ms} ms", p.items.len(), p2.items.len());
    assert!(ms < 1000, "{ms} ms");
    let t = std::time::Instant::now();
    let mut px = vec![0u32; 1024 * 700];
    for y in (0..p.height).step_by(700) {
        p.paint(&mut Canvas::new(&mut px, 1024, 700), y, (0, 0));
    }
    std::println!("painted {} screens in {} ms", p.height / 700, t.elapsed().as_millis());
}

