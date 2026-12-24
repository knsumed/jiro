//! Tests of the whole parser: decoding, tree shape, limits, forms.

use super::*;
use crate::dom::{NodeId, NodeKind, DOCUMENT};
use crate::url::Url;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

/// The tree as compact text: `<p class=x>"text"</p>`, comments as `<!x>`.
fn tree(dom: &Dom, root: NodeId) -> String {
    let mut out = String::new();
    // (node, closing?) stack: no recursion.
    let mut stack = vec![(root, false)];
    while let Some((n, closing)) = stack.pop() {
        match &dom.node(n).kind {
            NodeKind::Element(e) => {
                if closing {
                    if super::tree::is_void(&e.name) {
                        continue;
                    }
                    out.push_str("</");
                    out.push_str(&e.name);
                    out.push('>');
                    continue;
                }
                out.push('<');
                out.push_str(&e.name);
                for (k, v) in &e.attrs {
                    out.push(' ');
                    out.push_str(k);
                    if !v.is_empty() {
                        out.push('=');
                        out.push_str(v);
                    }
                }
                out.push('>');
                stack.push((n, true));
            }
            NodeKind::Text(t) => {
                out.push('"');
                out.push_str(t);
                out.push('"');
            }
            NodeKind::Comment(c) => {
                out.push_str("<!");
                out.push_str(c);
                out.push('>');
            }
            NodeKind::Document => {}
        }
        for &c in dom.children(n).iter().rev() {
            stack.push((c, false));
        }
    }
    out
}

fn body_of(dom: &Dom) -> NodeId {
    dom.elements_named("body")[0]
}

/// The inside of `<body>` for `src`.
fn body(src: &str) -> String {
    let dom = parse_str(src);
    check(&dom);
    let b = body_of(&dom);
    let t = tree(&dom, b);
    String::from(&t["<body>".len().min(t.len())..t.len().saturating_sub("</body>".len())])
}

/// Tree invariants: parent links agree with child lists, each node has one
/// parent, names are lowercase, html/head/body exist, depth is capped.
fn check(dom: &Dom) {
    let mut seen = vec![0u8; dom.len()];
    for (i, n) in dom.nodes.iter().enumerate() {
        for &c in &n.children {
            assert_eq!(dom.parent(c), Some(i as NodeId), "parent of {c}");
            seen[c as usize] += 1;
        }
        if let NodeKind::Element(e) = &n.kind {
            assert!(!e.name.bytes().any(|b| b.is_ascii_uppercase()), "{}", e.name);
            assert!(e.attrs.iter().all(|(k, _)| !k.bytes().any(|b| b.is_ascii_uppercase())));
        }
    }
    assert_eq!(seen[0], 0);
    assert!(seen[1..].iter().all(|&s| s == 1), "every node has exactly one parent");
    assert_eq!(dom.elements_named("html").len(), 1);
    assert_eq!(dom.elements_named("head").len(), 1);
    assert_eq!(dom.elements_named("body").len(), 1);
    // Depth: elements at most MAX_DEPTH, plus one leaf (text, void).
    let mut depth = vec![0usize; dom.len()];
    let mut stack = vec![DOCUMENT];
    while let Some(n) = stack.pop() {
        for &c in dom.children(n) {
            depth[c as usize] = depth[n as usize] + 1;
            stack.push(c);
        }
    }
    for (i, d) in depth.iter().enumerate() {
        let leaf = dom.children(i as NodeId).is_empty();
        assert!(*d <= MAX_DEPTH + leaf as usize, "node {i} at depth {d}");
    }
    assert!(dom.len() <= MAX_NODES + 3);
}

// ---- document structure

#[test]
fn empty_and_tiny_documents() {
    assert_eq!(tree(&parse(b"", None), DOCUMENT), "<html><head></head><body></body></html>");
    assert_eq!(tree(&parse(b"   \n", None), DOCUMENT), "<html><head></head><body></body></html>");
    assert_eq!(tree(&parse(b"hello", None), DOCUMENT), "<html><head></head><body>\"hello\"</body></html>");
    assert_eq!(
        tree(&parse(b"<!DOCTYPE html><title>T</title>  <p>x", None), DOCUMENT),
        "<html><head><title>\"T\"</title></head><body><p>\"x\"</p></body></html>"
    );
}

#[test]
fn explicit_structure_and_whitespace() {
    let src = "<!DOCTYPE html>\n<html lang=fr>\n <head>\n  <meta charset=utf-8>\n  <title> Hi  there </title>\n </head>\n <body class=b>\n  <p>a  b</p>\n </body>\n</html>\n";
    let dom = parse_str(src);
    check(&dom);
    assert_eq!(
        tree(&dom, DOCUMENT),
        "<html lang=fr><head><meta charset=utf-8><title>\" Hi  there \"</title></head><body class=b>\"\n  \"<p>\"a  b\"</p>\"\n \n\n\"</body></html>"
    );
    assert_eq!(dom.title().as_deref(), Some("Hi there"));
}

#[test]
fn head_elements_go_to_the_head() {
    let dom = parse_str("<link rel=stylesheet href=a.css><style>p{}</style><script>x()</script><p>t");
    check(&dom);
    let head = dom.elements_named("head")[0];
    let names: Vec<&str> = dom.children(head).iter().filter_map(|&c| dom.name(c)).collect();
    assert_eq!(names, ["link", "style", "script"]);
    // Between </head> and <body>: still the head.
    let dom = parse_str("<head></head><meta name=a><body>x");
    let head = dom.elements_named("head")[0];
    assert_eq!(tree(&dom, head), "<head><meta name=a></head>");
    // In the body: kept in place.
    assert_eq!(body("<p>x<style>a{}</style>"), "<p>\"x\"<style>\"a{}\"</style></p>");
}

#[test]
fn comments() {
    let dom = parse_str("<!--a--><html><!--b--><body><!--c--></body></html>");
    check(&dom);
    assert_eq!(tree(&dom, DOCUMENT), "<!a><html><!b><head></head><body><!c></body></html>");
}

#[test]
fn second_html_and_body_tags_merge() {
    let dom = parse_str("<body a=1><p>x<body a=2 b=3><html lang=en>");
    check(&dom);
    let b = body_of(&dom);
    assert_eq!(dom.attr(b, "a"), Some("1"));
    assert_eq!(dom.attr(b, "b"), Some("3"));
    assert_eq!(dom.attr(dom.elements_named("html")[0], "lang"), Some("en"));
}

#[test]
fn content_after_body_and_html_end_tags() {
    assert_eq!(body("<p>a</p></body>b</html> c"), "<p>\"a\"</p>\"b c\"");
}

// ---- auto-closing

#[test]
fn paragraphs() {
    assert_eq!(body("<p>a<p>b<div>c</div>"), "<p>\"a\"</p><p>\"b\"</p><div>\"c\"</div>");
    assert_eq!(body("<p>a<h1>b</h1>"), "<p>\"a\"</p><h1>\"b\"</h1>");
    assert_eq!(body("<p>a<ul><li>b</ul>"), "<p>\"a\"</p><ul><li>\"b\"</li></ul>");
    assert_eq!(body("<p>a<table></table>"), "<p>\"a\"</p><table></table>");
    assert_eq!(body("<p>a<hr>b"), "<p>\"a\"</p><hr>\"b\"");
    assert_eq!(body("<p>a<span>b</span>c</p>"), "<p>\"a\"<span>\"b\"</span>\"c\"</p>");
}

#[test]
fn stray_end_tags() {
    assert_eq!(body("a</p>b"), "\"a\"<p></p>\"b\"");
    assert_eq!(body("</div></span></table></td></tr></li></ul></form></select>x"), "\"x\"");
    assert_eq!(body("<div>a</span>b</div>"), "<div>\"ab\"</div>");
    assert_eq!(body("<span><div>a</span>b</div>c"), "<span><div>\"ab\"</div>\"c\"</span>");
    assert_eq!(body("x</br>y"), "\"x\"<br>\"y\"");
}

#[test]
fn headings_close_headings() {
    assert_eq!(body("<h1>a<h2>b</h1>c"), "<h1>\"a\"</h1><h2>\"b\"</h2>\"c\"");
}

#[test]
fn lists() {
    assert_eq!(
        body("<ul><li>a<li>b<ul><li>c</ul><li>d</ul>"),
        "<ul><li>\"a\"</li><li>\"b\"<ul><li>\"c\"</li></ul></li><li>\"d\"</li></ul>"
    );
    assert_eq!(body("<dl><dt>a<dd>b<dt>c</dl>"), "<dl><dt>\"a\"</dt><dd>\"b\"</dd><dt>\"c\"</dt></dl>");
    assert_eq!(body("<li>a<div>b<li>c"), "<li>\"a\"<div>\"b\"</div></li><li>\"c\"</li>");
}

#[test]
fn select_and_options() {
    assert_eq!(
        body("<select name=s><option>a<option selected>b<optgroup label=g><option>c</select>x"),
        "<select name=s><option>\"a\"</option><option selected>\"b\"</option><optgroup label=g><option>\"c\"</option></optgroup></select>\"x\""
    );
    // Tags other than options are dropped inside a select.
    assert_eq!(body("<select><b>x</b><option>y</select>"), "<select>\"x\"<option>\"y\"</option></select>");
    // An input closes the select.
    assert_eq!(body("<select><option>a<input name=i>"), "<select><option>\"a\"</option></select><input name=i>");
}

#[test]
fn buttons_and_anchors_do_not_nest() {
    assert_eq!(body("<button>a<button>b"), "<button>\"a\"</button><button>\"b\"</button>");
    assert_eq!(body("<a href=1>x<a href=2>y</a>"), "<a href=1>\"x\"</a><a href=2>\"y\"</a>");
}

#[test]
fn void_elements() {
    assert_eq!(
        body("a<br>b<img src=x alt=y>c<input name=q><wbr>d</img></input>"),
        "\"a\"<br>\"b\"<img src=x alt=y>\"c\"<input name=q><wbr>\"d\""
    );
    // "/>" on a normal HTML element is ignored.
    assert_eq!(body("<div/>x"), "<div>\"x\"</div>");
    assert_eq!(body("<image src=a>"), "<img src=a>");
}

// ---- formatting elements

#[test]
fn formatting_is_reopened_after_blocks() {
    assert_eq!(body("<p><b>x<p>y"), "<p><b>\"x\"</b></p><p><b>\"y\"</b></p>");
    assert_eq!(body("<b><i>x</b>y</i>z"), "<b><i>\"x\"</i></b><i>\"y\"</i>\"z\"");
    assert_eq!(body("<b>x</b>y"), "<b>\"x\"</b>\"y\"");
    assert_eq!(body("<a href=u><div>x</div></a>"), "<a href=u><div>\"x\"</div></a>");
}

#[test]
fn formatting_does_not_leak_out_of_cells() {
    assert_eq!(
        body("<table><tr><td><b>x</td><td>y</td></tr></table>z"),
        "<table><tbody><tr><td><b>\"x\"</b></td><td>\"y\"</td></tr></tbody></table>\"z\""
    );
}

#[test]
fn many_formatting_elements_stay_bounded() {
    // Each <p> would re-open every <b>: the list is capped, so the tree is too.
    let mut s = String::new();
    for i in 0..200 {
        s.push_str(&alloc::format!("<b id={i}>"));
    }
    for _ in 0..2000 {
        s.push_str("<p>x");
    }
    let dom = parse_str(&s);
    check(&dom);
    assert!(dom.len() < 2000 * 40, "{}", dom.len());
}

// ---- tables

#[test]
fn implied_table_parts() {
    assert_eq!(
        body("<table><tr><td>a<td>b<tr><th>c</table>"),
        "<table><tbody><tr><td>\"a\"</td><td>\"b\"</td></tr><tr><th>\"c\"</th></tr></tbody></table>"
    );
    assert_eq!(body("<table><td>a</table>"), "<table><tbody><tr><td>\"a\"</td></tr></tbody></table>");
    assert_eq!(
        body("<table><thead><tr><th>h<tbody><tr><td>d<tfoot><tr><td>f</table>"),
        "<table><thead><tr><th>\"h\"</th></tr></thead><tbody><tr><td>\"d\"</td></tr></tbody><tfoot><tr><td>\"f\"</td></tr></tfoot></table>"
    );
    assert_eq!(
        body("<table><caption>c</caption><col><tr><td>x</table>"),
        "<table><caption>\"c\"</caption><colgroup><col></colgroup><tbody><tr><td>\"x\"</td></tr></tbody></table>"
    );
}

#[test]
fn whitespace_in_tables_is_dropped() {
    assert_eq!(
        body("<table>\n <tr>\n  <td> a </td>\n </tr>\n</table>"),
        "<table><tbody><tr><td>\" a \"</td></tr></tbody></table>"
    );
}

#[test]
fn foster_parenting() {
    assert_eq!(body("<table>oops<tr><td>a</table>"), "\"oops\"<table><tbody><tr><td>\"a\"</td></tr></tbody></table>");
    assert_eq!(
        body("<table><div>x</div><tr><td>a</table>"),
        "<div>\"x\"</div><table><tbody><tr><td>\"a\"</td></tr></tbody></table>"
    );
    assert_eq!(body("<p>a<table>b</table>"), "<p>\"a\"</p>\"b\"<table></table>");
}

#[test]
fn nested_tables_and_stray_div_end_in_cells() {
    assert_eq!(
        body("<table><tr><td><div>a</div></div><table><tr><td>in</td></tr></table>b</td></tr></table>"),
        "<table><tbody><tr><td><div>\"a\"</div><table><tbody><tr><td>\"in\"</td></tr></tbody></table>\"b\"</td></tr></tbody></table>"
    );
    // </div> cannot close a div outside the cell.
    assert_eq!(
        body("<div><table><tr><td>a</div>b</td></tr></table>c</div>d"),
        "<div><table><tbody><tr><td>\"ab\"</td></tr></tbody></table>\"c\"</div>\"d\""
    );
    // <table> in a table closes the first one.
    assert_eq!(body("<table><table>"), "<table></table><table></table>");
}

// ---- text-only elements

#[test]
fn script_with_markup_inside() {
    let dom = parse_str("<div><script>if (a < b) { x = '</div>'; y = '<!--'; }</script>after</div>");
    check(&dom);
    let s = dom.elements_named("script")[0];
    assert_eq!(dom.text_content(s), "if (a < b) { x = '</div>'; y = '<!--'; }");
    let div = dom.elements_named("div")[0];
    assert_eq!(dom.children(div).len(), 2, "{}", tree(&dom, DOCUMENT));
    assert_eq!(dom.text_content(div), "if (a < b) { x = '</div>'; y = '<!--'; }after");
}

#[test]
fn script_escape_with_nested_script_tag() {
    let dom = parse_str("<script><!--\ndocument.write('<script></script>');\n--></script><p>x");
    check(&dom);
    let s = dom.elements_named("script")[0];
    assert_eq!(dom.text_content(s), "<!--\ndocument.write('<script></script>');\n-->");
    assert_eq!(dom.elements_named("p").len(), 1);
}

#[test]
fn textarea_and_pre() {
    assert_eq!(
        body("<textarea name=t>\nline &amp; <b>x</b>\n</textarea>"),
        "<textarea name=t>\"line & <b>x</b>\n\"</textarea>"
    );
    assert_eq!(body("<pre>\n\na</pre>"), "<pre>\"\na\"</pre>");
    assert_eq!(body("<pre>a\n</pre>"), "<pre>\"a\n\"</pre>");
}

#[test]
fn noscript_is_parsed_as_html() {
    assert_eq!(body("x<noscript><p>Enable JS</p></noscript>"), "\"x\"<noscript><p>\"Enable JS\"</p></noscript>");
    let dom = parse_str("<head><noscript><link rel=stylesheet href=n.css></noscript></head><body>x");
    check(&dom);
    let head = dom.elements_named("head")[0];
    assert_eq!(tree(&dom, head), "<head><noscript><link rel=stylesheet href=n.css></noscript></head>");
    // Other content in a head noscript ends the head.
    let dom = parse_str("<head><noscript><img src=pixel.gif></noscript></head><body>x");
    check(&dom);
    assert_eq!(dom.elements_named("img").len(), 1);
    assert_eq!(dom.ancestor_named(dom.elements_named("img")[0], "body"), Some(body_of(&dom)));
}

#[test]
fn plaintext_and_xmp() {
    assert_eq!(body("<plaintext><b>x</b>"), "<plaintext>\"<b>x</b>\"</plaintext>");
    assert_eq!(body("<xmp><b>&amp;</b></xmp>y"), "<xmp>\"<b>&amp;</b>\"</xmp>\"y\"");
}

#[test]
fn svg_self_closing() {
    assert_eq!(
        body("<svg viewBox='0 0 1 1'><path d='M0'/><circle r=1></circle></svg>x"),
        "<svg viewbox=0 0 1 1><path d=M0></path><circle r=1></circle></svg>\"x\""
    );
    assert_eq!(body("<svg><![CDATA[a<b]]></svg>"), "<svg>\"a<b\"</svg>");
}

// ---- text and encodings

#[test]
fn entities_in_text_and_attributes() {
    assert_eq!(
        body("<p title='&quot;A&quot; &amp; B'>caf&eacute; &#8217;n&rsquo; &hellip; &copy 2024 &nbsp;&lt;tag&gt;</p>"),
        "<p title=\"A\" & B>\"café \u{2019}n\u{2019} … © 2024 \u{a0}<tag>\"</p>"
    );
    assert_eq!(body("<a href='/s?a=1&b=2&amp;c=3&copy=4'>"), "<a href=/s?a=1&b=2&c=3&copy=4></a>");
}

#[test]
fn invalid_utf8_becomes_replacement_characters() {
    let dom = parse(b"<p>caf\xc3\xa9 \xff\xfe bad \xc3</p>", None);
    check(&dom);
    let p = dom.elements_named("p")[0];
    assert_eq!(dom.text_content(p), "café \u{FFFD}\u{FFFD} bad \u{FFFD}");
    let dom = parse(b"<p a=\"\xe2\x82\">x", None);
    assert_eq!(dom.attr(dom.elements_named("p")[0], "a"), Some("\u{FFFD}"));
}

#[test]
fn line_endings_and_nul() {
    assert_eq!(body("<p>a\r\nb\rc\0d</p>"), "<p>\"a\nb\nc\u{FFFD}d\"</p>");
}

#[test]
fn charset_from_http() {
    let dom = parse(b"<p>caf\xe9 \x92</p>", Some("ISO-8859-1"));
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "café \u{2019}");
    let dom = parse(b"<p>\xa4 \x80</p>", Some("iso-8859-15"));
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "€ \u{80}");
    let dom = parse(b"<p>caf\xe9</p>", Some("windows-1252"));
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "café");
    // Unknown labels fall back to the page or UTF-8.
    let dom = parse("<p>café</p>".as_bytes(), Some("x-klingon"));
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "café");
}

#[test]
fn charset_from_meta() {
    let dom = parse(b"<html><head><meta charset=\"windows-1252\"><title>caf\xe9</title>", None);
    assert_eq!(dom.title().as_deref(), Some("café"));
    let dom = parse(b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=iso-8859-1\"><p>\xe0", None);
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "à");
    // A meta inside a comment does not count.
    let dom = parse(b"<!-- <meta charset=latin1> --><p>\xc3\xa9", None);
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "é");
    // HTTP wins over meta, a BOM wins over both.
    let dom = parse(b"<meta charset=latin1><p>\xc3\xa9", Some("utf-8"));
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "é");
    let dom = parse(b"\xef\xbb\xbf<p>\xc3\xa9", Some("latin1"));
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "é");
    // A meta claiming UTF-16 on an ASCII-readable page means UTF-8.
    let dom = parse(b"<meta charset=utf-16><p>\xc3\xa9", None);
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "é");
}

#[test]
fn utf16_with_bom() {
    let mut src = vec![0xff, 0xfe];
    for u in "<p>é😀</p>".encode_utf16() {
        src.extend_from_slice(&u.to_le_bytes());
    }
    let dom = parse(&src, None);
    assert_eq!(dom.text_content(dom.elements_named("p")[0]), "é😀");
    let mut src = vec![0xfe, 0xff];
    for u in "<p>x".encode_utf16() {
        src.extend_from_slice(&u.to_be_bytes());
    }
    src.push(0); // odd length
    let dom = parse(&src, None);
    check(&dom);
}

#[test]
fn prescan_finds_labels() {
    assert_eq!(prescan(b"<META CHARSET='UTF-8'>").as_deref(), Some("UTF-8"));
    assert_eq!(prescan(b"<meta content='text/html;charset=\"koi8-r\"' http-equiv=content-type>").as_deref(), Some("koi8-r"));
    assert_eq!(prescan(b"<meta name=x content='charset=y'>"), None);
    assert_eq!(prescan(b"<metal charset=x>"), None);
    assert_eq!(prescan(b"<meta charset"), None);
    assert_eq!(encoding_for_label(" Latin1 "), Some(Encoding::Windows1252));
    assert_eq!(encoding_for_label("utf8"), Some(Encoding::Utf8));
    assert_eq!(encoding_for_label("shift_jis"), None);
}

// ---- limits (Review Focus)

#[test]
fn ten_thousand_nested_divs() {
    let mut s = String::new();
    for _ in 0..10_000 {
        s.push_str("<div>");
    }
    s.push_str("deep");
    for _ in 0..10_000 {
        s.push_str("</div>");
    }
    s.push_str("<p>after");
    let dom = parse_str(&s);
    check(&dom);
    assert_eq!(dom.elements_named("div").len(), 10_000);
    assert!(dom.text_content(DOCUMENT).contains("deep"));
    assert_eq!(dom.elements_named("p").len(), 1);
}

#[test]
fn deep_nesting_of_every_kind() {
    for open in ["<span>", "<b>", "<table><tr><td>", "<ul><li>", "<svg>", "<select>", "<a href=x>", "<p><div>"] {
        let s = open.repeat(5000) + "x";
        let dom = parse_str(&s);
        check(&dom);
    }
}

/// Adversarial shapes at full size: each must parse in well under a second
/// (release build; slow and so skipped in debug builds).
#[test]
#[cfg_attr(debug_assertions, ignore)]
fn five_megabytes_of_hostile_shapes() {
    let shapes = [
        "<div>",
        "<b>",
        "<svg><g>",
        "<table><tr><td>",
        "<p><b><i><u><s>x",
        "</div></span></td>",
        "<a href=x>",
        "&amp;&#1234;&eacute",
        "<!-- - -- -->",
        "<script>--<!--<script>",
        "<x a=1 b=2 c=3 d=4 e=5 f=6 g=7 h=8>",
    ];
    for shape in shapes {
        let s = shape.repeat((5 << 20) / shape.len());
        let t0 = std::time::Instant::now();
        let dom = parse_str(&s);
        let took = t0.elapsed();
        check(&dom);
        if !cfg!(debug_assertions) {
            assert!(took.as_millis() < 1000, "{shape}: {took:?}");
        }
    }
}

#[test]
fn many_stray_end_tags() {
    let s = "</div></p></td></table></b></a></li></select></form></html></body>".repeat(5000) + "<p>ok";
    let dom = parse_str(&s);
    check(&dom);
    assert!(dom.text_content(DOCUMENT).ends_with("ok"));
}

#[test]
fn node_count_is_capped() {
    let s = "<i></i>".repeat(MAX_NODES + 1000);
    let dom = parse_str(&s);
    check(&dom);
    assert!(dom.len() <= MAX_NODES + 3);
    // Even with the cap reached before any body.
    let s = "<!---->".repeat(MAX_NODES + 10);
    let dom = parse_str(&s);
    check(&dom);
}

#[test]
fn five_megabytes_of_text() {
    let mut s = String::from("<html><body><p>");
    let line = "Lorem ipsum dolor sit amet, caf&eacute; &amp; cr\u{e8}me &lt;br&gt; consectetur. ";
    while s.len() < 5 << 20 {
        s.push_str(line);
    }
    s.push_str("</p>");
    let t0 = std::time::Instant::now();
    let dom = parse(s.as_bytes(), None);
    let took = t0.elapsed();
    check(&dom);
    let p = dom.elements_named("p")[0];
    assert_eq!(dom.children(p).len(), 1, "one text node");
    assert!(dom.text_content(p).len() > 4_000_000);
    if !cfg!(debug_assertions) {
        assert!(took.as_millis() < 500, "5 MB took {took:?}");
    }
}

#[test]
fn five_megabytes_of_markup() {
    let mut s = String::new();
    let chunk = "<div class=\"result\"><a href=\"/l/?u=x&amp;y=z\" class=result__a>Title</a><p>Some <b>bold</b> text</p></div>\n";
    while s.len() < 5 << 20 {
        s.push_str(chunk);
    }
    let t0 = std::time::Instant::now();
    let dom = parse(s.as_bytes(), None);
    let took = t0.elapsed();
    check(&dom);
    if !cfg!(debug_assertions) {
        assert!(took.as_millis() < 1000, "5 MB of tags took {took:?}");
    }
}

/// xorshift64: a small deterministic random source.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn fuzz_never_panics() {
    const PIECES: &[&str] = &[
        "<", ">", "/", "</", "/>", "=", "\"", "'", " ", "\n", "&", "&amp;", "&#", "&#x", "1;", "eacute", ";", "<!--",
        "-->", "--!>", "<!DOCTYPE html>", "<![CDATA[", "]]>", "<?", "div", "p", "table", "tr", "td", "th", "tbody",
        "caption", "col", "colgroup", "li", "ul", "dd", "dt", "select", "option", "optgroup", "script", "style",
        "textarea", "title", "plaintext", "xmp", "noscript", "head", "body", "html", "form", "input", "button", "a",
        "b", "i", "nobr", "svg", "math", "foreignObject", "template", "frameset", "img", "br", "hr", "pre",
        "h1", "object", "iframe", "type=hidden", " href=", "x", "\u{e9}", "\u{FFFD}", "\0", "\r",
    ];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..4000 {
        let mut bytes: Vec<u8> = Vec::new();
        let len = rng.below(400);
        for _ in 0..len {
            if rng.below(8) == 0 {
                bytes.push(rng.next() as u8);
            } else {
                bytes.extend_from_slice(PIECES[rng.below(PIECES.len())].as_bytes());
            }
        }
        let charset = match round % 4 {
            0 => None,
            1 => Some("windows-1252"),
            2 => Some("utf-16le"),
            _ => Some("utf-8"),
        };
        let dom = parse(&bytes, charset);
        check(&dom);
        for f in forms(&dom) {
            let sub = f.fields.first().map(|x| x.node);
            let _ = submission(&dom, f.node, sub);
        }
        for n in 0..dom.len() as NodeId {
            let _ = form_of(&dom, n);
        }
    }
}

#[test]
fn fuzz_raw_bytes() {
    let mut rng = Rng(12345);
    for _ in 0..2000 {
        let len = rng.below(600);
        let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        check(&parse(&bytes, None));
    }
}

// ---- forms

fn form_dom(src: &str) -> (Dom, Vec<Form>) {
    let dom = parse_str(src);
    check(&dom);
    let f = forms(&dom);
    (dom, f)
}

fn named(dom: &Dom, name: &str) -> NodeId {
    dom.descendants(DOCUMENT).into_iter().find(|&n| dom.attr(n, "name") == Some(name)).unwrap()
}

#[test]
fn form_defaults() {
    let (dom, f) = form_dom("<form><input name=q value='a b'></form>");
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].method.as_str(), f[0].action.as_str()), ("GET", ""));
    assert_eq!(submission(&dom, f[0].node, None), ("GET".into(), "".into(), "q=a+b".into()));
    let (_, f) = form_dom("<form method=PoSt action=' /go '></form>");
    assert_eq!((f[0].method.as_str(), f[0].action.as_str()), ("POST", "/go"));
    let (_, f) = form_dom("<form method=dialog></form>");
    assert_eq!(f[0].method, "GET");
}

#[test]
fn every_control_kind() {
    let src = "<form action=/s>\
        <input name=t value=text><input type=search name=s value=find><input type=password name=pw value=secret>\
        <input type=hidden name=h value=hid><input type=email name=e value=a@b>\
        <input type=checkbox name=c1 checked><input type=checkbox name=c2 value=no>\
        <input type=checkbox name=c3 value=yes checked>\
        <input type=radio name=r value=1><input type=radio name=r value=2 checked>\
        <textarea name=ta>l1\nl2</textarea>\
        <select name=sel><option value=a>A<option selected>  B  b </select>\
        <select name=first><option>one<option>two</select>\
        <select name=multi multiple><option selected>m1<option>m2<option selected value=m3>M</select>\
        <input type=file name=f><input type=reset name=rs><input type=button name=bt value=x>\
        <input name=dis value=d disabled><input value=noname>\
        <input type=submit name=go value=Go><button name=b2 value=v2>B</button>\
        </form>";
    let (dom, f) = form_dom(src);
    let form = &f[0];
    assert_eq!(form.fields.len(), 21);
    let (m, a, q) = submission(&dom, form.node, None);
    assert_eq!((m.as_str(), a.as_str()), ("GET", "/s"));
    assert_eq!(
        q,
        "t=text&s=find&pw=secret&h=hid&e=a%40b&c1=on&c3=yes&r=2&ta=l1%0D%0Al2&sel=B+b&first=one&multi=m1&multi=m3"
    );
    let (_, _, q) = submission(&dom, form.node, Some(named(&dom, "go")));
    assert!(q.ends_with("&multi=m3&go=Go"), "{q}");
    let (_, _, q) = submission(&dom, form.node, Some(named(&dom, "b2")));
    assert!(q.ends_with("&multi=m3&b2=v2"), "{q}");
    // A non-button submitter adds nothing.
    let (_, _, q2) = submission(&dom, form.node, Some(named(&dom, "t")));
    assert!(q2.ends_with("&multi=m3"));
    assert_eq!(form.default_button(), Some(named(&dom, "go")));
    assert_eq!(selected_option(&dom, named(&dom, "first")).map(|o| dom.text_content(o)), Some("one".into()));
}

#[test]
fn typed_values_live_in_attributes() {
    let (mut dom, f) = form_dom("<form><input name=q><textarea name=t>old</textarea></form>");
    let q = named(&dom, "q");
    let t = named(&dom, "t");
    dom.element_mut(q).unwrap().set_attr("value", "tapé");
    dom.element_mut(t).unwrap().set_attr("value", "new\ntext");
    assert_eq!(submission(&dom, f[0].node, None).2, "q=tap%C3%A9&t=new%0D%0Atext");
}

#[test]
fn disabled_fieldsets() {
    let (dom, f) = form_dom(
        "<form><fieldset disabled><legend><input name=inlegend value=1></legend><input name=off value=2></fieldset>\
         <input name=on value=3></form>",
    );
    assert_eq!(submission(&dom, f[0].node, None).2, "inlegend=1&on=3");
}

#[test]
fn image_button_and_overrides() {
    let (dom, f) = form_dom(
        "<form action=/a method=get><input name=q value=x>\
         <input type=image name=pic src=go.png><button name=alt formaction=/b formmethod=post>B</button></form>",
    );
    let (m, a, q) = submission(&dom, f[0].node, Some(named(&dom, "pic")));
    assert_eq!((m.as_str(), a.as_str(), q.as_str()), ("GET", "/a", "q=x&pic.x=0&pic.y=0"));
    let (m, a, q) = submission(&dom, f[0].node, Some(named(&dom, "alt")));
    assert_eq!((m.as_str(), a.as_str(), q.as_str()), ("POST", "/b", "q=x&alt="));
}

#[test]
fn form_attribute_and_outside_controls() {
    let (dom, f) = form_dom("<form id=f1 action=/x></form><input name=a form=f1 value=1><input name=b value=2>");
    assert_eq!(submission(&dom, f[0].node, None).2, "a=1");
    assert_eq!(form_of(&dom, named(&dom, "b")), None);
    assert_eq!(form_of(&dom, named(&dom, "a")), Some(f[0].node));
}

#[test]
fn second_form_start_tag_is_ignored() {
    let (dom, f) = form_dom("<form action=/1><input name=a value=1><form action=/2><input name=b value=2></form>");
    assert_eq!(f.len(), 1);
    assert_eq!(submission(&dom, f[0].node, None).2, "a=1&b=2");
}

#[test]
fn form_in_a_table() {
    // Old-style markup: the parser keeps the form empty, the controls in
    // the cells still belong to it.
    let (dom, f) = form_dom(
        "<table><form action=/t method=post><tr><td><input name=u value=me></td><td><input type=submit name=s value=ok></td></tr></form></table>\
         <input name=out value=no>",
    );
    assert_eq!(f.len(), 1);
    assert_eq!(dom.children(f[0].node).len(), 0);
    let (m, a, q) = submission(&dom, f[0].node, Some(named(&dom, "s")));
    assert_eq!((m.as_str(), a.as_str(), q.as_str()), ("POST", "/t", "u=me&s=ok"));
    assert_eq!(form_of(&dom, named(&dom, "out")), None);
}

#[test]
fn unknown_form_node() {
    let dom = parse_str("<p>x");
    assert_eq!(submission(&dom, 3, None), ("GET".into(), String::new(), String::new()));
    assert_eq!(submission(&dom, 999, None).0, "GET");
    assert_eq!(form_of(&dom, 999), None);
}

// ---- a real-world-looking page

const DDG: &str = include_str!("../../tests/fixtures/ddg-html.html");

#[test]
fn duckduckgo_like_results_page() {
    let dom = parse(DDG.as_bytes(), Some("utf-8"));
    check(&dom);
    assert_eq!(dom.title().as_deref(), Some("arcane os at DuckDuckGo"));

    // Head: metas, the stylesheet, no stray text.
    let head = dom.elements_named("head")[0];
    assert!(dom.children(head).iter().all(|&c| dom.element(c).is_some()));
    let links: Vec<&str> = dom
        .elements_named("link")
        .into_iter()
        .filter(|&l| dom.attr(l, "rel") == Some("stylesheet"))
        .filter_map(|l| dom.attr(l, "href"))
        .collect();
    assert_eq!(links, ["/dist/h.css"]);

    // Results: three links with decoded hrefs and text.
    let results: Vec<NodeId> = dom
        .elements_named("a")
        .into_iter()
        .filter(|&a| dom.element(a).unwrap().has_class("result__a"))
        .collect();
    assert_eq!(results.len(), 3);
    assert_eq!(dom.text_content(results[0]), "arcane — a hobby OS written from scratch");
    let href = dom.attr(results[0], "href").unwrap();
    assert_eq!(href, "//duckduckgo.com/l/?uddg=https%3A%2F%2Fgithub.com%2Farcane&rut=abc");
    let page = Url::parse("https://html.duckduckgo.com/html/").unwrap();
    assert_eq!(
        page.join(href).unwrap().to_string(),
        "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fgithub.com%2Farcane&rut=abc"
    );
    assert_eq!(dom.text_content(results[2]), "Café & crème: l\u{2019}OS");
    // Each result is a div.result holding an h2 holding the link.
    for &a in &results {
        let h2 = dom.parent(a).unwrap();
        assert_eq!(dom.name(h2), Some("h2"));
        let body = dom.ancestor_named(h2, "div").unwrap();
        assert!(dom.element(body).unwrap().has_class("result__body"));
    }
    // The snippet's <b> did not leak.
    let snippets: Vec<NodeId> = dom
        .elements_named("a")
        .into_iter()
        .filter(|&a| dom.element(a).unwrap().has_class("result__snippet"))
        .collect();
    assert_eq!(snippets.len(), 3);
    assert_eq!(dom.text_content(snippets[0]), "arcane is a hobby operating system for x86-64.");
    for &b in &dom.elements_named("b") {
        assert!(matches!(dom.name(dom.parent(b).unwrap()), Some("a" | "td")));
        assert_eq!(dom.children(b).len(), 1);
    }
    assert_eq!(dom.elements_named("b").len(), 4);

    // The lite results table.
    let table = dom.elements_named("table")[0];
    let tbody = dom.children(table)[0];
    assert_eq!(dom.name(tbody), Some("tbody"));
    let rows: Vec<NodeId> = dom.children(tbody).to_vec();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|&r| dom.name(r) == Some("tr")));
    assert!(dom.children(rows[0]).iter().all(|&c| dom.name(c) == Some("td")));
    assert_eq!(dom.text_content(dom.children(rows[0])[0]), "1.\u{a0}");

    // Forms: the hidden state form, the search header, the next page.
    let f = forms(&dom);
    assert_eq!(f.len(), 3);
    let header = &f[1];
    assert_eq!((header.method.as_str(), header.action.as_str()), ("POST", "/html/"));
    let button = header.default_button().unwrap();
    assert_eq!(dom.attr(button, "name"), Some("b"));
    let (m, a, q) = submission(&dom, header.node, Some(button));
    assert_eq!((m.as_str(), a.as_str()), ("POST", "/html/"));
    assert_eq!(q, "q=arcane+os&b=&kl=fr-fr&df=");
    let next = &f[2];
    let (_, _, q) = submission(&dom, next.node, next.default_button());
    assert_eq!(q, "q=arcane+os&s=10&nextParams=&v=l&o=json&dc=11&api=d.js&vqd=4-1234&kl=wt-wt");
    // GET version, as the app would build it.
    let page = Url::parse("https://html.duckduckgo.com/html/?q=old").unwrap();
    let target = page.join(&a).unwrap().with_query("q=arcane+os");
    assert_eq!(target.to_string(), "https://html.duckduckgo.com/html/?q=arcane+os");

    // The stray </div> near the end did not swallow the footer.
    let footer = dom.descendants(DOCUMENT).into_iter().find(|&n| dom.attr(n, "id") == Some("footer")).unwrap();
    assert_eq!(dom.text_content(footer).trim(), "Privacy · Terms");
    assert_eq!(dom.ancestor_named(footer, "body"), Some(body_of(&dom)));
}
