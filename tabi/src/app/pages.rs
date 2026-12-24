//! tabi's own pages, written as HTML and drawn by the engine like any
//! other page: the start page, arcane search results, errors, downloads, and
//! "about tabi". Their colours follow the arcane desktop (dark, monospace,
//! the accent for what matters).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Behind our pages (in the glass look the window's glass takes its place).
pub const BACK: u32 = 0x0d0d0d;

/// What any of our pages starts with: the arcane look.
fn head(title: &str, accent: u32) -> String {
    let title = escape(title);
    let back = format!("#{BACK:06x}");
    let [text, dim, card, edge, field, line] = if crate::glass::glass() {
        ["#f3f4f8", "#c3c6d4", "#272831", "#363845", "#17181e", "#4a4c5a"]
    } else {
        ["#d8d8d8", "#8a8a8a", "#111111", "#2a2a2a", "#0d0d0d", "#3a3a3a"]
    };
    format!(
        "<!DOCTYPE html><html><head><title>{title}</title><style>\
html {{ background: {back}; }}\
html, body {{ color: {text}; margin: 0; }}\
body {{ padding: 24px 0; }}\
.page {{ max-width: 640px; margin: 0 auto; }}\
a {{ color: {text}; text-decoration: underline; }}\
.dim {{ color: {dim}; }}\
.accent {{ color: #{accent:06x}; }}\
.box {{ border: 1px solid {edge}; background: {card}; padding: 8px 12px; margin: 12px 0; }}\
.label {{ color: {dim}; }}\
h1 {{ font-size: 32px; font-weight: normal; margin: 8px 0; }}\
h2 {{ font-size: 16px; font-weight: bold; margin: 4px 0; }}\
input {{ background: {field}; color: {text}; border: 1px solid {line}; padding: 4px; }}\
.tag {{ color: #{accent:06x}; border: 1px solid #{accent:06x}; padding: 0 4px; }}\
.result {{ border-top: 1px solid {edge}; padding: 8px 0; }}\
p {{ margin: 6px 0; }}\
</style></head><body><div class=page>",
    )
}

const FOOT: &str = "</div></body></html>";

/// The end of a page: its labels are `>places`, or `Places` in the glass
/// look. (What comes from outside is escaped: no `>` of its own.)
fn finish(mut s: String) -> String {
    s.push_str(FOOT);
    if !crate::glass::glass() {
        return s;
    }
    let mut parts = s.split("label>&gt;");
    let mut o = String::from(parts.next().unwrap_or(""));
    for p in parts {
        let mut c = p.chars();
        o.push_str("label>");
        o.extend(c.next().map(|c| c.to_ascii_uppercase()));
        o.push_str(c.as_str());
    }
    o
}

/// Text made safe to put in HTML.
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '&' => o.push_str("&amp;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// The numbers the start page shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Today {
    pub ads: u32,
    pub trackers: u32,
    pub popups: u32,
    pub pages: u32,
}

/// The start page: the logo (drawn by the app over the `logo` box), the
/// search switch and box, the places, and what the blocker did today.
pub fn start(accent: u32, ddg: bool, today: Today, rules: usize, recent: &[(String, String)]) -> String {
    let mut s = head("start", accent);
    s.push_str("<div id=logo style=\"height: 64px\"></div>");
    s.push_str("<p class=dim style=\"text-align: center\">the arcane web browser</p>");
    s.push_str("<p class=label>&gt;search with</p>");
    // The switch: two links to the same page with the other engine.
    if ddg {
        s.push_str("<p><span class=accent>[x] DuckDuckGo</span> &nbsp; <a href=\"about:start?engine=arcane\">[ ] arcane search</a></p>");
    } else {
        s.push_str("<p><a href=\"about:start?engine=ddg\">[ ] DuckDuckGo</a> &nbsp; <span class=accent>[x] arcane search</span></p>");
    }
    let engine = if ddg { "ddg" } else { "arcane" };
    s.push_str(&format!(
        "<form action=\"about:search\" method=get><input type=hidden name=engine value={}>\
<input type=search name=q size=60 placeholder=\"search, or type an address\"> \
<input type=submit value=\"search &gt;\"></form>",
        engine
    ));
    s.push_str("<p class=dim>DuckDuckGo searches the whole web. You see its results on its own page.<br>\
arcane search looks in your files, in /arcane/home.</p>");
    s.push_str("<div class=box><span class=label>&gt;places</span><br>\
<a href=\"/arcane/home/welcome.txt\">welcome</a> &nbsp; \
<a href=\"/arcane/home/notes.txt\">notes</a> &nbsp; \
<a href=\"https://wiki.osdev.org/\">OSDev Wiki</a> &nbsp; \
<a href=\"https://www.wikipedia.org/\">Wikipedia</a></div>");
    let blocked = today.ads + today.trackers + today.popups;
    s.push_str(&format!(
        "<div class=box><span class=label>&gt;blocked today</span><br>\
<h1>{}</h1> <span class=dim>on {} pages</span><br>\
ads {} &middot; trackers {} &middot; pop-ups {}</div>",
        blocked, today.pages, today.ads, today.trackers, today.popups
    ));
    s.push_str(&format!(
        "<div class=box><span class=label>&gt;blocker rules</span><br>EasyList and EasyPrivacy: {} rules. \
Only secure (https) sites are opened.</div>",
        rules
    ));
    if !recent.is_empty() {
        s.push_str("<div class=box><span class=label>&gt;recent</span><br>");
        for (title, url) in recent.iter().take(5) {
            s.push_str(&format!(
                "<a href=\"{}\">{}</a><br><span class=dim>{}</span><br>",
                escape(url),
                escape(title),
                escape(url)
            ));
        }
        s.push_str("</div>");
    }
    finish(s)
}

/// One hit of arcane search.
pub struct Found {
    pub path: String,
    pub line: String,
}

/// arcane search's results, and the way to the whole web.
pub fn results(accent: u32, query: &str, found: &[Found]) -> String {
    let mut s = head(query, accent);
    s.push_str(&format!(
        "<form action=\"about:search\" method=get><input type=hidden name=engine value=arcane>\
<input type=search name=q size=60 value=\"{}\"> <input type=submit value=\"search\"></form>",
        escape(query)
    ));
    let n = found.len();
    s.push_str(&format!("<p class=dim>{} result{} &middot; from your files in /arcane/home</p>", n, if n == 1 { "" } else { "s" }));
    for f in found {
        s.push_str(&format!(
            "<div class=result><span class=tag>file</span> <span class=dim>{}</span><br>\
<a href=\"{}\">{}</a><br><span class=dim>&ldquo;{}&rdquo;</span></div>",
            escape(&f.path),
            escape(&crate::url::encode_path(&f.path)),
            escape(f.path.rsplit('/').next().unwrap_or(&f.path)),
            escape(&f.line)
        ));
    }
    s.push_str(&format!(
        "<div class=box>Not what you need? Ask the whole web: \
<a href=\"about:search?engine=ddg&amp;q={}\">search &ldquo;{}&rdquo; on DuckDuckGo</a></div>",
        escape(&crate::url::encode_query(query)),
        escape(query)
    ));
    finish(s)
}

/// A page saying what went wrong, in plain words, and what can be done.
pub fn error(accent: u32, title: &str, what: &str, address: &str) -> String {
    let mut s = head(title, accent);
    s.push_str(&format!("<h1 class=accent>{}</h1>", escape(title)));
    s.push_str(&format!("<p>{}</p>", escape(what)));
    s.push_str(&format!("<p class=dim>{}</p>", escape(address)));
    finish(s)
}

/// The page shown after a file was saved instead of shown.
pub fn saved(accent: u32, path: &str, from: &str, bytes: usize) -> String {
    let mut s = head("download", accent);
    s.push_str("<h1>downloaded</h1>");
    s.push_str(&format!(
        "<p>{} bytes saved in <a href=\"{}\">{}</a></p><p class=dim>from {}</p>",
        bytes,
        escape(path),
        escape(path),
        escape(from)
    ));
    finish(s)
}

/// The files below `folder` (full paths, in `files`).
pub fn folder(accent: u32, folder: &str, files: &[String]) -> String {
    let mut s = head(folder, accent);
    s.push_str(&format!("<h1>{}</h1>", escape(folder)));
    if files.is_empty() {
        s.push_str("<p class=dim>nothing here yet</p>");
    }
    for f in files {
        let name = f.strip_prefix(folder).map_or(f.as_str(), |n| n.trim_start_matches('/'));
        s.push_str(&format!("<p><a href=\"{}\">{}</a></p>", escape(&crate::url::encode_path(f)), escape(name)));
    }
    finish(s)
}

/// A text file, shown as it is.
pub fn text(accent: u32, path: &str, body: &str) -> String {
    let mut s = head(path, accent);
    s.push_str("<pre>");
    s.push_str(&escape(body));
    s.push_str("</pre>");
    finish(s)
}

/// "about tabi".
pub fn about(accent: u32, rules: usize, memory: usize, allowed: &[String]) -> String {
    let mut s = head("about tabi", accent);
    s.push_str("<h1>tabi 0.1</h1>");
    s.push_str("<p>The arcane web browser, written from scratch for arcane: its own HTML, CSS and layout, \
no JavaScript, no cookies, and only secure (https) sites.</p>");
    s.push_str(
        "<div class=box><span class=label>&gt;firefox based</span><br>\
tabi keeps Firefox's privacy defaults: HTTPS-Only mode, Mozilla's list of trusted certificates, \
Global Privacy Control (Sec-GPC: 1), query stripping (fbclid, gclid, utm_... are removed from \
links), no Referer sent, and the filter lists of uBlock Origin, the blocker Firefox recommends. \
Sites see tabi as Firefox.</div>",
    );
    s.push_str(&format!(
        "<div class=box><span class=label>&gt;blocker</span><br>{} rules from EasyList, EasyPrivacy \
and uBlock Origin ({} KiB in memory). Lists: /arcane/system/blocker.</div>",
        rules,
        memory / 1024
    ));
    let list: Vec<String> = allowed.iter().map(|h| escape(h)).collect();
    s.push_str(&format!(
        "<div class=box><span class=label>&gt;sites with the blocker off</span><br>{}</div>",
        if list.is_empty() { String::from("none") } else { list.join("<br>") }
    ));
    finish(s)
}
