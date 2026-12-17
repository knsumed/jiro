//! Tests of the whole pipeline: sheets and hand-built trees to styles.

use super::*;
use crate::dom::{Element, NodeKind};
use crate::style::{Align, Display, Length, ListStyle, Style, WhiteSpace, BOTTOM, LEFT, RIGHT, TOP};
use alloc::format;
use alloc::vec;

fn el(d: &mut Dom, parent: NodeId, name: &str, attrs: &[(&str, &str)]) -> NodeId {
    let mut e = Element::new(name);
    for (k, v) in attrs {
        e.set_attr(k, v);
    }
    d.append(parent, NodeKind::Element(e))
}

fn text(d: &mut Dom, parent: NodeId, s: &str) -> NodeId {
    d.append(parent, NodeKind::Text(s.into()))
}

/// html > (head > style), body > ...: returns the dom, html and body.
fn page() -> (Dom, NodeId, NodeId) {
    let mut d = Dom::new();
    let html = el(&mut d, DOCUMENT, "html", &[]);
    let head = el(&mut d, html, "head", &[]);
    el(&mut d, head, "title", &[]);
    let body = el(&mut d, html, "body", &[]);
    (d, html, body)
}

fn run(d: &Dom, css: &str) -> Vec<Style> {
    compute(d, &[parse_sheet(css)], &[])
}

/// One element `name` with `attrs` in a body, styled by `css`.
fn one(name: &str, attrs: &[(&str, &str)], css: &str) -> Style {
    let (mut d, _, body) = page();
    let e = el(&mut d, body, name, attrs);
    run(&d, css)[e as usize]
}

#[test]
fn user_agent_defaults() {
    let (mut d, html, body) = page();
    let p = el(&mut d, body, "p", &[]);
    let h1 = el(&mut d, body, "h1", &[]);
    let h2 = el(&mut d, body, "h2", &[]);
    let ul = el(&mut d, body, "ul", &[]);
    let li = el(&mut d, ul, "li", &[]);
    let ul2 = el(&mut d, li, "ul", &[]);
    let ol = el(&mut d, body, "ol", &[]);
    let a = el(&mut d, p, "a", &[("href", "/x")]);
    let at = text(&mut d, a, "link");
    let anchor = el(&mut d, p, "a", &[("name", "x")]);
    let b = el(&mut d, p, "b", &[]);
    let em = el(&mut d, p, "em", &[]);
    let pre = el(&mut d, body, "pre", &[]);
    let input = el(&mut d, body, "input", &[("type", "text")]);
    let hidden_in = el(&mut d, body, "input", &[("type", "HIDDEN")]);
    let script = el(&mut d, body, "script", &[]);
    let hid = el(&mut d, body, "div", &[("hidden", "")]);
    let table = el(&mut d, body, "table", &[]);
    let tbody = el(&mut d, table, "tbody", &[]);
    let tr = el(&mut d, tbody, "tr", &[]);
    let td = el(&mut d, tr, "td", &[]);
    let th = el(&mut d, tr, "th", &[]);
    let span = el(&mut d, body, "span", &[]);
    let custom = el(&mut d, body, "my-widget", &[]);
    let s = run(&d, "");
    assert_eq!(s[DOCUMENT as usize].display, Display::Block);
    assert_eq!(s[html as usize].display, Display::Block);
    assert_eq!(s[html as usize].background, Some(0xffffff));
    assert_eq!(s[d.children(html)[0] as usize].display, Display::None);
    assert_eq!(s[body as usize].margin, [Length::Px(8); 4]);
    assert_eq!(s[p as usize].margin, [Length::Px(16), Length::Px(0), Length::Px(16), Length::Px(0)]);
    assert_eq!(s[h1 as usize].font_size, 32);
    assert!(s[h1 as usize].bold);
    assert_eq!(s[h1 as usize].scale(), 2);
    assert_eq!(s[h1 as usize].margin[TOP], Length::Px(21));
    assert_eq!(s[h2 as usize].font_size, 24);
    assert_eq!(s[ul as usize].padding[LEFT], 40);
    assert_eq!(s[ul as usize].list_style, ListStyle::Disc);
    assert_eq!(s[li as usize].display, Display::ListItem);
    assert_eq!(s[ul2 as usize].list_style, ListStyle::Circle);
    assert_eq!(s[ul2 as usize].margin[TOP], Length::Px(0));
    assert_eq!(s[ol as usize].list_style, ListStyle::Decimal);
    assert_eq!(s[a as usize].color, 0x0000ee);
    assert!(s[a as usize].underline);
    assert!(s[at as usize].underline);
    assert_eq!(s[at as usize].color, 0x0000ee);
    assert_eq!(s[at as usize].display, Display::Inline);
    assert!(!s[anchor as usize].underline);
    assert!(s[b as usize].bold);
    assert!(s[em as usize].italic);
    assert_eq!(s[pre as usize].white_space, WhiteSpace::Pre);
    assert_eq!(s[input as usize].display, Display::InlineBlock);
    assert_eq!(s[input as usize].border_width, [1; 4]);
    assert_eq!(s[hidden_in as usize].display, Display::None);
    assert_eq!(s[script as usize].display, Display::None);
    assert_eq!(s[hid as usize].display, Display::None);
    assert_eq!(s[table as usize].display, Display::Table);
    assert_eq!(s[tbody as usize].display, Display::Block);
    assert_eq!(s[tr as usize].display, Display::TableRow);
    assert_eq!(s[td as usize].display, Display::TableCell);
    assert_eq!(s[td as usize].padding, [1; 4]);
    assert!(s[th as usize].bold);
    assert_eq!(s[th as usize].text_align, Align::Center);
    assert_eq!(s[span as usize].display, Display::Inline);
    assert_eq!(s[custom as usize].display, Display::Inline);
    assert_eq!(s.len(), d.len());
}

#[test]
fn cascade_specificity_then_order() {
    let at = &[("id", "a"), ("class", "x y")];
    assert_eq!(one("div", at, "#a { color: red } .x { color: blue } div { color: green }").color, 0xff0000);
    assert_eq!(one("div", at, "div { color: green } .x.y { color: blue } .x { color: red }").color, 0x0000ff);
    assert_eq!(one("div", at, ".x { color: red } .y { color: blue }").color, 0x0000ff);
    assert_eq!(one("div", at, ".y { color: blue } .x { color: red }").color, 0xff0000);
    assert_eq!(one("div", at, "body div { color: red } div { color: blue }").color, 0xff0000);
    assert_eq!(one("div", at, ":where(#a) { color: red } div { color: blue }").color, 0x0000ff);
    assert_eq!(one("div", at, ":is(#a, p) { color: red } .x.y.x { color: blue }").color, 0xff0000);
    // A rule with several selectors applies with its most specific match.
    assert_eq!(one("div", at, "p, #a { color: red } .x { color: blue }").color, 0xff0000);
    // Later sheets come later in the order.
    let (mut d, _, body) = page();
    let e = el(&mut d, body, "div", at);
    let s = compute(&d, &[parse_sheet(".x { color: red }"), parse_sheet(".x { color: blue }")], &[]);
    assert_eq!(s[e as usize].color, 0x0000ff);
}

#[test]
fn important_and_inline_style() {
    let at = |st: &'static str| [("id", "a"), ("class", "x"), ("style", st)];
    assert_eq!(one("div", &at(""), ".x { color: red !important } #a { color: blue }").color, 0xff0000);
    assert_eq!(one("div", &at("color: green"), "#a { color: blue }").color, 0x008000);
    assert_eq!(one("div", &at("color: green"), "#a { color: blue !important }").color, 0x0000ff);
    assert_eq!(one("div", &at("color: green !important"), "#a { color: blue !important }").color, 0x008000);
    assert_eq!(one("div", &at("color: green; color: navy"), "").color, 0x000080);
    // An important author declaration beats the UA, a normal one too;
    // inline style with garbage keeps its good parts.
    assert_eq!(one("div", &at("display: inline;;color: ;; } margin-top: 2px; margin-top: 3px"), "").display, Display::Inline);
    assert_eq!(one("div", &at("display: inline;;color: ;; } margin-top: 2px; margin-top: 3px"), "").margin[TOP], Length::Px(3));
    assert_eq!(one("script", &[], "script { display: block }").display, Display::Block);
    // Same importance, same specificity: the later one wins.
    assert_eq!(one("div", &at(""), ".x { color: red !important } .x { color: blue !important }").color, 0x0000ff);
}

#[test]
fn inheritance_and_keywords() {
    let (mut d, _, body) = page();
    let outer = el(&mut d, body, "div", &[("class", "o")]);
    let inner = el(&mut d, outer, "div", &[("class", "i")]);
    let t = text(&mut d, inner, "hi");
    let css = ".o { color: #123456; background: #eee; font-size: 20px; padding: 3px; font-weight: bold; font-style: italic;
                    text-align: center; white-space: nowrap; list-style-type: square; border: 1px solid red; width: 50% }";
    let s = run(&d, css);
    let i = s[inner as usize];
    assert_eq!(i.color, 0x123456);
    assert_eq!(i.font_size, 20);
    assert!(i.bold && i.italic);
    assert_eq!(i.text_align, Align::Center);
    assert_eq!(i.white_space, WhiteSpace::NoWrap);
    assert_eq!(i.list_style, ListStyle::Square);
    assert_eq!(i.background, None);
    assert_eq!(i.padding, [0; 4]);
    assert_eq!(i.border_width, [0; 4]);
    assert_eq!(i.width, Length::Auto);
    assert_eq!(s[t as usize].color, 0x123456);
    assert_eq!(s[t as usize].font_size, 20);
    // inherit / initial / unset.
    let s = run(&d, &format!("{css} .i {{ background: inherit; padding: inherit; color: initial; border: inherit; width: inherit }}"));
    let i = s[inner as usize];
    assert_eq!(i.background, Some(0xeeeeee));
    assert_eq!(i.padding, [3; 4]);
    assert_eq!(i.color, 0);
    assert_eq!(i.border_width, [1; 4]);
    assert_eq!(i.border_color, [0xff0000; 4]);
    assert_eq!(i.width, Length::Percent(5000));
    let s = run(&d, &format!("{css} .i {{ color: unset; font-size: initial; text-align: unset; padding: unset; font-weight: initial }}"));
    let i = s[inner as usize];
    assert_eq!(i.color, 0x123456);
    assert_eq!(i.font_size, 16);
    assert_eq!(i.text_align, Align::Center);
    assert!(!i.bold);
    let s = run(&d, &format!("{css} .i {{ all: initial }}"));
    assert_eq!(s[inner as usize].color, 0);
    assert_eq!(s[inner as usize].display, Display::Inline);
}

#[test]
fn font_sizes() {
    let (mut d, html, body) = page();
    let a = el(&mut d, body, "div", &[("class", "a")]);
    let b = el(&mut d, a, "div", &[("class", "b")]);
    let c = el(&mut d, b, "div", &[("class", "c")]);
    let h = el(&mut d, a, "h1", &[]);
    let fs = |css: &str, n: NodeId| run(&d, css)[n as usize].font_size;
    assert_eq!(fs(".a { font-size: 10px }", a), 10);
    assert_eq!(fs(".a { font-size: 10pt }", a), 13);
    assert_eq!(fs(".a { font-size: 2em } .b { font-size: 1.5em }", b), 48);
    assert_eq!(fs(".a { font-size: 150% }", a), 24);
    assert_eq!(fs(".a { font-size: 20px } .b { font-size: 50% }", b), 10);
    assert_eq!(fs("html { font-size: 10px } .a { font-size: 30px } .c { font-size: 2rem }", c), 20);
    assert_eq!(fs("html { font-size: 62.5% } .a { font-size: 1.6rem }", a), 16);
    assert_eq!(fs("html { font-size: 62.5% }", html), 10);
    assert_eq!(fs(".a { font-size: 20px }", h), 40);
    assert_eq!(fs(".a { font-size: xx-small }", a), 9);
    assert_eq!(fs(".a { font-size: x-small }", a), 10);
    assert_eq!(fs(".a { font-size: small }", a), 13);
    assert_eq!(fs(".a { font-size: medium }", a), 16);
    assert_eq!(fs(".a { font-size: large }", a), 18);
    assert_eq!(fs(".a { font-size: x-large }", a), 24);
    assert_eq!(fs(".a { font-size: xx-large }", a), 32);
    assert_eq!(fs(".a { font-size: 24px } .b { font-size: smaller }", b), 20);
    assert_eq!(fs(".a { font-size: 20px } .b { font-size: larger }", b), 24);
    assert_eq!(fs(".a { font-size: -2px }", a), 16);
    assert_eq!(fs(".a { font-size: max(1em, 20px) }", a), 20);
    assert_eq!(fs(".a { font-size: clamp(1rem, 10vw, 2rem) }", a), 32);
    assert_eq!(fs(".a { font: bold 12px/1.5 sans-serif }", a), 12);
    assert!(run(&d, ".a { font: italic bold 12px serif }")[a as usize].bold);
    assert_eq!(fs(".a { font-size: 0 }", a), 0);
}

#[test]
fn box_properties_resolve_em_with_own_font_size() {
    let s = one("p", &[], "p { font-size: 20px; margin: 1em 2em; padding: .5em 1rem 2px 0; border: .1em solid; width: 10em }");
    assert_eq!(s.margin, [Length::Px(20), Length::Px(40), Length::Px(20), Length::Px(40)]);
    assert_eq!(s.padding, [10, 16, 2, 0]);
    assert_eq!(s.border_width, [2; 4]);
    assert_eq!(s.width, Length::Px(200));
    let s = one("div", &[], "div { margin: 0 auto; width: 50%; max-width: 600px; min-width: 10%; height: 3em }");
    assert_eq!(s.margin, [Length::Px(0), Length::Auto, Length::Px(0), Length::Auto]);
    assert_eq!(s.width, Length::Percent(5000));
    assert_eq!(s.max_width, Length::Px(600));
    assert_eq!(s.min_width, Length::Percent(1000));
    assert_eq!(s.height, Length::Px(48));
    let s = one("div", &[], "div { margin: 5% -10px; padding: 10%; width: -5px; max-width: none }");
    assert_eq!(s.margin, [Length::Percent(500), Length::Px(-10), Length::Percent(500), Length::Px(-10)]);
    assert_eq!(s.padding, [0; 4], "percent padding has no containing width yet");
    assert_eq!(s.width, Length::Auto);
    assert_eq!(s.max_width, Length::Auto);
    let s = one("div", &[], "div { margin-inline: auto; padding-block: 4px 6px; margin-left: 3px; width: calc(100% / 4) }");
    assert_eq!(s.margin, [Length::Px(0), Length::Auto, Length::Px(0), Length::Px(3)]);
    assert_eq!(s.padding, [4, 0, 6, 0]);
    assert_eq!(s.width, Length::Percent(2500));
    // calc(% - px) cannot be stored: the earlier width stays.
    let s = one("div", &[], "div { width: 80%; width: calc(100% - 20px) }");
    assert_eq!(s.width, Length::Percent(8000));
    let s = one("div", &[], "div { width: fit-content; min-width: auto; height: auto }");
    assert_eq!((s.width, s.min_width, s.height), (Length::Auto, Length::Auto, Length::Auto));
}

#[test]
fn borders() {
    let s = one("div", &[], "div { color: blue; border: 2px solid }");
    assert_eq!(s.border_width, [2; 4]);
    assert_eq!(s.border_color, [0x0000ff; 4]);
    let s = one("div", &[], "div { border-width: 4px }");
    assert_eq!(s.border_width, [0; 4], "no style, no border");
    let s = one("div", &[], "div { border-style: solid }");
    assert_eq!(s.border_width, [3; 4], "medium");
    let s = one("div", &[], "div { border: 1px solid red; border-left: none; border-top-color: #0f0; border-bottom-width: thick }");
    assert_eq!(s.border_width, [1, 1, 5, 0]);
    assert_eq!(s.border_color[TOP], 0x00ff00);
    assert_eq!(s.border_color[RIGHT], 0xff0000);
    let s = one("div", &[], "div { border-style: solid dashed none; border-width: 1px 2px 3px 4px; border-color: red green }");
    assert_eq!(s.border_width, [1, 2, 0, 4]);
    assert_eq!(s.border_color, [0xff0000, 0x008000, 0xff0000, 0x008000]);
    let s = one("div", &[], "div { border-bottom: 0.5px solid #ccc; border-top: 1px hidden }");
    assert_eq!(s.border_width[BOTTOM], 1);
    assert_eq!(s.border_width[TOP], 0);
    let s = one("div", &[], "div { border: 3px dotted transparent; background: #808080 }");
    assert_eq!(s.border_color, [0x808080; 4], "transparent shows what is behind");
}

#[test]
fn colours_and_backgrounds() {
    let c = |css: &str| one("div", &[], css);
    assert_eq!(c("div { color: rgb(10, 20, 30) }").color, 0x0a141e);
    assert_eq!(c("div { color: #abc }").color, 0xaabbcc);
    assert_eq!(c("div { color: hsl(0, 100%, 50%) }").color, 0xff0000);
    assert_eq!(c("div { color: Tomato }").color, 0xff6347);
    assert_eq!(c("div { color: rgba(0, 0, 0, 0.5) }").color, 0x7f7f7f, "blended over white");
    assert_eq!(c("div { color: red; color: nonsense }").color, 0xff0000);
    assert_eq!(c("div { background: red }").background, Some(0xff0000));
    assert_eq!(c("div { background-color: #ff000080 }").background, Some(0xff7f7f));
    assert_eq!(c("div { background-color: #ff00007f }").background, None);
    assert_eq!(c("div { background: transparent }").background, None);
    assert_eq!(c("div { background: url(a.png) no-repeat #123 left top }").background, Some(0x112233));
    assert_eq!(c("div { background: #fff; background: url(a.png) }").background, None);
    assert_eq!(c("div { background: linear-gradient(to right, #00f 0%, #fff 100%) }").background, Some(0x0000ff));
    assert_eq!(c("div { background-color: red; background-image: url(x.png) }").background, Some(0xff0000));
    assert_eq!(c("div { color: green; background: currentColor }").background, Some(0x008000));
    assert_eq!(c("div { color: green; border: 1px solid currentcolor }").border_color, [0x008000; 4]);
    // Transparent text takes the colour behind it.
    assert_eq!(c("div { background: navy; color: transparent }").color, 0x000080);
}

#[test]
fn text_and_display_properties() {
    let c = |css: &str| one("div", &[], css);
    assert_eq!(c("div { display: flex }").display, Display::Block);
    assert_eq!(c("div { display: grid }").display, Display::Block);
    assert_eq!(c("div { display: inline-flex }").display, Display::InlineBlock);
    assert_eq!(c("div { display: inline-grid }").display, Display::InlineBlock);
    assert_eq!(c("div { display: contents }").display, Display::Inline);
    assert_eq!(c("div { display: table-cell }").display, Display::TableCell);
    assert_eq!(c("div { display: list-item }").display, Display::ListItem);
    assert_eq!(c("div { display: none }").display, Display::None);
    assert_eq!(c("div { display: bogus }").display, Display::Block);
    assert_eq!(c("div { text-align: right }").text_align, Align::Right);
    assert_eq!(c("div { text-align: -webkit-center }").text_align, Align::Center);
    assert_eq!(c("div { text-align: justify }").text_align, Align::Left);
    assert_eq!(c("div { white-space: pre-wrap }").white_space, WhiteSpace::Pre);
    assert_eq!(c("div { white-space: pre-line }").white_space, WhiteSpace::Normal);
    assert!(c("div { text-decoration: underline dotted red }").underline);
    assert!(c("div { text-decoration-line: line-through }").strike);
    assert!(c("div { font-weight: 700 }").bold);
    assert!(!c("div { font-weight: 400 }").bold);
    assert!(c("div { font-weight: bolder }").bold);
    assert!(c("div { font-style: oblique 10deg }").italic);
    assert!(c("div { visibility: hidden }").hidden);
    assert_eq!(c("div { list-style: none }").list_style, ListStyle::None);
    assert_eq!(c("div { list-style: square inside }").list_style, ListStyle::Square);
    assert_eq!(c("div { list-style-type: lower-roman }").list_style, ListStyle::Decimal);
    assert_eq!(c("div { list-style: url(x.png) circle }").list_style, ListStyle::Circle);
    // visibility inherits and can be turned back on.
    let (mut d, _, body) = page();
    let a = el(&mut d, body, "div", &[("class", "a")]);
    let b = el(&mut d, a, "div", &[]);
    let v = el(&mut d, a, "div", &[("class", "v")]);
    let s = run(&d, ".a { visibility: hidden } .v { visibility: visible }");
    assert!(s[b as usize].hidden);
    assert!(!s[v as usize].hidden);
}

#[test]
fn decorations_reach_descendants() {
    let (mut d, _, body) = page();
    let a = el(&mut d, body, "a", &[("href", "x")]);
    let span = el(&mut d, a, "span", &[]);
    let t = text(&mut d, span, "x");
    let ib = el(&mut d, a, "span", &[("class", "ib")]);
    let s = run(&d, ".ib { display: inline-block }");
    assert!(s[span as usize].underline);
    assert!(s[t as usize].underline);
    assert!(!s[ib as usize].underline);
    let s = run(&d, "a { text-decoration: none }");
    assert!(!s[a as usize].underline && !s[t as usize].underline);
    let s = run(&d, "span { text-decoration: none }");
    assert!(s[t as usize].underline, "a child cannot remove its parent's line");
}

#[test]
fn display_none_subtrees() {
    let (mut d, _, body) = page();
    let a = el(&mut d, body, "div", &[("class", "a")]);
    let b = el(&mut d, a, "p", &[("class", "b")]);
    let t = text(&mut d, b, "x");
    let c = d.append(body, NodeKind::Comment("c".into()));
    let s = run(&d, ".a { display: none } .b { display: block }");
    assert_eq!(s[a as usize].display, Display::None);
    assert_eq!(s[b as usize].display, Display::None);
    assert_eq!(s[t as usize].display, Display::None);
    assert_eq!(s[c as usize].display, Display::None);
}

#[test]
fn media_rules_apply_by_width() {
    let css = "div { color: red }
               @media (max-width: 800px) { div { color: blue } }
               @media screen and (min-width: 801px) { div { color: green } }
               @media print { div { color: black } }";
    assert_eq!(one("div", &[], css).color, 0x008000);
}

#[test]
fn custom_properties() {
    let (mut d, html, body) = page();
    let a = el(&mut d, body, "div", &[("class", "a")]);
    let b = el(&mut d, a, "div", &[("class", "b")]);
    let css = ":root { --main: #f00; --pad: 4px; --both: var(--pad) 8px; --big: calc(var(--pad) * 2) }
               .a { color: var(--main); padding: var(--both); margin-top: var(--big) }
               .b { --main: blue; color: var(--main); border: var(--w, 3px) solid var(--nope, green) }";
    let s = run(&d, css);
    assert_eq!(s[a as usize].color, 0xff0000);
    assert_eq!(s[a as usize].padding, [4, 8, 4, 8]);
    assert_eq!(s[a as usize].margin[TOP], Length::Px(8));
    assert_eq!(s[b as usize].color, 0x0000ff);
    assert_eq!(s[b as usize].border_width, [3; 4]);
    assert_eq!(s[b as usize].border_color, [0x008000; 4]);
    assert_eq!(s[html as usize].color, 0);
    // A missing variable without fallback, or a cycle: the declaration is
    // dropped and the earlier one stays.
    let s = run(&d, ".a { color: red; color: var(--missing) } .b { --x: var(--y); --y: var(--x); color: blue; color: var(--x) }");
    assert_eq!(s[a as usize].color, 0xff0000);
    assert_eq!(s[b as usize].color, 0x0000ff);
    // Inline style can set variables; names are case-sensitive.
    let (mut d, _, body) = page();
    let e = el(&mut d, body, "div", &[("style", "--C: #0f0; color: var(--C); background: var(--c, #00f)")]);
    let s = run(&d, "");
    assert_eq!(s[e as usize].color, 0x00ff00);
    assert_eq!(s[e as usize].background, Some(0x0000ff));
    // Exponential self-reference is cut off by the length cap.
    let mut css = String::from(":root { --v0: xxxxxxxxxxxxxxxx; ");
    for i in 1..40 {
        css.push_str(&format!("--v{i}: var(--v{}) var(--v{}); ", i - 1, i - 1));
    }
    css.push_str("} div { color: var(--v39, red) }");
    let s = run(&d, &css);
    assert_eq!(s[e as usize].color, 0x00ff00);
}

#[test]
fn element_hiding_from_the_blocker() {
    let (mut d, _, body) = page();
    let ad = el(&mut d, body, "div", &[("id", "div-gpt-ad-123"), ("class", "slot")]);
    let inside = el(&mut d, ad, "p", &[]);
    let ok = el(&mut d, body, "div", &[("class", "content")]);
    let banner = el(&mut d, body, "aside", &[("class", "Ad-Banner wide")]);
    let mut hide = Vec::new();
    for s in ["div[id^=\"div-gpt-ad\"]", "aside[class*=\"ad-banner\" i]", ".never-there"] {
        hide.extend(parse_selector_list(s).unwrap());
    }
    let s = compute(&d, &[parse_sheet(".slot { display: block !important }")], &hide);
    assert_eq!(s[ad as usize].display, Display::None);
    assert_eq!(s[inside as usize].display, Display::None);
    assert_eq!(s[ok as usize].display, Display::Block);
    assert_eq!(s[banner as usize].display, Display::None);
}

#[test]
fn easylist_selectors_parse() {
    let good = [
        ".ad-banner",
        "#ad_main",
        "div[id^=\"div-gpt-ad\"]",
        "a[href^=\"https://ad.doubleclick.net/\"]",
        "ins.adsbygoogle[data-ad-client]",
        "[data-ad-slot]",
        "div[class*=\"sponsored\" i]",
        "aside:not(.related)",
        ".ads > .item",
        "iframe[src*=\"ads\"]",
        "div[aria-label=\"Ads\"]",
        "[id^=\"google_ads_iframe_\"]",
        "[class^=\"ad-\"]",
        "div[id*=\"banner\"]",
        "a[href*=\"/aff/\"] > img",
        ".topbar + .ad",
        "#content ~ .promo",
        "div:not([class]):not([id]) > a[target=\"_blank\"]",
        "table[width=\"100%\"] td[align=\"center\"]",
        "li:nth-child(3) > .ad",
        "img[width=\"728\"][height=\"90\"]",
        "[href*=\".club/\"][target]",
    ];
    for s in good {
        assert!(parse_selector_list(s).is_some(), "{s}");
    }
    let bad = [
        "div:-abp-has(> span:-abp-contains(Sponsored))",
        "div:has(> .ad)",
        "div:has-text(Ad)",
        ".x:xpath(//div)",
        ".x:upward(2)",
        ".x:matches-css(display: block)",
        "div:style(display: none !important)",
        "p:remove()",
    ];
    for s in bad {
        assert!(parse_selector_list(s).is_none(), "{s}");
    }
}

#[test]
fn presentational_hints() {
    let (mut d, _, body) = page();
    let table = el(&mut d, body, "table", &[("bgcolor", "ff0000"), ("border", "1"), ("width", "80%"), ("align", "center"), ("cellpadding", "4")]);
    let tr = el(&mut d, table, "tr", &[]);
    let td = el(&mut d, tr, "td", &[("align", "right"), ("nowrap", ""), ("width", "100")]);
    let font = el(&mut d, td, "font", &[("color", "#00f"), ("size", "+2")]);
    let huge = el(&mut d, td, "font", &[("size", "+2147483647")]);
    let tiny = el(&mut d, td, "font", &[("size", "-2147483647")]);
    let center = el(&mut d, body, "center", &[]);
    let pdiv = el(&mut d, body, "div", &[("align", "center"), ("class", "x")]);
    let s = run(&d, "");
    assert_eq!(s[table as usize].background, Some(0xff0000));
    assert_eq!(s[table as usize].border_width, [1; 4]);
    assert_eq!(s[table as usize].width, Length::Percent(8000));
    assert_eq!(s[table as usize].margin[LEFT], Length::Auto);
    assert_eq!(s[td as usize].text_align, Align::Right);
    assert_eq!(s[td as usize].white_space, WhiteSpace::NoWrap);
    assert_eq!(s[td as usize].width, Length::Px(100));
    assert_eq!(s[td as usize].border_width, [1; 4]);
    assert_eq!(s[td as usize].padding, [4; 4]);
    assert_eq!(s[font as usize].color, 0x0000ff);
    assert_eq!(s[font as usize].font_size, 24);
    assert_eq!(s[huge as usize].font_size, 48);
    assert_eq!(s[tiny as usize].font_size, 10);
    assert_eq!(s[center as usize].text_align, Align::Center);
    assert_eq!(s[center as usize].display, Display::Block);
    assert_eq!(s[pdiv as usize].text_align, Align::Center);
    // Author rules beat hints.
    let s = run(&d, ".x { text-align: left } table { background: white }");
    assert_eq!(s[pdiv as usize].text_align, Align::Left);
    assert_eq!(s[table as usize].background, Some(0xffffff));
}

#[test]
fn visually_hidden_content_is_not_shown() {
    let c = |css: &str| one("a", &[("class", "skip")], css).display;
    assert_eq!(c(".skip { position: absolute; left: -9999px }"), Display::None);
    assert_eq!(c(".skip { position: absolute !important; clip: rect(1px, 1px, 1px, 1px); width: 1px; height: 1px; overflow: hidden }"), Display::None);
    assert_eq!(c(".skip { position: absolute; width: 1px; height: 1px; overflow: hidden }"), Display::None);
    assert_eq!(c(".skip { position: fixed; top: -100em }"), Display::None);
    assert_eq!(c(".skip { position: absolute; clip-path: inset(50%) }"), Display::None);
    assert_eq!(c(".skip { position: absolute; left: 10px; top: 0 }"), Display::Inline);
    assert_eq!(c(".skip { position: relative; left: -9999px }"), Display::Inline);
    assert_eq!(c(".skip:not(:focus) { position: absolute; left: -9999px }"), Display::None);
}

#[test]
fn style_sheet_discovery() {
    let (mut d, html, body) = page();
    let head = d.children(html)[0];
    el(&mut d, head, "link", &[("rel", "stylesheet"), ("href", "a.css")]);
    el(&mut d, head, "link", &[("rel", "Stylesheet preload"), ("href", " b.css "), ("media", "screen and (min-width: 600px)")]);
    el(&mut d, head, "link", &[("rel", "stylesheet"), ("href", "print.css"), ("media", "print")]);
    el(&mut d, head, "link", &[("rel", "alternate stylesheet"), ("href", "alt.css")]);
    el(&mut d, head, "link", &[("rel", "icon"), ("href", "f.ico")]);
    el(&mut d, head, "link", &[("rel", "stylesheet"), ("href", "")]);
    let st = el(&mut d, head, "style", &[]);
    text(&mut d, st, "p { color: red }");
    let st2 = el(&mut d, body, "style", &[("media", "print")]);
    text(&mut d, st2, "p { color: blue }");
    let st3 = el(&mut d, body, "style", &[("type", "text/less")]);
    text(&mut d, st3, "p { color: green }");
    el(&mut d, body, "link", &[("rel", "stylesheet"), ("href", "late.css"), ("media", "all")]);
    assert_eq!(style_links(&d), ["a.css", "b.css", "late.css"]);
    assert_eq!(style_blocks(&d), ["p { color: red }"]);
    assert_eq!(
        style_sources(&d),
        [
            StyleSource::Link("a.css".into()),
            StyleSource::Link("b.css".into()),
            StyleSource::Inline("p { color: red }".into()),
            StyleSource::Link("late.css".into()),
        ]
    );
}

#[test]
fn error_recovery_end_to_end() {
    let css = "@charset \"utf-8\"; p { color: red; } div:has(p) { color: blue } }}} @foo bar { baz }
               p:foo { color: green } p { margin-top: 5px; color: ; } p { padding: 1px !ie } p { font-size: 20px";
    let s = one("p", &[], css);
    assert_eq!(s.color, 0xff0000);
    assert_eq!(s.margin[TOP], Length::Px(5));
    assert_eq!(s.padding, [0; 4]);
}

// ---------------------------------------------------------------- robustness

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[(self.next() % v.len() as u64) as usize]
    }
}

const PIECES: &[&str] = &[
    "{", "}", "(", ")", "[", "]", ";", ":", ",", " ", "\n", "\"", "'", "\\", "/*", "*/", "!important", "@media ", "@import ",
    "@layer ", "@supports ", "screen", "and", "(min-width:", "600px", "url(", "var(", "--a", "--b:", "calc(", "min(", "clamp(",
    "+", "-", "*", "/", "#", ".", "#fff", "rgb(", "hsl(", "1", "0.5", "1e999", "-1e999", "%", "em", "px", "div", "p", "*",
    ">", "~", "|", "=", "^=", "$=", "*=", "~=", "|=", " i", ":not(", ":is(", ":nth-child(", "2n+1", "odd", "::before",
    ":hover", "color", "margin", "border", "font", "background", "display", "flex", "none", "inherit", "auto", "é", "\u{0}",
    "\u{fffd}", "<!--", "-->", "&", "a", "x", "@", "url(\"x\")", "--", "-\\", "\\31 ",
];

fn fuzz_dom() -> (Dom, Vec<NodeId>) {
    let (mut d, _, body) = page();
    let a = el(&mut d, body, "div", &[("id", "x"), ("class", "a b")]);
    let b = el(&mut d, a, "p", &[("lang", "en")]);
    let c = el(&mut d, b, "a", &[("href", "/")]);
    text(&mut d, c, "t");
    (d, vec![a, b, c])
}

#[test]
fn fuzz_never_panics() {
    let mut r = XorShift(0x9e3779b97f4a7c15);
    let (dom, nodes) = fuzz_dom();
    for round in 0..3000 {
        let n = (r.next() % 60) as usize;
        let mut s = String::new();
        for _ in 0..n {
            s.push_str(r.pick(PIECES));
        }
        let sheet = parse_sheet(&s);
        let decls = parse_declarations(&s);
        let _ = media_matches(&s);
        if let Some(list) = parse_selector_list(&s) {
            for sel in &list {
                for &n in &nodes {
                    let _ = sel.matches(&dom, n);
                }
                let _ = sel.specificity();
            }
        }
        if round % 10 == 0 {
            let mut d2 = dom.clone();
            d2.element_mut(nodes[1]).unwrap().set_attr("style", &s);
            let styles = compute(&d2, &[sheet], &parse_selector_list(&s).unwrap_or_default());
            assert_eq!(styles.len(), d2.len());
        }
        let _ = decls;
        // The same text as the value of every property tabi knows.
        let prop = r.pick(PROPS);
        let d = parse_declarations(&format!("{prop}: {s}"));
        if !d.is_empty() && round % 7 == 0 {
            let mut d2 = dom.clone();
            d2.element_mut(nodes[0]).unwrap().set_attr("style", &format!("--a: {s}; {prop}: {s}; color: var(--a)"));
            assert_eq!(compute(&d2, &[], &[]).len(), d2.len());
        }
    }
}

const PROPS: &[&str] = &[
    "display", "color", "background", "background-color", "background-image", "font-size", "font-weight", "font-style",
    "font", "text-decoration", "text-align", "white-space", "margin", "margin-top", "margin-inline", "padding",
    "padding-left", "border", "border-top", "border-width", "border-style", "border-color", "border-left-color",
    "width", "max-width", "min-width", "height", "list-style", "list-style-type", "visibility", "position", "left",
    "top", "inset", "clip", "clip-path", "all", "--x",
];

#[test]
fn hostile_nesting_is_bounded() {
    let n = 50_000;
    for open in ["{", "(", "[", ":not(", "@media screen {", "a{b:calc(", "url(", "\"", "/*", "var(", "rgb("] {
        let s = open.repeat(n);
        let _ = parse_sheet(&s);
        let _ = parse_declarations(&s);
        let _ = parse_selector_list(&s);
        let _ = media_matches(&s);
        let s = open.repeat(n) + "p{color:red}" + &"}".repeat(n);
        let _ = parse_sheet(&s);
    }
    // 10 000 nested elements.
    let (mut d, _, body) = page();
    let mut p = body;
    for _ in 0..10_000 {
        p = el(&mut d, p, "div", &[("class", "x")]);
    }
    text(&mut d, p, "deep");
    let s = run(&d, "div div div div .x { color: red } .x + .x, .x ~ .x { color: blue } div:not(:first-child) { margin: 1em }");
    assert_eq!(s[p as usize].color, 0xff0000);
}

// ---------------------------------------------------------------- timing

#[cfg(test)]
fn big_sheet(rules: usize) -> String {
    let mut s = String::new();
    for i in 0..rules {
        match i % 6 {
            0 => s.push_str(&format!(".c{i} .d{} > span {{ color: #{:06x}; margin: 1px 2em }}\n", i / 2, i * 2654435761 % 0xffffff)),
            1 => s.push_str(&format!("#id{i} {{ padding: {}px; border: 1px solid red }}\n", i % 20)),
            2 => s.push_str(&format!("div.cls{i}:not(.x) a:hover, ul li.k{i} {{ font-weight: bold; background: rgb(1,2,3) }}\n")),
            3 => s.push_str(&format!("[data-v=\"v{i}\"] {{ display: block !important; width: 50% }}\n")),
            4 => s.push_str(&format!("@media (max-width: {}px) {{ .m{i} {{ color: red }} }}\n", 300 + i % 1000)),
            _ => s.push_str(&format!("section article p.t{i}:nth-child(2n+1) {{ font-size: 1.{}em; --v{i}: {i}px }}\n", i % 9)),
        }
    }
    s
}

#[test]
#[ignore]
fn timing_parse_50000_rules() {
    let css = big_sheet(50_000);
    let t = std::time::Instant::now();
    let sheet = parse_sheet(&css);
    let el = t.elapsed();
    std::println!("parsed {} rules ({} KiB) in {:?}", sheet.len(), css.len() / 1024, el);
    assert!(sheet.len() > 40_000);
    assert!(el.as_millis() < 1000, "{el:?}");
}

#[test]
#[ignore]
fn timing_compute_5000_elements_5000_rules() {
    let (mut d, _, body) = page();
    let mut count = 0;
    let mut i = 0;
    while count < 5000 {
        let sec = el(&mut d, body, "section", &[("class", &format!("c{i}"))]);
        let art = el(&mut d, sec, "article", &[("class", &format!("d{}", i / 2))]);
        count += 2;
        for k in 0..8 {
            let j = i * 8 + k;
            let p = el(&mut d, art, "p", &[("class", &format!("t{j} cls{j}")), ("data-v", &format!("v{j}"))]);
            let span = el(&mut d, p, "span", &[("id", &format!("id{j}"))]);
            text(&mut d, span, "text");
            count += 2;
        }
        i += 1;
    }
    let sheet = parse_sheet(&big_sheet(5000));
    let t = std::time::Instant::now();
    let styles = compute(&d, &[sheet], &[]);
    let el = t.elapsed();
    std::println!("computed {} nodes against 5000 rules in {:?}", styles.len(), el);
    assert!(el.as_millis() < 1000, "{el:?}");
}

#[test]
#[ignore]
fn timing_element_hiding_20000_selectors() {
    let (mut d, _, body) = page();
    for i in 0..2500 {
        let div = el(&mut d, body, "div", &[("class", &format!("post p{i}")), ("id", &format!("post-{i}"))]);
        let a = el(&mut d, div, "a", &[("href", &format!("https://example.org/article/{i}")), ("target", "_blank")]);
        text(&mut d, a, "read");
    }
    let mut hide = Vec::new();
    for i in 0..20_000 {
        let s = match i % 5 {
            0 => format!(".ad-slot-{i}"),
            1 => format!("#banner_{i}"),
            2 => format!("a[href^=\"https://ads{i}.example.net/\"]"),
            3 => format!("a[href*=\"/track{i}/\"]"),
            _ => format!("div[id^=\"div-gpt-ad-{i}\"]"),
        };
        hide.extend(parse_selector_list(&s).unwrap());
    }
    let t = std::time::Instant::now();
    let styles = compute(&d, &[], &hide);
    let el = t.elapsed();
    std::println!("{} nodes, {} hiding selectors: {:?}", styles.len(), hide.len(), el);
    assert!(el.as_millis() < 1000, "{el:?}");
}

#[test]
fn indexed_matching_agrees_with_plain_matching() {
    let (mut d, _, body) = page();
    let values = ["", "ad", "ad-top", "x ad-top y", "https://ads.example.com/b.gif", "AD-TOP", "banner_ad", "adad", "abcdabcd"];
    let mut nodes = Vec::new();
    for (i, v) in values.iter().enumerate() {
        let div = el(&mut d, body, "div", &[("class", v), ("data-x", v), ("id", &format!("i{i}"))]);
        let a = el(&mut d, div, "a", &[("href", v), ("title", "t")]);
        let s = el(&mut d, div, "span", &[]);
        nodes.extend([div, a, s]);
    }
    let sels = [
        "[data-x]", "[data-x=ad]", "[data-x=\"\"]", "[data-x=AD-TOP]", "[data-x=ad-top i]", "[data-x^=ad]", "[data-x^=\"\"]",
        "[data-x^=AD i]", "[data-x$=top]", "[data-x$=\".gif\"]", "[data-x*=\"-top\"]", "[data-x*=ad]", "[data-x*=\"ads.example\"]",
        "[data-x*=\"bcda\"]", "[data-x*=\"BANNER\" i]", "[data-x~=ad-top]", "[data-x|=ad]", "a[href^=\"https://ads.\"]",
        "a[href*=\"example.com\"]", "a[href$=\"gif\"][title]", "[class^=\"ad-\"]", "div[class*=\"ad\"]", ".ad-top", "#i3",
        "div:not([data-x*=\"ad\"])", "span", "*", "[title=t] ~ span", "div > a[href^=ad]",
    ];
    for s in sels {
        let list = parse_selector_list(s).unwrap();
        let styles = compute(&d, &[], &list);
        for &n in &nodes {
            let parent = d.parent(n).unwrap();
            let want = list[0].matches(&d, n) || (parent != body && styles[parent as usize].display == Display::None);
            assert_eq!(styles[n as usize].display == Display::None, want, "{s} on node {n}");
        }
    }
}

/// Pages made to cost a lot in selector matching still style in bounded
/// time: once the steps are spent nothing more matches.
#[test]
fn costly_selectors_are_bounded() {
    let time = |html: &str, css: &str, hidden: &[&str]| {
        let dom = crate::html::parse_str(html);
        let sheet = parse_sheet(css);
        let hide: Vec<Selector> = hidden.iter().flat_map(|h| parse_selector_list(h).unwrap_or_default()).collect();
        let t = std::time::Instant::now();
        let s = compute(&dom, &[sheet], &hide);
        (t.elapsed().as_secs_f64(), s, dom)
    };
    let limit = if cfg!(debug_assertions) { 60.0 } else { 3.0 };
    let deep = format!("<q>{}x", "<div>".repeat(256));
    for css in ["div:is(:is(:is(q *) *) *) *{color:red}", ":is(:is(:is(:is(q *) *) *) *) *{color:red}"] {
        let (t, _, _) = time(&deep, css, &[]);
        assert!(t < limit, "{css}: {t} s");
    }
    let flat = format!("<q></q>{}", "<p>a</p>".repeat(25_000));
    for css in ["q ~ p ~ p{color:red}", "p:nth-last-of-type(2){color:red}", "p:nth-child(2 of :is(p ~ p)){color:red}"] {
        let (t, _, _) = time(&flat, css, &[]);
        assert!(t < limit, "{css}: {t} s");
    }
    // Hiding rules with :not(): when the steps run out, nothing is hidden
    // (never the whole page).
    let (t, s, dom) = time(&flat, "", &["q ~ p ~ p ~ p:not(.keep)", "p:not(.ad)"]);
    assert!(t < limit, "hidden: {t} s");
    let last = *dom.elements_named("p").last().unwrap();
    assert_ne!(s[last as usize].display, Display::None);
}
