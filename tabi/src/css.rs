//! CSS: style sheets to computed styles, written for tabi from the CSS
//! specifications (Syntax 3, Selectors 4, Cascade 4, Values 4, Color 4,
//! Media Queries 4).
//!
//! - [`parse_sheet`] / [`parse_declarations`]: text to rules, with CSS
//!   error recovery; `@media` evaluated for a 1024 px wide screen.
//! - [`parse_selector_list`] / [`Selector::matches`]: also used by the ad
//!   blocker for element hiding.
//! - [`compute`]: the cascade, giving a [`crate::style::Style`] to every
//!   node.
//! - [`style_links`] / [`style_blocks`] / [`style_sources`]: the sheets a
//!   document asks for.
//!
//! Robustness: no input makes it panic, recurse deeper than a fixed cap,
//! or do more than roughly linear work per rule and element.

mod cascade;
mod parser;
mod selector;
mod tokenizer;
mod ua;
mod values;

#[cfg(test)]
mod tests;

use alloc::string::String;
use alloc::vec::Vec;

use crate::dom::{Dom, NodeId, DOCUMENT};

pub use cascade::compute;
pub use parser::{media_matches, parse_declarations, parse_sheet, Sheet};
pub use selector::{parse_selector_list, Selector};
pub use ua::UA_SHEET;
pub use values::{Declaration, VIEWPORT_HEIGHT, VIEWPORT_WIDTH};

/// A style sheet a document uses, in document order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleSource {
    /// `<link rel=stylesheet href=...>`: the href, still relative.
    Link(String),
    /// The text of a `<style>` element.
    Inline(String),
}

fn has_token(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case(word))
}

/// The CSS sheets of `dom` that apply to the screen, in document order
/// (the order matters for the cascade): `<link rel=stylesheet>` (not
/// alternate) and `<style>`, with a `media` attribute that matches and a
/// `type` that is CSS.
pub fn style_sources(dom: &Dom) -> Vec<StyleSource> {
    let mut out = Vec::new();
    for n in dom.descendants(DOCUMENT) {
        let Some(e) = dom.element(n) else { continue };
        if let Some(t) = e.attr("type") {
            let t = t.trim();
            if !t.is_empty() && !t.eq_ignore_ascii_case("text/css") {
                continue;
            }
        }
        if !e.attr("media").is_none_or(media_matches) {
            continue;
        }
        match e.name.as_str() {
            "link" => {
                let rel = e.attr("rel").unwrap_or("");
                let href = e.attr("href").unwrap_or("").trim();
                if has_token(rel, "stylesheet") && !has_token(rel, "alternate") && !href.is_empty() && !disabled(dom, n) {
                    out.push(StyleSource::Link(String::from(href)));
                }
            }
            "style" => out.push(StyleSource::Inline(dom.text_content(n))),
            _ => {}
        }
    }
    out
}

fn disabled(dom: &Dom, n: NodeId) -> bool {
    dom.attr(n, "disabled").is_some()
}

/// The `href`s of the style sheets `dom` links to (see [`style_sources`]).
pub fn style_links(dom: &Dom) -> Vec<String> {
    style_sources(dom)
        .into_iter()
        .filter_map(|s| match s {
            StyleSource::Link(h) => Some(h),
            _ => None,
        })
        .collect()
}

/// The texts of the `<style>` elements of `dom` (see [`style_sources`]).
pub fn style_blocks(dom: &Dom) -> Vec<String> {
    style_sources(dom)
        .into_iter()
        .filter_map(|s| match s {
            StyleSource::Inline(t) => Some(t),
            _ => None,
        })
        .collect()
}
