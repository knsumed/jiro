//! The browser itself: tabs, history, the address row, the shield, and
//! loading pages, without knowing how bytes reach it. The program on arcane
//! (`apps/tabi`) gives it a [`Host`] (network, files) and passes it the
//! window's events; the unit tests give it a fake one.
//!
//! **HTTPS only.** tabi never asks its host for a plain connection: an
//! `http://` address or link is rewritten to `https://`, a redirect to
//! `http://` is refused, and any other scheme is not fetched. The host's
//! `fetch` must always use TLS (the arcane program calls `connect_tls`), so
//! a mistake here cannot reach the network in clear either.

pub mod chrome;
pub mod pages;
#[cfg(test)]
mod tests;

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use lang::{pick, t, text, told, web};

use crate::blocker::{Blocker, Category, Kind, ListKind, PageStats, Request, Verdict};
use crate::css;
use crate::dom::{Dom, NodeId};
use crate::html;
use crate::http::{self, HttpError, Response};
use crate::layout::{self, Item, Page};
use crate::pictures::{self, Pictures, Source};
use crate::url::{self, Input, Url};

pub use chrome::Layout;
pub use pages::Today;

/// What the host failed to do, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchError {
    /// jinxed's code (`-8` not trusted, ...), or 0.
    pub code: i64,
    pub text: String,
}

/// What tabi needs from the system.
pub trait Host {
    /// Sends `request` to `url`'s host and port **over TLS** and returns
    /// everything the server sent until it closed (at most
    /// `http::MAX_BODY` + `http::MAX_HEADER` bytes). Only called with
    /// https URLs.
    fn fetch(&mut self, url: &Url, request: &[u8]) -> Result<Vec<u8>, FetchError>;
    fn read(&mut self, path: &str) -> Option<Vec<u8>>;
    fn write(&mut self, path: &str, data: &[u8]) -> bool;
    fn exists(&mut self, path: &str) -> bool;
    /// The files (not folders) below `folder`, as full paths; may be empty
    /// when the system cannot list.
    fn list(&mut self, folder: &str) -> Vec<String>;
    /// A line for the serial log (the boot tests read it).
    fn log(&mut self, line: &str);
    /// Shows `text` in the status row now, while a page loads.
    fn status(&mut self, text: &str);
    /// Milliseconds since some moment, for the pictures that move.
    fn now(&mut self) -> u64 {
        0
    }
    /// Puts `text` in the clipboard, and gives what it holds.
    fn copy(&mut self, _text: &str) {}
    fn pasted(&mut self) -> String {
        String::new()
    }
}

/// Where tabi keeps its own files.
pub const STATE: &str = "/arcane/home/.tabi";
pub const DOWNLOADS: &str = "/arcane/home/downloads";
/// The most tabs at once.
pub const MAX_TABS: usize = 8;
/// Style sheets loaded per page, and their size.
const MAX_SHEETS: usize = 8;
const MAX_SHEET: usize = 512 << 10;
/// Style sheets kept for the next pages, and their bytes in all.
const KEPT_SHEETS: usize = 32;
const KEPT_BYTES: usize = 4 << 20;
const MAX_REDIRECTS: usize = 8;
/// What the wheel and the arrows scroll by.
const STEP: i32 = 60;

/// One page shown in a tab.
pub struct Doc {
    /// What the address row shows, and what history keeps.
    pub address: String,
    /// The URL the page came from (None for tabi's own pages).
    pub url: Option<Url>,
    pub dom: Dom,
    pub page: Page,
    pub pictures: Pictures,
    pub stats: PageStats,
    pub secure: bool,
    pub title: String,
    /// Words for the status row once loaded.
    pub status: String,
    /// The sheets, kept to lay the page out again after a form changes.
    styles: Vec<crate::style::Style>,
}

pub struct Tab {
    pub history: Vec<String>,
    pub at: usize,
    pub doc: Option<Doc>,
    pub scroll: i32,
}

impl Doc {
    /// Lays it out, `width` wide. One of tabi's own, in the glass look, has
    /// the window's glass behind it.
    fn relayout(&mut self, width: i32) {
        self.page = layout::layout_with(&self.dom, &self.styles, &self.pictures, width);
        if self.url.is_none() && crate::glass::glass() && self.page.background == pages::BACK {
            self.page.background = crate::glass::CLEAR;
        }
        self.pictures.changed = true;
    }
}

impl Tab {
    fn new() -> Tab {
        Tab { history: Vec::new(), at: 0, doc: None, scroll: 0 }
    }

    pub fn title(&self) -> &str {
        self.doc.as_ref().map_or(t!("new tab"), |d| d.title.as_str())
    }
}

/// Which thing typed keys go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Page,
    Address,
    /// A text field of the page.
    Field(NodeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popup {
    Shield,
    Menu,
}

/// What the program should do after an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nothing,
    Redraw,
    Quit,
}

pub struct Browser {
    pub tabs: Vec<Tab>,
    pub current: usize,
    pub blocker: Blocker,
    pub w: i32,
    pub h: i32,
    pub accent: u32,
    pub focus: Focus,
    /// The address row's text while it has the focus.
    pub typed: String,
    /// All of it is chosen: what is typed takes its place.
    pub whole: bool,
    /// The text field being typed in (its value without the caret).
    pub field: String,
    pub popup: Option<Popup>,
    /// DuckDuckGo (true) or arcane search for words typed in the address row.
    pub ddg: bool,
    pub today: Today,
    pub recent: Vec<(String, String)>,
    pub allowed: Vec<String>,
    /// Style sheets already loaded (address, text), oldest first: the pages
    /// of a site share them. Reloading forgets them.
    sheets: Vec<(String, String)>,
}

impl Browser {
    /// A browser for a window `w` x `h` with no blocker rules yet.
    pub fn new(w: i32, h: i32, accent: u32) -> Browser {
        Browser {
            tabs: alloc::vec![Tab::new()],
            current: 0,
            blocker: Blocker::new(),
            w,
            h,
            accent,
            focus: Focus::Page,
            typed: String::new(),
            whole: false,
            field: String::new(),
            popup: None,
            ddg: true,
            today: Today::default(),
            recent: Vec::new(),
            allowed: Vec::new(),
            sheets: Vec::new(),
        }
    }

    /// The window is `w` x `h` now: the pages are laid out again.
    pub fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
        let area = self.layout().page;
        for tab in &mut self.tabs {
            let Some(doc) = &mut tab.doc else { continue };
            let before = doc.page.height.max(1);
            doc.relayout(area.w - chrome::SCROLLBAR);
            // About the same place in the text.
            let at = tab.scroll as i64 * doc.page.height as i64 / before as i64;
            tab.scroll = (at as i32).clamp(0, (doc.page.height - area.h).max(0));
        }
    }

    pub fn layout(&self) -> Layout {
        Layout::new(self.w, self.h, self.tabs.len())
    }

    /// Reads the blocker lists and tabi's own files.
    pub fn load_state(&mut self, host: &mut dyn Host) {
        host.status(t!("loading the blocker rules…"));
        for (path, kind) in [
            ("/arcane/system/blocker/easylist.txt", ListKind::Ads),
            ("/arcane/system/blocker/easyprivacy.txt", ListKind::Privacy),
            // uBlock Origin's own lists, the blocker Firefox recommends.
            ("/arcane/system/blocker/ublock-filters.txt", ListKind::Ads),
            ("/arcane/system/blocker/ublock-badware.txt", ListKind::Ads),
            ("/arcane/system/blocker/ublock-privacy.txt", ListKind::Privacy),
            ("/arcane/system/blocker/ublock-quick-fixes.txt", ListKind::Ads),
            ("/arcane/system/blocker/ublock-unbreak.txt", ListKind::Ads),
            ("/arcane/home/.tabi/rules.txt", ListKind::User),
        ] {
            if let Some(b) = host.read(path) {
                self.blocker.add_list(&String::from_utf8_lossy(&b), kind);
            }
        }
        host.log(&format!("tabi: {} blocker rules", self.blocker.rules()));
        if let Some(b) = host.read(&format!("{}/allowed.txt", STATE)) {
            for h in String::from_utf8_lossy(&b).lines().map(str::trim).filter(|l| !l.is_empty()) {
                self.allowed.push(h.to_string());
                self.blocker.set_site_allowed(h, true);
            }
        }
        if let Some(b) = host.read(&format!("{}/blocked.txt", STATE)) {
            let n: Vec<u32> = String::from_utf8_lossy(&b).split_whitespace().filter_map(|w| w.parse().ok()).collect();
            if let [ads, trackers, popups, pages] = n[..] {
                self.today = Today { ads, trackers, popups, pages };
            }
        }
        if let Some(b) = host.read(&format!("{}/recent.txt", STATE)) {
            // tabi writes 8 short lines; anything else is not used.
            for l in String::from_utf8_lossy(&b[..b.len().min(64 << 10)]).lines().take(8) {
                if let Some((url, title)) = l.split_once(' ') {
                    if url.len() <= 2048 {
                        self.recent.push((title.chars().take(crate::dom::MAX_TITLE).collect(), url.to_string()));
                    }
                }
            }
        }
    }

    fn save_state(&self, host: &mut dyn Host) {
        let t = self.today;
        host.write(&format!("{}/blocked.txt", STATE), format!("{} {} {} {}\n", t.ads, t.trackers, t.popups, t.pages).as_bytes());
        let mut r = String::new();
        for (title, url) in &self.recent {
            r.push_str(&format!("{} {}\n", url, title.replace('\n', " ")));
        }
        host.write(&format!("{}/recent.txt", STATE), r.as_bytes());
        host.write(&format!("{}/allowed.txt", STATE), (self.allowed.join("\n") + "\n").as_bytes());
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.current]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.current]
    }

    pub fn doc(&self) -> Option<&Doc> {
        self.tab().doc.as_ref()
    }

    /// The page's height on screen.
    fn view_h(&self) -> i32 {
        self.layout().page.h
    }

    fn max_scroll(&self) -> i32 {
        let h = self.doc().map_or(0, |d| d.page.height);
        (h - self.view_h()).max(0)
    }

    fn scroll_by(&mut self, dy: i32) -> Action {
        let max = self.max_scroll();
        let t = self.tab_mut();
        let old = t.scroll;
        t.scroll = (t.scroll + dy).clamp(0, max);
        if t.scroll == old { Action::Nothing } else { Action::Redraw }
    }

    // ----- opening pages -------------------------------------------------

    /// Opens what the user typed: an address or words to search.
    pub fn go(&mut self, host: &mut dyn Host, typed: &str) {
        let address = match url::from_input(typed) {
            Input::Url(u) => u.upgraded().to_string(),
            Input::Search(q) if q.is_empty() => return,
            Input::Search(q) => {
                format!("about:search?engine={}&q={}", if self.ddg { "ddg" } else { "arcane" }, url::encode_query(&q))
            }
        };
        self.open(host, &address, true);
    }

    /// Opens `address` in the current tab; `new` adds it to the history.
    pub fn open(&mut self, host: &mut dyn Host, address: &str, new: bool) {
        self.popup = None;
        // On the first page what is typed is looked for at once.
        self.focus = if address == "about:start" { Focus::Address } else { Focus::Page };
        self.typed.clear();
        self.whole = false;
        let doc = self.fetch_doc(host, address, "GET", None);
        let shown = doc.address.clone();
        let scroll = doc.url.as_ref().and_then(|u| u.fragment.as_ref()).and_then(|f| doc.page.anchor(f)).unwrap_or(0);
        self.count(&doc);
        let tab = self.tab_mut();
        if new {
            tab.history.truncate(if tab.history.is_empty() { 0 } else { tab.at + 1 });
            tab.history.push(shown);
            tab.at = tab.history.len() - 1;
        } else if let Some(h) = tab.history.get_mut(tab.at) {
            *h = shown;
        }
        tab.doc = Some(doc);
        tab.scroll = scroll;
        self.save_state(host);
    }

    /// Adds a loaded page to the numbers and to "recent".
    fn count(&mut self, doc: &Doc) {
        if doc.url.is_none() {
            return;
        }
        self.today.ads += doc.stats.ads;
        self.today.trackers += doc.stats.trackers;
        self.today.popups += doc.stats.popups;
        self.today.pages += 1;
        self.recent.retain(|(_, u)| *u != doc.address);
        self.recent.insert(0, (doc.title.clone(), doc.address.clone()));
        self.recent.truncate(8);
    }

    /// Loads and lays out `address` (method and body for a form).
    fn fetch_doc(&mut self, host: &mut dyn Host, address: &str, method: &str, body: Option<&[u8]>) -> Doc {
        let width = self.layout().page.w - chrome::SCROLLBAR;
        if let Some(rest) = address.strip_prefix("about:") {
            return self.about_doc(host, rest, width);
        }
        if address.starts_with('/') {
            // An arcane file as the address row and the history name it.
            return self.file_doc(host, address, width);
        }
        let Some(mut u) = Url::parse(address) else {
            return self.own_doc(address, &pages::error(self.accent, t!("bad address"), t!("tabi cannot read this address."), address), width);
        };
        if u.scheme == "file" {
            return self.file_doc(host, &url::percent_decode(&u.path), width);
        }
        if u.scheme == "http" {
            u = u.upgraded();
        }
        if !u.is_secure() {
            return self.own_doc(address, &pages::error(self.accent, t!("not opened"), t!("tabi only opens secure (https) sites and arcane files."), address), width);
        }
        let mut stats = PageStats::default();
        if let Verdict::Block { rule } = self.blocker.check(&Request { url: &u.without_fragment().to_string(), page_host: "", kind: Kind::Document }) {
            host.log(&format!("tabi: blocked page {} ({})", u, rule));
            return self.own_doc(&u.to_string(), &pages::error(self.accent, pick(&web::BLOCKED), &text!("The blocker stopped this page (rule {}).", rule), &u.to_string()), width);
        }
        let (u, resp) = match self.get(host, u, method, body, Kind::Document, "") {
            Ok(x) => x,
            Err((u, title, what)) => {
                host.log(&format!("tabi: failed {} ({})", u, what));
                return self.own_doc(&u, &pages::error(self.accent, &title, &what, &u), width);
            }
        };
        let ctype = resp.content_type().unwrap_or_default();
        let html_like = ctype.is_empty() || ctype == "text/html" || ctype == "application/xhtml+xml";
        let text_like = ctype.starts_with("text/") && !html_like;
        if !html_like && !text_like {
            return self.download(host, &u, &resp, width);
        }
        let dom = if html_like {
            html::parse(&resp.body, resp.charset().as_deref())
        } else {
            html::parse_str(&pages::text(self.accent, &u.to_string(), &html::decode(&resp.body, resp.charset().as_deref())))
        };
        // Style sheets, in document order, each one checked by the blocker.
        let mut sheets = Vec::new();
        let mut fetched = 0;
        for src in css::style_sources(&dom) {
            match src {
                css::StyleSource::Inline(t) => sheets.push(css::parse_sheet(&t)),
                css::StyleSource::Link(href) => {
                    let Some(mut su) = u.join(&href) else { continue };
                    su = su.upgraded();
                    if !su.is_secure() || fetched >= MAX_SHEETS {
                        continue;
                    }
                    let req = Request { url: &su.without_fragment().to_string(), page_host: &u.host, kind: Kind::Stylesheet };
                    let (v, cat) = self.blocker.check_detailed(&req);
                    if let Verdict::Block { rule } = v {
                        stats.add(cat.unwrap_or(Category::Ad));
                        host.log(&format!("tabi: blocked {} ({})", su, rule));
                        continue;
                    }
                    fetched += 1;
                    let key = su.without_tracking().without_fragment().to_string();
                    if let Some((_, text)) = self.sheets.iter().find(|s| s.0 == key) {
                        sheets.push(css::parse_sheet(text));
                        continue;
                    }
                    if let Ok((_, r)) = self.get(host, su, "GET", None, Kind::Stylesheet, &u.host) {
                        if r.status == 200 && r.body.len() <= MAX_SHEET {
                            let text = String::from_utf8_lossy(&r.body).into_owned();
                            sheets.push(css::parse_sheet(&text));
                            if !r.header("cache-control").is_some_and(|v| v.to_ascii_lowercase().contains("no-store")) {
                                self.keep_sheet(key, text);
                            }
                        }
                    }
                }
            }
        }
        let hidden: Vec<css::Selector> = if self.blocker.site_allowed(&u.host) {
            Vec::new()
        } else {
            let mut v = Vec::new();
            self.blocker.for_each_hidden_selector(&u.host, |s| {
                if let Some(list) = css::parse_selector_list(s) {
                    v.extend(list);
                }
            });
            v
        };
        let mut styles = css::compute(&dom, &sheets, &hidden);
        let pictures = Pictures::of(&dom, |n, src| {
            let pu = u.join(src)?.upgraded().without_fragment();
            let req = Request { url: &pu.to_string(), page_host: &u.host, kind: Kind::Image };
            let (Verdict::Block { rule }, cat) = self.blocker.check_detailed(&req) else { return pu.is_secure().then_some(Source::Web(pu)) };
            stats.add(cat.unwrap_or(Category::Ad));
            host.log(&format!("tabi: blocked {} ({})", pu, rule));
            // No box where an advert was.
            if let Some(st) = styles.get_mut(n as usize) {
                st.display = crate::style::Display::None;
            }
            None
        });
        let page = layout::layout(&dom, &styles, width);
        let title = dom.title().filter(|t| !t.is_empty()).unwrap_or_else(|| u.host.clone());
        let blocked = stats.blocked();
        host.log(&format!("tabi: loaded {} {} {} blocked={}", u, resp.status, resp.body.len(), blocked));
        let status = format!("{}{}", told!("done · {} blocked", blocked), if page.truncated { t!(" · the page was too long, its end is not shown") } else { "" });
        Doc { address: u.to_string(), url: Some(u), dom, page, pictures, stats, secure: true, title, status, styles }
    }

    fn keep_sheet(&mut self, address: String, text: String) {
        self.sheets.push((address, text));
        while self.sheets.len() > KEPT_SHEETS || self.sheets.iter().map(|s| s.1.len()).sum::<usize>() > KEPT_BYTES {
            self.sheets.remove(0);
        }
    }

    /// One request, following redirects: the final URL and its answer, or
    /// (address, title, words) for an error page.
    /// Loads `u` over HTTPS, following redirects. Every address it is sent
    /// to after the first is checked by the blocker again (`kind`, from
    /// `page_host`): a redirect does not get round a rule.
    fn get(&mut self, host: &mut dyn Host, mut u: Url, method: &str, body: Option<&[u8]>, kind: Kind, page_host: &str) -> Result<(Url, Response), (String, String, String)> {
        let mut method = method.to_owned();
        let mut body = body.map(|b| b.to_vec());
        for hop in 0..=MAX_REDIRECTS {
            // As Firefox does: the parameters that only track people are
            // never sent (on links and on redirects).
            u = u.without_tracking();
            if !u.is_secure() {
                return Err((u.to_string(), t!("not secure").into(), t!("tabi only opens secure (https) sites.").into()));
            }
            if hop > 0 {
                let to = u.without_fragment().to_string();
                if let Verdict::Block { rule } = self.blocker.check(&Request { url: &to, page_host, kind }) {
                    host.log(&format!("tabi: blocked {} ({})", u, rule));
                    return Err((u.to_string(), pick(&web::BLOCKED).into(), text!("The blocker stopped this page (rule {}).", rule)));
                }
            }
            host.status(&text!("loading {}…", u.host));
            let ctype = body.as_ref().map(|_| "application/x-www-form-urlencoded");
            let req = http::request(&method, &u.without_fragment(), body.as_deref(), ctype);
            let raw = host.fetch(&u, &req).map_err(|e| (u.to_string(), String::from(title_of(e.code)), e.text))?;
            let resp = http::parse(&raw).map_err(|e| {
                let what = match e {
                    HttpError::Incomplete => t!("The page was cut short: the connection ended before all of it came."),
                    HttpError::Bad => t!("The site sent an answer tabi cannot read."),
                    HttpError::TooBig => t!("The page is too big (over 8 MiB)."),
                };
                (u.to_string(), String::from(t!("cannot open the page")), String::from(what))
            })?;
            let Some(loc) = resp.location() else { return Ok((u, resp)) };
            let Some(mut next) = u.join(loc) else {
                return Err((u.to_string(), t!("bad redirect").into(), t!("The site sent tabi to an address it cannot read.").into()));
            };
            if next.scheme != "https" {
                host.log(&format!("tabi: refused redirect to {}", next));
                // The page keeps the address that redirected: reloading it
                // must not open where the site wanted to send tabi.
                return Err((
                    u.to_string(),
                    t!("not secure").into(),
                    t!("The site sent tabi to an address that is not secure (http). tabi only opens secure sites.").into(),
                ));
            }
            if next.fragment.is_none() {
                next.fragment = u.fragment.clone();
            }
            if resp.status != 307 && resp.status != 308 {
                method = "GET".into();
                body = None;
            }
            u = next;
        }
        Err((u.to_string(), t!("too many redirects").into(), t!("The site sent tabi from address to address too many times.").into()))
    }

    /// Saves a file that is not a page in /arcane/home/downloads.
    fn download(&mut self, host: &mut dyn Host, u: &Url, resp: &Response, width: i32) -> Doc {
        let name = u.path_only().rsplit('/').find(|s| !s.is_empty()).map(url::percent_decode).unwrap_or_else(|| "download".into());
        let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).take(32).collect();
        let mut name = if name.is_empty() || name.starts_with('.') { format!("download{}", name) } else { name };
        // A page from the web saved as a file must not become one of tabi's
        // local pages (which may open arcane's files): it is kept as text.
        let lower = name.to_ascii_lowercase();
        if [".html", ".htm", ".xhtml", ".shtml"].iter().any(|e| lower.ends_with(e)) {
            name.push_str(".txt");
        }
        let mut path = format!("{}/{}", DOWNLOADS, name);
        let mut k = 1;
        while host.exists(&path) {
            if k == 100 {
                // Never write over a file that is there.
                let html = pages::error(self.accent, t!("not saved"), &text!("There are too many files named {} in {}.", name, DOWNLOADS), &u.to_string());
                return self.own_doc(&u.to_string(), &html, width);
            }
            let (stem, ext) = match name.find('.') {
                Some(i) if i > 0 => (&name[..i], &name[i..]),
                _ => (name.as_str(), ""),
            };
            path = format!("{}/{}-{}{}", DOWNLOADS, stem, k, ext);
            k += 1;
        }
        let html = if host.write(&path, &resp.body) {
            host.log(&format!("tabi: saved {} {}", path, resp.body.len()));
            pages::saved(self.accent, &path, &u.to_string(), resp.body.len())
        } else {
            pages::error(self.accent, t!("not saved"), &text!("tabi could not save the file in {}.", DOWNLOADS), &u.to_string())
        };
        // tabi's own page (no url): its link to the file stays local.
        let mut d = self.own_doc(&u.to_string(), &html, width);
        d.secure = true;
        d
    }

    /// One of tabi's own pages, from its HTML.
    fn own_doc(&self, address: &str, html_text: &str, width: i32) -> Doc {
        let dom = html::parse_str(html_text);
        let mut sheets = Vec::new();
        for b in css::style_blocks(&dom) {
            sheets.push(css::parse_sheet(&b));
        }
        let styles = css::compute(&dom, &sheets, &[]);
        let title = dom.title().unwrap_or_default();
        let mut d = Doc {
            address: address.to_string(),
            url: None,
            dom,
            page: Default::default(),
            pictures: Pictures::default(),
            stats: PageStats::default(),
            secure: false,
            title,
            status: String::from(t!("ready")),
            styles,
        };
        d.relayout(width);
        d
    }

    fn about_doc(&mut self, host: &mut dyn Host, rest: &str, width: i32) -> Doc {
        let (name, query) = rest.split_once('?').unwrap_or((rest, ""));
        let arg = |key: &str| {
            query.split('&').find_map(|p| p.strip_prefix(key).and_then(|v| v.strip_prefix('='))).map(|v| url::percent_decode(&v.replace('+', " ")))
        };
        match name {
            "search" => {
                let q = arg("q").unwrap_or_default();
                let engine = arg("engine").unwrap_or_default();
                if engine == "ddg" {
                    self.ddg = true;
                    let addr = format!("https://html.duckduckgo.com/html/?q={}", url::encode_query(&q));
                    let mut d = self.fetch_doc(host, &addr, "GET", None);
                    if d.url.is_some() {
                        d.title = q;
                    }
                    return d;
                }
                self.ddg = false;
                let found = self.search_files(host, &q);
                host.log(&format!("tabi: {} files hold \"{}\"", found.len(), q));
                let mut d = self.own_doc(&format!("about:search?engine=arcane&q={}", url::encode_query(&q)), &pages::results(self.accent, &q, &found), width);
                d.status = text!("done · {} result{|s}", found.len());
                d
            }
            "tabi" => self.own_doc("about:tabi", &pages::about(self.accent, self.blocker.rules(), self.blocker.memory(), &self.allowed), width),
            _ => {
                match arg("engine").as_deref() {
                    Some("ddg") => self.ddg = true,
                    Some("arcane") => self.ddg = false,
                    _ => {}
                }
                let html = pages::start(self.accent, self.ddg, self.today, self.blocker.rules(), &self.recent);
                let mut d = self.own_doc("about:start", &html, width);
                d.title = String::from(pick(&web::START));
                d.status = String::from(t!("ready · start page, nothing loaded from the internet"));
                d
            }
        }
    }

    /// An arcane file: html files as pages, others as text.
    fn file_doc(&mut self, host: &mut dyn Host, path: &str, width: i32) -> Doc {
        let Some(bytes) = host.read(path) else {
            let path = path.trim_end_matches('/');
            let mut files = host.list(path);
            if !files.is_empty() || path == DOWNLOADS {
                files.sort();
                return self.own_doc(path, &pages::folder(self.accent, path, &files), width);
            }
            return self.own_doc(path, &pages::error(self.accent, t!("no such file"), t!("There is no file at this address."), path), width);
        };
        let html_text = if path.ends_with(".html") || path.ends_with(".htm") {
            String::from_utf8_lossy(&bytes).into_owned()
        } else {
            pages::text(self.accent, path, &String::from_utf8_lossy(&bytes))
        };
        let mut d = self.own_doc(path, &html_text, width);
        if d.title.is_empty() || !path.ends_with("html") {
            d.title = path.rsplit('/').next().unwrap_or(path).to_string();
        }
        d.status = String::from(t!("done · an arcane file"));
        // A page of arcane's own disk shows pictures of the disk only.
        let base = Url::parse(&format!("file://{}", url::encode_path(path)));
        d.pictures = Pictures::of(&d.dom, |_, src| base.as_ref()?.join(src).filter(|u| u.scheme == "file").map(|u| Source::File(url::percent_decode(&u.path))));
        d
    }

    /// arcane search: lines of the text files under /arcane/home holding every word.
    fn search_files(&self, host: &mut dyn Host, q: &str) -> Vec<pages::Found> {
        let words: Vec<String> = q.split_whitespace().map(|w| w.to_lowercase()).collect();
        let mut out = Vec::new();
        if words.is_empty() {
            return out;
        }
        for path in host.list("/arcane/home") {
            if path.starts_with(STATE) || !(path.ends_with(".txt") || path.ends_with(".jl") || path.ends_with(".html") || path.ends_with(".md")) {
                continue;
            }
            let Some(b) = host.read(&path) else { continue };
            let text = String::from_utf8_lossy(&b);
            let lower = text.to_lowercase();
            if !words.iter().all(|w| lower.contains(w.as_str())) {
                continue;
            }
            let line = text.lines().find(|l| l.to_lowercase().contains(words[0].as_str())).unwrap_or("").trim();
            out.push(pages::Found { path, line: line.chars().take(90).collect() });
            if out.len() >= 50 {
                break;
            }
        }
        out
    }

    /// Work in small pieces between events: one picture of the page in
    /// front is fetched or made ready, and those that move do.
    pub fn tick(&mut self, host: &mut dyn Host) -> Action {
        let now = host.now();
        let area = self.layout().page;
        let scroll = self.tab().scroll;
        let used: usize = self.tabs.iter().filter_map(|t| t.doc.as_ref()).map(|d| d.pictures.bytes()).sum();
        let room = pictures::MAX_BYTES.saturating_sub(used);
        let Some(doc) = self.tab_mut().doc.as_mut() else { return Action::Nothing };
        if doc.pictures.make(&doc.page, room, now) | doc.pictures.step(&doc.page, scroll, scroll.saturating_add(area.h), now) {
            return Action::Redraw;
        }
        let Some((i, src)) = doc.pictures.wanted() else { return Action::Nothing };
        let page_host = doc.url.as_ref().map_or(String::new(), |u| u.host.clone());
        let (name, file) = match src {
            Source::Data(b) => (String::from("data:"), Ok(b)),
            Source::File(path) => {
                let file = host.read(&path).ok_or(String::from("no such file"));
                (path, file)
            }
            Source::Web(u) => (
                u.to_string(),
                match self.get(host, u, "GET", None, Kind::Image, &page_host) {
                    Ok((_, r)) if r.status == 200 => Ok(r.body),
                    Ok((_, r)) => Err(format!("status {}", r.status)),
                    Err((_, title, _)) => Err(title),
                },
            ),
        };
        let Some(doc) = self.tab_mut().doc.as_mut() else { return Action::Nothing };
        let came = file.and_then(|f| if f.len() > room { Err("too many pictures".into()) } else { doc.pictures.arrived(i, f).map_err(String::from) });
        match came {
            Ok((w, h)) => {
                host.log(&format!("tabi: picture {} {}x{}", name, w, h));
                self.keep_place(area.w - chrome::SCROLLBAR);
            }
            Err(why) => {
                doc.pictures.failed(i);
                host.log(&format!("tabi: no picture {} ({})", name, why));
            }
        }
        Action::Redraw
    }

    /// Lays the page out again with the same text at the top.
    fn keep_place(&mut self, width: i32) {
        let tab = self.tab_mut();
        let Some(doc) = tab.doc.as_mut() else { return };
        let texts = |p: &Page| p.items.iter().filter_map(|i| if let Item::Text { y, .. } = i { Some(*y) } else { None }).collect::<Vec<_>>();
        let before = texts(&doc.page);
        let top = before.iter().position(|&y| y >= tab.scroll).filter(|_| tab.scroll > 0);
        doc.relayout(width);
        if let Some((old, new)) = top.and_then(|k| Some((before[k], *texts(&doc.page).get(k)?))) {
            tab.scroll += new - old;
        }
        let max = self.max_scroll();
        let tab = self.tab_mut();
        tab.scroll = tab.scroll.clamp(0, max);
    }

    pub fn back(&mut self, host: &mut dyn Host) -> Action {
        let t = self.tab();
        if t.at == 0 || t.history.is_empty() {
            return Action::Nothing;
        }
        let a = t.history[t.at - 1].clone();
        self.tab_mut().at -= 1;
        self.open(host, &a, false);
        Action::Redraw
    }

    pub fn forward(&mut self, host: &mut dyn Host) -> Action {
        let t = self.tab();
        if t.at + 1 >= t.history.len() {
            return Action::Nothing;
        }
        let a = t.history[t.at + 1].clone();
        self.tab_mut().at += 1;
        self.open(host, &a, false);
        Action::Redraw
    }

    pub fn reload(&mut self, host: &mut dyn Host) -> Action {
        let Some(a) = self.doc().map(|d| d.address.clone()) else { return Action::Nothing };
        let keep = self.tab().scroll;
        self.sheets.clear();
        self.open(host, &a, false);
        let max = self.max_scroll();
        self.tab_mut().scroll = keep.min(max);
        Action::Redraw
    }

    pub fn new_tab(&mut self, host: &mut dyn Host) -> Action {
        if self.tabs.len() >= MAX_TABS {
            return Action::Nothing;
        }
        self.tabs.push(Tab::new());
        self.current = self.tabs.len() - 1;
        self.open(host, "about:start", true);
        Action::Redraw
    }

    pub fn close_tab(&mut self, k: usize) -> Action {
        if k >= self.tabs.len() {
            return Action::Nothing;
        }
        if self.tabs.len() == 1 {
            return Action::Quit;
        }
        self.tabs.remove(k);
        if self.current >= self.tabs.len() || self.current > k {
            self.current = self.current.saturating_sub(1).min(self.tabs.len() - 1);
        }
        self.focus = Focus::Page;
        Action::Redraw
    }

    // ----- events --------------------------------------------------------

    pub fn wheel(&mut self, n: i32) -> Action {
        self.scroll_by(n * STEP)
    }

    pub fn click(&mut self, host: &mut dyn Host, x: i32, y: i32) -> Action {
        let l = self.layout();
        if let Some(p) = self.popup {
            let r = l.popup(p);
            if r.contains(x, y) {
                return self.popup_click(host, p, x - r.x, y - r.y);
            }
            self.popup = None;
            if !l.shield.contains(x, y) && !l.menu.contains(x, y) {
                return Action::Redraw;
            }
        }
        for (k, (tab, close)) in l.tabs.iter().enumerate() {
            if close.contains(x, y) {
                return self.close_tab(k);
            }
            if tab.contains(x, y) {
                self.current = k;
                self.focus = Focus::Page;
                return Action::Redraw;
            }
        }
        if l.plus.contains(x, y) {
            return self.new_tab(host);
        }
        if l.back.contains(x, y) {
            return self.back(host);
        }
        if l.forward.contains(x, y) {
            return self.forward(host);
        }
        if l.reload.contains(x, y) {
            return self.reload(host);
        }
        if l.home.contains(x, y) {
            self.open(host, "about:start", true);
            return Action::Redraw;
        }
        if l.address.contains(x, y) {
            if self.focus != Focus::Address {
                self.focus = Focus::Address;
                self.typed = self.doc().map(|d| if d.address == "about:start" { String::new() } else { d.address.clone() }).unwrap_or_default();
                self.whole = !self.typed.is_empty();
            } else {
                self.whole = false;
            }
            return Action::Redraw;
        }
        if l.shield.contains(x, y) {
            self.popup = if self.popup == Some(Popup::Shield) { None } else { Some(Popup::Shield) };
            return Action::Redraw;
        }
        if l.menu.contains(x, y) {
            self.popup = if self.popup == Some(Popup::Menu) { None } else { Some(Popup::Menu) };
            return Action::Redraw;
        }
        if l.page.contains(x, y) {
            return self.page_click(host, x - l.page.x, y - l.page.y + self.tab().scroll);
        }
        if self.focus != Focus::Page {
            self.leave_field();
            self.focus = Focus::Page;
            return Action::Redraw;
        }
        Action::Nothing
    }

    fn popup_click(&mut self, host: &mut dyn Host, p: Popup, x: i32, y: i32) -> Action {
        match p {
            Popup::Menu => {
                let row = (y - chrome::POPUP_PAD) / chrome::MENU_ROW;
                self.popup = None;
                match row {
                    0 => self.new_tab(host),
                    1 => self.reload(host),
                    2 => {
                        self.open(host, &format!("file://{}", DOWNLOADS), true);
                        Action::Redraw
                    }
                    3 => {
                        self.open(host, "about:tabi", true);
                        Action::Redraw
                    }
                    4 => Action::Quit,
                    _ => Action::Redraw,
                }
            }
            Popup::Shield => {
                let Some(site) = self.doc().and_then(|d| d.url.as_ref()).map(|u| u.host.clone()) else { return Action::Nothing };
                if chrome::shield_switch().contains(x, y) {
                    let on = !self.blocker.site_allowed(&site);
                    self.blocker.set_site_allowed(&site, on);
                    if on {
                        self.allowed.push(site.clone());
                    } else {
                        self.allowed.retain(|h| *h != site);
                    }
                    host.log(&format!("tabi: blocker {} on {}", if on { "off" } else { "on" }, site));
                    self.reload(host);
                    self.popup = Some(Popup::Shield);
                    return Action::Redraw;
                }
                Action::Nothing
            }
        }
    }

    fn page_click(&mut self, host: &mut dyn Host, x: i32, y: i32) -> Action {
        self.popup = None;
        let Some(hit) = self.doc().and_then(|d| d.page.hit(x, y)) else {
            if self.focus != Focus::Page {
                self.leave_field();
                self.focus = Focus::Page;
                return Action::Redraw;
            }
            return Action::Nothing;
        };
        if hit.control {
            return self.control_click(host, hit.node);
        }
        if let Some(href) = hit.link {
            self.leave_field();
            self.follow(host, &href);
            return Action::Redraw;
        }
        Action::Nothing
    }

    /// Follows a link of the current page.
    /// True when the page shown came from the web: what it links to or
    /// sends forms to must be a web page too (https), never one of arcane's
    /// files or tabi's own about: pages.
    fn on_web_page(&self) -> bool {
        self.doc().is_some_and(|d| d.url.is_some())
    }

    pub fn follow(&mut self, host: &mut dyn Host, href: &str) {
        let href = href.trim();
        if self.on_web_page() && href.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("about:")) {
            host.log(&format!("tabi: refused {} from a web page", href));
            return;
        }
        if href.starts_with("about:") || href.starts_with('/') {
            let a = if href.starts_with('/') && self.doc().is_some_and(|d| d.url.is_none()) { format!("file://{}", href) } else { href.to_string() };
            if !href.starts_with('/') || self.doc().is_some_and(|d| d.url.is_none()) {
                self.open(host, &a, true);
                return;
            }
        }
        let Some(base) = self.doc().and_then(|d| d.url.clone()) else {
            self.go(host, href);
            return;
        };
        let Some(target) = base.join(href) else { return };
        let target = target.upgraded();
        if target.without_fragment() == base.without_fragment() && target.fragment.is_some() {
            let y = self.doc().and_then(|d| d.page.anchor(target.fragment.as_deref().unwrap_or("")));
            if let Some(y) = y {
                let max = self.max_scroll();
                self.tab_mut().scroll = y.min(max);
            }
            return;
        }
        if target.scheme != "https" {
            // A web page never opens arcane's files (nor anything not https).
            host.log(&format!("tabi: refused {} from a web page", target));
            return;
        }
        self.open(host, &target.to_string(), true);
    }

    fn control_click(&mut self, host: &mut dyn Host, node: NodeId) -> Action {
        self.leave_field();
        let Some(doc) = self.tab().doc.as_ref() else { return Action::Nothing };
        let name = doc.dom.name(node).unwrap_or("").to_string();
        let kind = doc.dom.attr(node, "type").unwrap_or("").to_ascii_lowercase();
        let button = name == "button" || (name == "input" && matches!(kind.as_str(), "submit" | "image"));
        if button && doc.dom.attr(node, "type").map_or(true, |t| !t.eq_ignore_ascii_case("button") && !t.eq_ignore_ascii_case("reset")) {
            return self.submit(host, node, Some(node));
        }
        if name == "input" && matches!(kind.as_str(), "checkbox" | "radio") {
            let radio = kind == "radio";
            let group = doc.dom.attr(node, "name").unwrap_or("").to_string();
            let form = doc.dom.ancestor_named(node, "form");
            let doc = self.tab_mut().doc.as_mut().unwrap();
            if radio {
                let others: Vec<NodeId> = doc.dom.elements_named("input").into_iter().filter(|&n| {
                    doc.dom.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio"))
                        && doc.dom.attr(n, "name") == Some(group.as_str())
                        && doc.dom.ancestor_named(n, "form") == form
                }).collect();
                for n in others {
                    remove_attr(&mut doc.dom, n, "checked");
                }
                doc.dom.element_mut(node).unwrap().set_attr("checked", "");
            } else if doc.dom.attr(node, "checked").is_some() {
                remove_attr(&mut doc.dom, node, "checked");
            } else {
                doc.dom.element_mut(node).unwrap().set_attr("checked", "");
            }
            self.relayout();
            return Action::Redraw;
        }
        if name == "textarea" || (name == "input" && !matches!(kind.as_str(), "hidden" | "button" | "reset" | "file" | "color" | "range")) {
            self.field = if name == "textarea" { doc.dom.text_content(node) } else { doc.dom.attr(node, "value").unwrap_or("").to_string() };
            self.focus = Focus::Field(node);
            self.show_field();
            return Action::Redraw;
        }
        Action::Nothing
    }

    /// Writes the field being typed into the page, with a caret.
    fn show_field(&mut self) {
        let Focus::Field(node) = self.focus else { return };
        let shown = format!("{}_", self.field);
        self.set_field_value(node, &shown);
    }

    fn set_field_value(&mut self, node: NodeId, v: &str) {
        let Some(doc) = self.tab_mut().doc.as_mut() else { return };
        if doc.dom.name(node) == Some("textarea") {
            let kids: Vec<NodeId> = doc.dom.children(node).to_vec();
            if let Some(&k) = kids.first() {
                if let crate::dom::NodeKind::Text(t) = &mut doc.dom.nodes[k as usize].kind {
                    *t = v.to_string();
                }
            } else {
                doc.dom.append(node, crate::dom::NodeKind::Text(v.to_string()));
                doc.styles.push(doc.styles.get(node as usize).map_or(crate::style::Style::INITIAL, |s| crate::style::Style { display: crate::style::Display::Inline, ..s.inherit() }));
            }
        } else if let Some(e) = doc.dom.element_mut(node) {
            e.set_attr("value", v);
        }
        self.relayout();
    }

    /// Leaves the text field: its value without the caret.
    fn leave_field(&mut self) {
        if let Focus::Field(node) = self.focus {
            let v = self.field.clone();
            self.set_field_value(node, &v);
            self.focus = Focus::Page;
        }
    }

    fn relayout(&mut self) {
        let width = self.layout().page.w - chrome::SCROLLBAR;
        if let Some(doc) = self.tab_mut().doc.as_mut() {
            if doc.styles.len() < doc.dom.len() {
                doc.styles.resize(doc.dom.len(), crate::style::Style::INITIAL);
            }
            doc.relayout(width);
        }
    }

    /// Sends the form holding `node`.
    pub(crate) fn submit(&mut self, host: &mut dyn Host, node: NodeId, submitter: Option<NodeId>) -> Action {
        self.leave_field();
        let Some(doc) = self.doc() else { return Action::Nothing };
        let Some(form) = doc.dom.ancestor_named(node, "form") else { return Action::Nothing };
        let (method, action, query) = html::forms::submission(&doc.dom, form, submitter);
        let base = doc.url.clone();
        let address = doc.address.clone();
        let target = if action.starts_with("about:") {
            action.split('?').next().unwrap_or("").to_string()
        } else if action.is_empty() {
            match &base {
                Some(b) => b.to_string(),
                None => address.split('?').next().unwrap_or("").to_string(),
            }
        } else {
            match base.as_ref().and_then(|b| b.join(&action)) {
                Some(u) => u.upgraded().to_string(),
                None => return Action::Nothing,
            }
        };
        if base.is_some() && !target.starts_with("https://") {
            // A web page's form goes to a web page only (not file:, not about:).
            host.log(&format!("tabi: refused {} from a web page", target));
            return Action::Nothing;
        }
        if method == "POST" {
            if !target.starts_with("https://") {
                return Action::Nothing;
            }
            let doc = self.fetch_doc(host, &target, "POST", Some(query.as_bytes()));
            self.count(&doc);
            let tab = self.tab_mut();
            tab.history.truncate(tab.at + 1);
            tab.history.push(doc.address.clone());
            tab.at = tab.history.len() - 1;
            tab.doc = Some(doc);
            tab.scroll = 0;
            self.save_state(host);
            return Action::Redraw;
        }
        let path = target.split('?').next().unwrap_or("").split('#').next().unwrap_or("");
        let full = if query.is_empty() { path.to_string() } else { format!("{}?{}", path, query) };
        self.open(host, &full, true);
        Action::Redraw
    }

    /// Ctrl+C, X and V: all the text of the address row or the field with
    /// the keys, or a page's address.
    fn clipboard(&mut self, host: &mut dyn Host, k: u32) -> Action {
        use chrome::keys::*;
        let address = self.doc().map(|d| d.address.clone()).unwrap_or_default();
        let (lines, secret) = match self.focus {
            Focus::Field(n) => match self.doc().map(|d| (d.dom.name(n) == Some("textarea"), d.dom.attr(n, "type"))) {
                Some((area, t)) => (area, t.is_some_and(|t| t.eq_ignore_ascii_case("password"))),
                None => (false, false),
            },
            _ => (false, false),
        };
        let text = match self.focus {
            Focus::Page if k == CTRL_C => {
                host.copy(&address);
                return Action::Nothing;
            }
            Focus::Page => return Action::Nothing,
            Focus::Address => &mut self.typed,
            Focus::Field(_) => &mut self.field,
        };
        if k == CTRL_V {
            if self.focus == Focus::Address && core::mem::take(&mut self.whole) {
                text.clear();
            }
            let room = 4000usize.saturating_sub(text.len());
            let new = host.pasted();
            let new = &new[..new.floor_char_boundary(room)];
            text.extend(new.chars().filter(|&c| !c.is_control() || (c == '\n' && lines)));
        } else if !secret {
            host.copy(text);
            if k == CTRL_X {
                text.clear();
            }
        }
        self.show_field();
        Action::Redraw
    }

    pub fn key(&mut self, host: &mut dyn Host, k: u32) -> Action {
        use chrome::keys::*;
        if k == CTRL_L {
            self.leave_field();
            self.focus = Focus::Address;
            self.typed.clear();
            self.whole = false;
            return Action::Redraw;
        }
        if k == ESCAPE {
            if self.popup.is_some() {
                self.popup = None;
                return Action::Redraw;
            }
            self.leave_field();
            self.focus = Focus::Page;
            return Action::Redraw;
        }
        if matches!(k, CTRL_C | CTRL_X | CTRL_V) {
            return self.clipboard(host, k);
        }
        match k {
            CTRL_T => return self.new_tab(host),
            CTRL_W => return self.close_tab(self.current),
            CTRL_R | F5 => return self.reload(host),
            _ => {}
        }
        match self.focus {
            Focus::Address if k == CTRL_A => {
                self.whole = !self.typed.is_empty();
                Action::Redraw
            }
            Focus::Address if !matches!(k, UP | DOWN | PAGE_UP | PAGE_DOWN) => match k {
                ENTER => {
                    let t = core::mem::take(&mut self.typed);
                    self.focus = Focus::Page;
                    if !t.trim().is_empty() {
                        self.go(host, &t);
                    }
                    Action::Redraw
                }
                BACKSPACE => {
                    self.typed.pop();
                    if core::mem::take(&mut self.whole) {
                        self.typed.clear();
                    }
                    Action::Redraw
                }
                c if (0x20..0x100).contains(&c) && c != 0x7f => {
                    if core::mem::take(&mut self.whole) {
                        self.typed.clear();
                    }
                    if let Some(ch) = char::from_u32(c) {
                        if self.typed.len() < 2000 {
                            self.typed.push(ch);
                        }
                    }
                    Action::Redraw
                }
                _ => Action::Nothing,
            },
            Focus::Field(node) => match k {
                ENTER => {
                    let textarea = self.doc().and_then(|d| d.dom.name(node)) == Some("textarea");
                    if textarea {
                        self.field.push('\n');
                        self.show_field();
                        return Action::Redraw;
                    }
                    self.submit(host, node, None)
                }
                BACKSPACE => {
                    self.field.pop();
                    self.show_field();
                    Action::Redraw
                }
                TAB => {
                    self.leave_field();
                    Action::Redraw
                }
                c if (0x20..0x100).contains(&c) && c != 0x7f => {
                    if let Some(ch) = char::from_u32(c) {
                        if self.field.len() < 4000 {
                            self.field.push(ch);
                        }
                    }
                    self.show_field();
                    Action::Redraw
                }
                _ => Action::Nothing,
            },
            Focus::Page | Focus::Address => {
                let view = self.view_h();
                match k {
                    UP => self.scroll_by(-STEP),
                    DOWN => self.scroll_by(STEP),
                    PAGE_UP => self.scroll_by(-(view - 40)),
                    PAGE_DOWN | SPACE => self.scroll_by(view - 40),
                    HOME => self.scroll_by(-i32::MAX / 2),
                    END => self.scroll_by(i32::MAX / 2),
                    BACKSPACE => self.back(host),
                    _ => Action::Nothing,
                }
            }
        }
    }
}

fn remove_attr(dom: &mut Dom, node: NodeId, name: &str) {
    if let Some(e) = dom.element_mut(node) {
        e.attrs.retain(|(n, _)| n != name);
    }
}

/// The title of an error page for jinxed's network error `code`.
fn title_of(code: i64) -> &'static str {
    match code {
        -8 | -9 | -10 | -11 => t!("not a secure connection"),
        -2 => t!("site not found"),
        -1 => t!("no network"),
        _ => t!("cannot open the page"),
    }
}
