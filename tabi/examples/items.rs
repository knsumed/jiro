//! Prints a page's display list (y order), to debug layout:
//!   cargo run --features std --example items -- FILE.html [CSS FILES...] [--from Y] [--to Y]
use tabi::{css, html, layout};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let src = std::fs::read(&a[1]).unwrap();
    let dom = html::parse(&src, None);
    let mut sheets = Vec::new();
    let mut from = 0; let mut to = 2000;
    let mut i = 2;
    while i < a.len() {
        if a[i] == "--from" { from = a[i+1].parse().unwrap(); i += 2; continue; }
        if a[i] == "--to" { to = a[i+1].parse().unwrap(); i += 2; continue; }
        sheets.push(css::parse_sheet(&String::from_utf8_lossy(&std::fs::read(&a[i]).unwrap())));
        i += 1;
    }
    for b in css::style_blocks(&dom) { sheets.push(css::parse_sheet(&b)); }
    let mut hidden = Vec::new();
    if let Ok(host) = std::env::var("BLOCK") {
        let mut b = tabi::blocker::Blocker::new();
        b.add_list(&std::fs::read_to_string("../root/arcane/system/blocker/easylist.txt").unwrap(), tabi::blocker::ListKind::Ads);
        b.add_list(&std::fs::read_to_string("../root/arcane/system/blocker/easyprivacy.txt").unwrap(), tabi::blocker::ListKind::Privacy);
        b.for_each_hidden_selector(&host, |s| if let Some(l) = css::parse_selector_list(s) { hidden.extend(l) });
        eprintln!("{} hidden selectors", hidden.len());
    }
    let styles = css::compute(&dom, &sheets, &hidden);
    let page = layout::layout(&dom, &styles, 1184);
    println!("height {} items {}", page.height, page.items.len());
    for it in &page.items {
        let b = it.bounds();
        if b.y < from || b.y > to { continue; }
        match it {
            layout::Item::Text { text, .. } => println!("{:5} {:5} text {:?}", b.x, b.y, text.chars().take(60).collect::<String>()),
            other => println!("{:5} {:5} {}x{} {:?}", b.x, b.y, b.w, b.h, format!("{:?}", other).chars().take(80).collect::<String>()),
        }
    }
}
