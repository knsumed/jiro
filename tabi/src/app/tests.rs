use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use alloc::{format, vec};

use super::*;

/// A pretend network and disk: answers by URL, records every request.
#[derive(Default)]
struct Fake {
    sites: BTreeMap<String, Vec<u8>>,
    files: BTreeMap<String, Vec<u8>>,
    asked: Vec<String>,
    bodies: Vec<String>,
    log: Vec<String>,
    clip: String,
    now: u64,
}

impl Fake {
    fn page(&mut self, url: &str, html: &str) {
        self.reply(url, &format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}", html.len(), html));
    }
    fn reply(&mut self, url: &str, raw: &str) {
        self.sites.insert(url.to_string(), raw.as_bytes().to_vec());
    }
}

impl Host for Fake {
    fn fetch(&mut self, url: &Url, request: &[u8]) -> Result<Vec<u8>, FetchError> {
        assert_eq!(url.scheme, "https", "tabi asked for a plain connection");
        let key = url.without_fragment().to_string();
        self.asked.push(key.clone());
        let req = String::from_utf8_lossy(request).to_string();
        if let Some(i) = req.find("\r\n\r\n") {
            self.bodies.push(req[i + 4..].to_string());
        }
        let path_key = key.split('?').next().unwrap().to_string();
        match self.sites.get(&key).or_else(|| self.sites.get(&path_key)) {
            Some(b) => Ok(b.clone()),
            None => Err(FetchError { code: -2, text: "site not found".into() }),
        }
    }
    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        self.files.get(path).cloned()
    }
    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        self.files.insert(path.to_string(), data.to_vec());
        true
    }
    fn exists(&mut self, path: &str) -> bool {
        self.files.contains_key(path)
    }
    fn list(&mut self, folder: &str) -> Vec<String> {
        self.files.keys().filter(|k| k.starts_with(folder)).cloned().collect()
    }
    fn log(&mut self, line: &str) {
        self.log.push(line.to_string());
    }
    fn status(&mut self, _: &str) {}
    fn now(&mut self) -> u64 {
        self.now
    }
    fn copy(&mut self, text: &str) {
        self.clip = text.to_string();
    }
    fn pasted(&mut self) -> String {
        self.clip.clone()
    }
}

fn browser() -> Browser {
    Browser::new(1000, 700, 0xe8331c)
}

fn texts(d: &Doc) -> String {
    let mut s = String::new();
    for it in &d.page.items {
        if let crate::layout::Item::Text { text, .. } = it {
            s.push_str(text);
            s.push(' ');
        }
    }
    s
}

#[test]
fn starts_on_the_start_page_with_no_network() {
    let mut b = browser();
    let mut h = Fake::default();
    b.open(&mut h, "about:start", true);
    let d = b.doc().unwrap();
    assert!(texts(d).contains("the arcane web browser"));
    assert!(d.page.anchor("logo").is_some());
    assert!(h.asked.is_empty());
    let mut px = vec![0u32; 1000 * 700];
    chrome::draw(&b, &mut px);
}

#[test]
fn typed_addresses_are_always_https() {
    let mut b = browser();
    let mut h = Fake::default();
    h.page("https://example.com/", "<title>Example</title><p>hello");
    b.go(&mut h, "example.com");
    assert_eq!(h.asked, ["https://example.com/"]);
    assert_eq!(b.doc().unwrap().title, "Example");
    assert!(b.doc().unwrap().secure);
    b.go(&mut h, "http://example.com/");
    assert_eq!(h.asked.last().unwrap(), "https://example.com/");
}

#[test]
fn http_links_are_upgraded_and_http_redirects_refused() {
    let mut b = browser();
    let mut h = Fake::default();
    h.page("https://a.test/", "<a href=\"http://b.test/x\">b</a> <a href=\"/away\">away</a>");
    h.page("https://b.test/x", "<title>B</title>");
    h.reply("https://a.test/away", "HTTP/1.1 302 Found\r\nLocation: http://c.test/\r\nContent-Length: 0\r\n\r\n");
    b.go(&mut h, "a.test");
    b.follow(&mut h, "http://b.test/x");
    assert_eq!(b.doc().unwrap().title, "B");
    b.back(&mut h);
    b.follow(&mut h, "/away");
    assert!(texts(b.doc().unwrap()).contains("not secure"));
    assert!(!h.asked.iter().any(|a| a.starts_with("http:") || a.contains("c.test")));
    assert!(h.log.iter().any(|l| l.contains("refused redirect to http://c.test/")));
}

#[test]
fn certificate_errors_show_a_page_and_nothing_else() {
    let mut b = browser();
    let mut h = Fake::default();
    b.go(&mut h, "nowhere.test");
    let t = texts(b.doc().unwrap());
    assert!(t.contains("site not found"), "{}", t);
    assert!(!b.doc().unwrap().secure);
}

#[test]
fn history_back_and_forward() {
    let mut b = browser();
    let mut h = Fake::default();
    h.page("https://a.test/", "<title>A</title><a href=/b>b</a>");
    h.page("https://a.test/b", "<title>Bee</title>");
    b.go(&mut h, "a.test");
    b.follow(&mut h, "/b");
    assert_eq!(b.doc().unwrap().title, "Bee");
    b.back(&mut h);
    assert_eq!(b.doc().unwrap().title, "A");
    b.forward(&mut h);
    assert_eq!(b.doc().unwrap().title, "Bee");
}

#[test]
fn style_sheets_load_and_ad_sheets_are_blocked() {
    let mut b = browser();
    b.blocker.add_list("/css/ads-$stylesheet\n##.ad_banner\n", ListKind::Ads);
    let mut h = Fake::default();
    h.page(
        "https://s.test/",
        "<link rel=stylesheet href=/style.css><link rel=stylesheet href=/css/ads-top.css>\
<h1>T</h1><div class=ad_banner>BUY NOW</div>",
    );
    h.reply("https://s.test/style.css", "HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Length: 30\r\n\r\nh1 { background: #2050a0; }   ");
    b.go(&mut h, "s.test");
    assert!(h.asked.contains(&"https://s.test/style.css".to_string()));
    assert!(!h.asked.iter().any(|a| a.contains("ads-top")));
    let d = b.doc().unwrap();
    assert_eq!(d.stats.blocked(), 1);
    assert!(!texts(d).contains("BUY NOW"));
    assert!(d.page.items.iter().any(|i| matches!(i, crate::layout::Item::Rect { color: 0x2050a0, .. })));
}

#[test]
fn the_shield_turns_the_blocker_off_for_a_site() {
    let mut b = browser();
    b.blocker.add_list("##.ad_banner\n", ListKind::Ads);
    let mut h = Fake::default();
    h.page("https://s.test/", "<div class=ad_banner>BUY NOW</div>");
    b.go(&mut h, "s.test");
    assert!(!texts(b.doc().unwrap()).contains("BUY NOW"));
    let l = b.layout();
    b.click(&mut h, l.shield.x + 5, l.shield.y + 5);
    assert_eq!(b.popup, Some(Popup::Shield));
    let r = l.popup(Popup::Shield);
    let sw = chrome::shield_switch();
    b.click(&mut h, r.x + sw.x + sw.w - 5, r.y + sw.y + 5);
    assert!(texts(b.doc().unwrap()).contains("BUY NOW"));
    assert_eq!(b.allowed, ["s.test"]);
    assert_eq!(h.files.get("/arcane/home/.tabi/allowed.txt").unwrap(), b"s.test\n");
}

#[test]
fn forms_send_get_and_post() {
    let mut b = browser();
    let mut h = Fake::default();
    h.page(
        "https://f.test/",
        "<form action=/search><input name=q value=''><input type=submit value=go></form>\
<form action=/post method=post><input type=hidden name=who value=tabi><input type=submit name=go value=send></form>",
    );
    h.page("https://f.test/search", "<title>searched</title>");
    h.page("https://f.test/post", "<title>posted</title>");
    b.go(&mut h, "f.test");
    let inputs = b.doc().unwrap().dom.elements_named("input");
    // type in the field, then press Enter
    b.control_click(&mut h, inputs[0]);
    assert_eq!(b.focus, Focus::Field(inputs[0]));
    for c in "two words".chars() {
        b.key(&mut h, c as u32);
    }
    b.key(&mut h, chrome::keys::ENTER);
    assert_eq!(h.asked.last().unwrap(), "https://f.test/search?q=two+words");
    assert_eq!(b.doc().unwrap().title, "searched");
    b.back(&mut h);
    let inputs = b.doc().unwrap().dom.elements_named("input");
    b.control_click(&mut h, inputs[3]);
    assert_eq!(h.asked.last().unwrap(), "https://f.test/post");
    assert_eq!(h.bodies.last().unwrap(), "who=tabi&go=send");
    assert_eq!(b.doc().unwrap().title, "posted");
}

#[test]
fn copy_and_paste() {
    use chrome::keys::*;
    let mut b = browser();
    let mut h = Fake::default();
    h.page("https://f.test/", "<title>f</title><input name=q value=''><input type=password name=p value='hush'><textarea name=t>a</textarea>");
    h.page("https://g.test/", "<title>g</title>");
    b.go(&mut h, "f.test");
    b.key(&mut h, CTRL_C);
    assert_eq!(h.clip, "https://f.test/", "a page gives its address");
    // A click on the address row leaves the address there: pasting one
    // takes its place.
    let l = b.layout();
    b.click(&mut h, l.address.x + 200, l.address.y + 5);
    h.clip = "https://g.test/\n".into();
    b.key(&mut h, CTRL_V);
    assert_eq!(b.typed, "https://g.test/");
    b.key(&mut h, 'x' as u32);
    b.key(&mut h, CTRL_X);
    assert_eq!((h.clip.as_str(), b.typed.as_str()), ("https://g.test/x", ""));
    b.key(&mut h, ESCAPE);
    let inputs = b.doc().unwrap().dom.elements_named("input");
    b.control_click(&mut h, inputs[0]);
    h.clip = "two\nlines".into();
    b.key(&mut h, CTRL_V);
    assert_eq!(b.field, "twolines");
    b.control_click(&mut h, inputs[1]);
    b.key(&mut h, CTRL_C);
    assert_eq!(h.clip, "two\nlines", "a password is not copied");
    let area = b.doc().unwrap().dom.elements_named("textarea")[0];
    b.control_click(&mut h, area);
    b.key(&mut h, CTRL_V);
    assert_eq!(b.field, "atwo\nlines");
    h.clip = "é".repeat(3000);
    b.key(&mut h, CTRL_V);
    assert!(b.field.len() <= 4000);
}

#[test]
fn searches_go_to_duckduckgo_or_to_your_files() {
    let mut b = browser();
    let mut h = Fake::default();
    h.page("https://html.duckduckgo.com/html/", "<title>DuckDuckGo</title>");
    b.go(&mut h, "virtio net driver");
    assert_eq!(h.asked.last().unwrap(), "https://html.duckduckgo.com/html/?q=virtio+net+driver");
    h.files.insert("/arcane/home/notes.txt".into(), b"read the virtio chapter first\nthen the queue".to_vec());
    b.ddg = false;
    b.go(&mut h, "virtio queue");
    let t = texts(b.doc().unwrap());
    assert!(t.contains("notes.txt"), "{}", t);
    assert!(t.contains("1 result "), "{}", t);
    assert!(h.log.iter().any(|l| l == "tabi: 1 files hold \"virtio queue\""), "{:?}", h.log);
}

#[test]
fn files_that_are_not_pages_go_to_downloads() {
    let mut b = browser();
    let mut h = Fake::default();
    h.reply("https://d.test/a%20b.zip", "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: 3\r\n\r\nPK!");
    b.go(&mut h, "https://d.test/a%20b.zip");
    assert_eq!(h.files.get("/arcane/home/downloads/a_b.zip").unwrap(), b"PK!");
    b.go(&mut h, "https://d.test/a%20b.zip");
    assert_eq!(h.files.get("/arcane/home/downloads/a_b-1.zip").unwrap(), b"PK!");
    assert!(texts(b.doc().unwrap()).contains("downloaded"));
}

#[test]
fn web_pages_cannot_open_arcane_files() {
    let mut b = browser();
    let mut h = Fake::default();
    h.files.insert("/arcane/home/notes.txt".into(), b"secret".to_vec());
    h.page("https://evil.test/", "<a href=\"file:///arcane/home/notes.txt\">x</a>");
    b.go(&mut h, "evil.test");
    b.follow(&mut h, "file:///arcane/home/notes.txt");
    assert!(b.doc().unwrap().url.as_ref().is_some_and(|u| u.host == "evil.test"));
    // but the user can type an arcane path
    b.go(&mut h, "/arcane/home/notes.txt");
    assert!(texts(b.doc().unwrap()).contains("secret"));
}

#[test]
fn tabs_open_switch_and_close() {
    let mut b = browser();
    let mut h = Fake::default();
    b.open(&mut h, "about:start", true);
    b.new_tab(&mut h);
    assert_eq!(b.tabs.len(), 2);
    assert_eq!(b.current, 1);
    assert_eq!(b.focus, Focus::Address);
    let l = b.layout();
    b.click(&mut h, l.tabs[0].0.x + 20, l.tabs[0].0.y + 8);
    assert_eq!(b.current, 0);
    assert_eq!(b.close_tab(1), Action::Redraw);
    assert_eq!(b.close_tab(0), Action::Quit);
}

#[test]
fn an_address_is_typed_without_a_click_and_over_the_old_one() {
    use chrome::keys::*;
    let (mut b, mut h) = (browser(), Fake::default());
    h.page("https://a.test/", "<title>A</title>");
    h.page("https://b.test/", "<title>B</title>");
    let press = |b: &mut Browser, h: &mut Fake, keys: &str| {
        for c in keys.chars() {
            b.key(h, if c == '\n' { ENTER } else { c as u32 });
        }
    };
    b.open(&mut h, "about:start", false);
    press(&mut b, &mut h, "a.test\n");
    assert_eq!((b.doc().unwrap().title.as_str(), b.focus), ("A", Focus::Page));
    // A click on the address chooses it all; a second one puts the cursor in.
    let a = b.layout().address;
    b.click(&mut h, a.x + 30, a.y + 5);
    assert!(b.whole);
    press(&mut b, &mut h, "b.test");
    assert_eq!(b.typed, "b.test");
    b.key(&mut h, CTRL_A);
    b.key(&mut h, BACKSPACE);
    assert_eq!(b.typed, "");
    b.key(&mut h, ESCAPE);
    b.click(&mut h, a.x + 30, a.y + 5);
    b.click(&mut h, a.x + 30, a.y + 5);
    press(&mut b, &mut h, "x\u{8}\n");
    assert_eq!(b.doc().unwrap().title, "A", "added to, then taken back");
    assert_eq!((b.key(&mut h, CTRL_T), b.tabs.len()), (Action::Redraw, 2));
    assert_eq!((b.key(&mut h, CTRL_W), b.tabs.len()), (Action::Redraw, 1));
    assert_eq!((b.key(&mut h, F5), b.key(&mut h, CTRL_W)), (Action::Redraw, Action::Quit));
}

#[test]
fn scrolling_stays_inside_the_page() {
    let mut b = browser();
    let mut h = Fake::default();
    let long: String = (0..300).map(|k| format!("<p>line {}</p>", k)).collect();
    h.page("https://l.test/", &long);
    b.go(&mut h, "l.test");
    assert_eq!(b.wheel(-1), Action::Nothing);
    b.key(&mut h, chrome::keys::PAGE_DOWN);
    assert!(b.tab().scroll > 0);
    b.key(&mut h, chrome::keys::END);
    assert_eq!(b.tab().scroll, b.max_scroll());
    b.key(&mut h, chrome::keys::HOME);
    assert_eq!(b.tab().scroll, 0);
}

#[test]
fn state_survives_a_restart() {
    let mut h = Fake::default();
    h.page("https://a.test/", "<title>A</title>");
    let mut b = browser();
    b.go(&mut h, "a.test");
    let mut again = browser();
    again.load_state(&mut h);
    assert_eq!(again.today.pages, 1);
    assert_eq!(again.recent[0], ("A".to_string(), "https://a.test/".to_string()));
}

#[test]
fn broken_answers_give_an_error_page() {
    let mut b = browser();
    let mut h = Fake::default();
    h.reply("https://cut.test/", "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort");
    b.go(&mut h, "cut.test");
    assert!(texts(b.doc().unwrap()).contains("cut short"));
    h.reply("https://loop.test/", "HTTP/1.1 302 Found\r\nLocation: /\r\nContent-Length: 0\r\n\r\n");
    b.go(&mut h, "loop.test");
    assert!(texts(b.doc().unwrap()).contains("too many redirects"));
}

#[test]
fn tracking_parameters_are_never_sent() {
    let mut b = browser();
    let mut h = Fake::default();
    h.page("https://n.test/a?id=7", "<title>A</title>");
    h.reply("https://n.test/go", "HTTP/1.1 302 Found\r\nLocation: /a?id=7&utm_campaign=x&gclid=y\r\nContent-Length: 0\r\n\r\n");
    b.go(&mut h, "https://n.test/a?fbclid=z&id=7&utm_source=mail");
    assert_eq!(h.asked, ["https://n.test/a?id=7"]);
    b.follow(&mut h, "/go");
    assert_eq!(h.asked.last().unwrap(), "https://n.test/a?id=7");
    assert!(!h.asked.iter().any(|a| a.contains("utm_") || a.contains("clid")));
    assert_eq!(b.doc().unwrap().title, "A");
}

/// tabi has a 1 MiB stack on arcane: the deepest page (html::MAX_DEPTH)
/// must load and draw in half of that.
#[test]
fn the_deepest_page_fits_the_stack() {
    let t = std::thread::Builder::new()
        .stack_size(512 << 10)
        .spawn(|| {
            let mut html = String::from("<title>deep</title>");
            for i in 0..400 {
                html.push_str(if i % 3 == 0 { "<div style=\"padding:1px\">" } else if i % 3 == 1 { "<ul><li>" } else { "<table><tr><td>" });
            }
            html.push_str("bottom");
            let mut b = browser();
            let mut h = Fake::default();
            h.page("https://deep.test/", &html);
            b.go(&mut h, "deep.test");
            assert_eq!(b.doc().unwrap().title, "deep");
            let mut px = vec![0u32; 1000 * 700];
            chrome::draw(&b, &mut px);
        })
        .unwrap();
    t.join().unwrap();
}

#[test]
fn the_address_row_shows_the_real_site() {
    use crate::app::chrome::{fit_left, web_address};
    // A look-alike of DuckDuckGo gets its own host, and never its title.
    let u = Url::parse("https://myduckduckgo.com/?q=x").unwrap();
    assert_eq!(web_address(&u, "https://myduckduckgo.com/?q=x"), ("myduckduckgo.com".into(), "https://myduckduckgo.com/?q=x".into()));
    let u = Url::parse("https://html.duckduckgo.com/html/?q=arcane+os%21").unwrap();
    assert_eq!(web_address(&u, "x").0, "DuckDuckGo");
    assert_eq!(web_address(&u, "x").1, "arcane os!");
    // A long host keeps its end.
    let host = "www.paypal.com.account-verification-0123456789-0123456789-0123456789.evil.example";
    let shown = fit_left(host, 200);
    assert!(shown.starts_with('…') && shown.ends_with(".evil.example"), "{shown}");
    assert!(crate::paint::text_width(&shown, 1) <= 200);
}

#[test]
fn web_pages_cannot_reach_files_or_about_pages() {
    let mut b = browser();
    let mut h = Fake::default();
    h.files.insert("/arcane/home/.tabi/recent.txt".into(), b"https://bank.test/ secret".to_vec());
    h.files.insert("/arcane/home/notes.txt".into(), b"password 1234".to_vec());
    h.page(
        "https://evil.test/",
        "<title>evil</title><form action=\"file:///arcane/home/.tabi/recent.txt\"><button id=a>go</button></form>\
         <form><button formaction=\"about:search?engine=arcane&q=password\" id=b>go</button></form>\
         <form method=post action=\"about:tabi\"><button id=c>go</button></form>",
    );
    b.go(&mut h, "evil.test");
    let buttons: Vec<_> = b.doc().unwrap().dom.elements_named("button");
    for n in buttons {
        b.submit(&mut h, n, Some(n));
        assert_eq!(b.doc().unwrap().title, "evil", "a form left the web");
    }
    for href in ["about:search?engine=arcane&q=password", "ABOUT:tabi", "file:///arcane/home/notes.txt", "/arcane/home/notes.txt"] {
        b.follow(&mut h, href);
        let d = b.doc().unwrap();
        assert!(d.address.starts_with("https://") && !texts(d).contains("1234"), "{href} opened {}", d.address);
    }
    assert!(!texts(b.doc().unwrap()).contains("1234"));
    assert!(b.ddg, "the search engine changed");
}

#[test]
fn a_refused_redirect_keeps_the_address_that_sent_it() {
    let mut b = browser();
    let mut h = Fake::default();
    h.reply("https://r.test/x", "HTTP/1.1 302 Found\r\nLocation: file:///arcane/home/notes.txt\r\nContent-Length: 0\r\n\r\n");
    h.files.insert("/arcane/home/notes.txt".into(), b"password 1234".to_vec());
    b.go(&mut h, "https://r.test/x");
    assert_eq!(b.tab().history.last().unwrap(), "https://r.test/x");
    b.reload(&mut h);
    assert!(!texts(b.doc().unwrap()).contains("1234"));
}

#[test]
fn redirects_do_not_get_round_the_blocker() {
    let mut b = browser();
    let mut h = Fake::default();
    b.blocker.add_list("||malware.test^$document\n||ads.test^", crate::blocker::ListKind::User);
    h.reply("https://short.test/x", "HTTP/1.1 302 Found\r\nLocation: https://malware.test/payload\r\nContent-Length: 0\r\n\r\n");
    h.page("https://malware.test/payload", "<title>payload</title>");
    h.reply("https://p.test/s.css", "HTTP/1.1 301 Moved\r\nLocation: https://ads.test/a.css\r\nContent-Length: 0\r\n\r\n");
    h.page("https://p.test/", "<title>p</title><link rel=stylesheet href=/s.css>");
    b.go(&mut h, "https://short.test/x");
    assert!(!h.asked.iter().any(|a| a.contains("malware")), "{:?}", h.asked);
    assert_ne!(b.doc().unwrap().title, "payload");
    b.go(&mut h, "https://p.test/");
    assert!(!h.asked.iter().any(|a| a.contains("ads.test")), "{:?}", h.asked);
    assert!(h.log.iter().any(|l| l.starts_with("tabi: blocked https://ads.test/a.css")));
}

#[test]
fn long_titles_are_cut_and_recent_stays_small() {
    let mut b = browser();
    let mut h = Fake::default();
    let title = "x".repeat(100_000);
    h.page("https://t.test/", &format!("<title>{title}\u{7}</title>"));
    b.go(&mut h, "t.test");
    assert_eq!(b.doc().unwrap().title.chars().count(), crate::dom::MAX_TITLE);
    let saved = h.files.get("/arcane/home/.tabi/recent.txt").unwrap().len();
    assert!(saved < 1000, "recent.txt is {saved} bytes");
    // A huge recent.txt (from an older tabi, or written by hand) is cut.
    h.files.insert("/arcane/home/.tabi/recent.txt".into(), format!("https://a.test/ {}\n", "y".repeat(5 << 20)).into_bytes());
    let mut b = browser();
    b.load_state(&mut h);
    assert!(b.recent.iter().all(|(t, _)| t.chars().count() <= crate::dom::MAX_TITLE));
}

#[test]
fn downloads_never_overwrite_and_pages_stay_text() {
    let mut b = browser();
    let mut h = Fake::default();
    h.reply("https://d.test/page.html", "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 3\r\n\r\nabc");
    b.go(&mut h, "https://d.test/page.html");
    assert!(h.files.contains_key("/arcane/home/downloads/page.html.txt"), "{:?}", h.files.keys());
    h.reply("https://d.test/a.bin", "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 3\r\n\r\nnew");
    h.files.insert("/arcane/home/downloads/a.bin".into(), b"old".to_vec());
    for k in 1..100 {
        h.files.insert(format!("/arcane/home/downloads/a-{k}.bin"), b"old".to_vec());
    }
    b.go(&mut h, "https://d.test/a.bin");
    assert!(h.files.iter().filter(|(p, _)| p.contains("/downloads/a")).all(|(_, d)| d == b"old"));
    assert!(texts(b.doc().unwrap()).contains("too many files"));
}

#[test]
fn the_menu_shows_the_downloads() {
    let mut b = browser();
    let mut h = Fake::default();
    b.open(&mut h, "about:start", true);
    let downloads = |b: &mut Browser, h: &mut Fake| {
        let l = b.layout();
        b.click(h, l.menu.x + 5, l.menu.y + 5);
        let r = l.popup(Popup::Menu);
        b.click(h, r.x + 20, r.y + chrome::POPUP_PAD + 2 * chrome::MENU_ROW + 5);
        texts(b.doc().unwrap())
    };
    assert!(downloads(&mut b, &mut h).contains("nothing here yet"));
    for name in ["a <b>.txt", "100%25 #1?.txt", "more/c.txt"] {
        h.files.insert(format!("{}/{}", DOWNLOADS, name), format!("I am {}", name).into_bytes());
    }
    let t = downloads(&mut b, &mut h);
    assert!(t.contains("a <b>.txt") && t.contains("more/c.txt"), "{t}");
    // Each link opens its file, whatever its name.
    let links: Vec<String> = {
        let d = &b.doc().unwrap().dom;
        d.elements_named("a").into_iter().filter_map(|n| d.attr(n, "href").map(String::from)).filter(|a| a.starts_with(DOWNLOADS)).collect()
    };
    assert_eq!(links.len(), 3);
    for (link, name) in links.iter().zip(["100%25 #1?.txt", "a <b>.txt", "more/c.txt"]) {
        downloads(&mut b, &mut h);
        b.follow(&mut h, link);
        let t = texts(b.doc().unwrap());
        assert!(t.contains(&format!("I am {}", name)), "{link}: {t}");
        b.reload(&mut h);
        assert_eq!(texts(b.doc().unwrap()), t, "reloaded");
        b.back(&mut h);
        assert!(texts(b.doc().unwrap()).contains("more/c.txt"), "back to the folder");
    }
    // A folder that is not there is still an error.
    b.go(&mut h, "/arcane/home/nothing");
    assert!(texts(b.doc().unwrap()).contains("no such file"));
}

#[test]
fn style_sheets_are_loaded_once_until_a_reload() {
    let mut b = browser();
    let mut h = Fake::default();
    let css = |more: &str| format!("HTTP/1.1 200 OK\r\nContent-Type: text/css\r\n{more}Content-Length: 22\r\n\r\nh1 {{ color: #2050a0; }}");
    h.page("https://s.test/", "<link rel=stylesheet href=/s.css><link rel=stylesheet href=/no.css><h1>A</h1><a href=/b>b</a>");
    h.page("https://s.test/b", "<link rel=stylesheet href=/s.css#x><h1>B</h1>");
    h.reply("https://s.test/s.css", &css(""));
    h.reply("https://s.test/no.css", &css("Cache-Control: private, No-Store\r\n"));
    let count = |h: &Fake, end: &str| h.asked.iter().filter(|a| a.ends_with(end)).count();
    let blue = |b: &Browser| b.doc().unwrap().page.items.iter().any(|i| matches!(i, crate::layout::Item::Text { color: 0x2050a0, .. }));
    b.go(&mut h, "s.test");
    b.follow(&mut h, "/b");
    assert!(blue(&b), "the kept sheet is used");
    b.back(&mut h);
    assert_eq!((count(&h, "/s.css"), count(&h, "/no.css")), (1, 2));
    b.reload(&mut h);
    assert_eq!(count(&h, "/s.css"), 2);
    // Never more than 32 of them, the oldest go first.
    for i in 0..40 {
        b.keep_sheet(format!("{i}"), String::new());
    }
    assert_eq!((b.sheets.len(), b.sheets[0].0.as_str()), (32, "8"));
    for i in 0..10 {
        b.keep_sheet(format!("big {i}"), "x".repeat(MAX_SHEET));
    }
    assert_eq!(b.sheets.len(), 8);
}

#[test]
fn a_larger_window_lays_the_page_out_again() {
    let (mut b, mut h) = (browser(), Fake::default());
    h.page("https://long.example/", &format!("<p>{}</p>", "some words ".repeat(4000)));
    b.go(&mut h, "long.example");
    b.wheel(100);
    let (tall, down) = (b.doc().unwrap().page.height, b.tabs[0].scroll);
    let (w, high) = (b.w, b.h);
    b.resize(w * 2, high);
    let now = b.doc().unwrap().page.height;
    assert!(now < tall * 2 / 3 && b.tabs[0].scroll < down && b.tabs[0].scroll > 0);
    let mut px = vec![0u32; (w * 2 * high) as usize];
    chrome::draw(&b, &mut px);
    assert_ne!(px[px.len() - 1], 0);
    assert_eq!(h.asked.len(), 1, "nothing loaded again");
    b.resize(w, high);
    assert_eq!(b.doc().unwrap().page.height, tall);
}

#[test]
fn the_glass_look() {
    let (mut b, mut h) = (browser(), Fake::default());
    let (w, high) = (b.w, b.h);
    let mut px = vec![0u32; (w * high) as usize];
    crate::glass::set_glass(true);
    b.open(&mut h, "about:start", false);
    chrome::draw(&b, &mut px);
    let html = pages::start(0x48b4dc, true, pages::Today::default(), 5, &[(String::from("label>&gt;x"), String::from("https://a.example/"))]);
    // A web page of the very colour of tabi's own is not glass.
    h.page("https://dark.example/", "<style>html{background:#0d0d0d}</style>hi");
    b.go(&mut h, "dark.example");
    let mut web = vec![0u32; px.len()];
    chrome::draw(&b, &mut web);
    b.popup = Some(Popup::Shield);
    chrome::draw(&b, &mut px.clone());
    crate::glass::set_glass(false);
    let at = ((high - 40) * w + 10) as usize;
    assert_eq!((px[at], web[at]), (crate::glass::CLEAR, 0x0d0d0d));
    assert!(html.contains("label>Places<") && html.contains("label&gt;&amp;gt;x"));
}

/// Lets the browser do all its work between events.
fn idle(b: &mut Browser, h: &mut Fake) {
    for _ in 0..50 {
        b.tick(h);
    }
}

fn pictures(d: &Doc) -> Vec<(i32, i32)> {
    d.page.items.iter().filter_map(|i| if let Item::Image { w, h, .. } = i { Some((*w, *h)) } else { None }).collect()
}

const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='20'><path d='M0 0h20v20H0z' fill='red'/></svg>";

#[test]
fn pictures_come_after_the_page() {
    let mut b = browser();
    let mut h = Fake::default();
    h.page(
        "https://a.test/",
        "<body style='margin:0;background:#00ff00'><img src=/p.svg><img src='/p.svg#x' width=10><img src=/ads/x.gif width=50 height=50>\
         <img src=/none.png width=30 height=30><img src='data:image/gif;base64,R0lGODlhAQABAIAAAP8AAAAAACwAAAAAAQABAAACAkQBADs' height=8>",
    );
    h.reply("https://a.test/p.svg", &format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}", SVG.len(), SVG));
    b.blocker.add_list("/ads/", ListKind::Ads);
    b.go(&mut h, "a.test");
    assert_eq!(h.asked, ["https://a.test/"], "the page shows first");
    idle(&mut b, &mut h);
    assert_eq!(h.asked[1..], ["https://a.test/p.svg", "https://a.test/none.png"]);
    let d = b.doc().unwrap();
    assert_eq!((d.stats.ads, pictures(d)), (1, vec![(40, 20), (10, 5), (30, 30), (8, 8)]));
    let mut px = vec![0u32; 1000 * 700];
    chrome::draw(&b, &mut px);
    let page = b.layout().page;
    let at = |x: i32, y: i32| px[((page.y + y) * 1000 + page.x + x) as usize];
    // Red, the page through what is see-through, the small one below it,
    // the box of the one that did not come, the one inside the page.
    assert_eq!([at(5, 25), at(25, 25), at(42, 28), at(48, 28), at(55, 20), at(84, 28)], [0xFF0000, 0xFF00, 0xFF0000, 0xFF00, 0xF2F2F2, 0xFF0000]);
}

#[test]
fn pictures_of_the_disk_are_for_its_own_pages() {
    let mut b = browser();
    let mut h = Fake::default();
    h.files.insert("/arcane/home/a b/p.svg".into(), SVG.into());
    h.files.insert("/arcane/home/a b/x.html".into(), b"<img src=p.svg><img src=https://a.test/y.png>".to_vec());
    h.page("https://a.test/", "<img src=file:///arcane/home/a%20b/p.svg>");
    b.open(&mut h, "/arcane/home/a b/x.html", true);
    idle(&mut b, &mut h);
    assert_eq!(pictures(b.doc().unwrap()), [(40, 20)]);
    assert!(h.asked.is_empty());
    b.go(&mut h, "a.test");
    idle(&mut b, &mut h);
    assert_eq!((pictures(b.doc().unwrap()).len(), h.asked.len()), (0, 1));
}

#[test]
fn a_moving_picture_moves_and_the_text_stays() {
    let mut b = browser();
    let mut h = Fake::default();
    // Red for 50 ms, then blue for ever.
    let gif = b"GIF89a\x01\0\x01\0\x91\0\0\xff\0\0\0\0\xff\0\0\0\0\0\0\
        !\xf9\x04\x04\x05\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0!\xf9\x04\x04\x05\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02\x4c\x01\0;";
    h.files.insert("/m.gif".into(), gif.to_vec());
    h.files.insert("/x.html".into(), format!("<img src=m.gif><p>one{}<p>here{}", "<br>x".repeat(50), "<br>y".repeat(90)).into_bytes());
    b.open(&mut h, "/x.html", true);
    let y = |b: &Browser| b.doc().unwrap().page.items.iter().find_map(|i| if let Item::Text { text, y, .. } = i { (text == "here").then_some(*y) } else { None });
    let from = y(&b).unwrap();
    b.tabs[0].scroll = from;
    idle(&mut b, &mut h);
    assert!(y(&b).unwrap() > from);
    assert_eq!(b.tabs[0].scroll, y(&b).unwrap());
    // Out of sight it waits.
    h.now = 60;
    assert_eq!(b.tick(&mut h), Action::Nothing);
    b.tabs[0].scroll = 0;
    let n = b.doc().unwrap().dom.elements_named("img")[0];
    assert_eq!(b.doc().unwrap().pictures.pixels(n).unwrap().0, [0xFFFF0000]);
    assert_eq!(b.tick(&mut h), Action::Redraw);
    assert_eq!(b.doc().unwrap().pictures.pixels(n).unwrap().0, [0xFF0000FF]);
    h.now = 1000;
    assert_eq!(b.tick(&mut h), Action::Nothing);
}

#[test]
fn its_window_and_pages_are_in_every_language() {
    let mut h = Fake::default();
    for l in 0..4 {
        lang::set(l);
        let mut b = Browser::new(1200, 720, 0x48b4dc);
        b.open(&mut h, "about:start", false);
        let text = b.doc().unwrap().dom.text_content(0);
        let place = ["EasyList and EasyPrivacy", "EasyList et EasyPrivacy", "EasyList y EasyPrivacy", "EasyList und EasyPrivacy"][l];
        assert!(text.contains(place), "{text}");
        assert_eq!(b.doc().unwrap().title, ["start", "accueil", "inicio", "Start"][l]);
        b.open(&mut h, "about:tabi", false);
        let d = b.doc().unwrap();
        assert_eq!(d.title, ["about tabi", "à propos de tabi", "acerca de tabi", "über tabi"][l]);
        assert!(d.dom.text_content(0).trim_end().ends_with(["none", "aucun", "ninguno", "keine"][l]), "{}", d.dom.text_content(0));
        // The switch's words fit in its halves, its label beside it.
        let sw = chrome::shield_switch();
        for w in [&lang::web::ON, &lang::web::OFF] {
            assert!(crate::paint::text_width(lang::pick(w), 1) + 8 <= sw.w / 2);
        }
        assert!(12 + crate::paint::text_width(lang::t!("block on this site"), 1) + 8 < sw.x);
        assert!(b.layout().shield.w >= 36 + crate::paint::text_width(&lang::text!("{} blocked", 99), 1));
    }
    lang::set(1);
    let sent = crate::http::request("GET", &Url::parse("https://a.test/").unwrap(), None, None);
    assert!(String::from_utf8(sent).unwrap().contains("\r\nAccept-Language: fr, en;q=0.8, *;q=0.5\r\nAccept-Encoding: identity\r\n"));
}
