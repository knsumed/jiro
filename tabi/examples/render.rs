//! Renders tabi's window on the host into a PPM, to look at it:
//!   cargo run --features std --example render -- OUT.ppm [ADDRESS] [FILE.html]
//! With FILE.html, ADDRESS (https) answers with that file.
use std::io::Write;
use tabi::app::{chrome, Browser, FetchError, Host};
use tabi::url::Url;

struct H(Option<(String, Vec<u8>)>);
impl Host for H {
    fn fetch(&mut self, url: &Url, _: &[u8]) -> Result<Vec<u8>, FetchError> {
        if let Some((u, b)) = &self.0 {
            if url.to_string().starts_with(u.as_str()) {
                let mut r = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n", b.len()).into_bytes();
                r.extend_from_slice(b);
                return Ok(r);
            }
        }
        // The live web, through curl (only on the host, to look at pages).
        let out = std::process::Command::new("curl")
            .args(["-s", "-i", "--raw", "--http1.1", "-A", tabi::http::USER_AGENT, "-H", "Accept-Encoding: identity", "-H", "Sec-GPC: 1", &url.to_string()])
            .output()
            .map_err(|_| FetchError { code: -2, text: "no curl".into() })?;
        eprintln!("fetched {} ({} bytes)", url, out.stdout.len());
        // curl shows proxy CONNECT replies first: keep the last header block.
        let mut b = out.stdout;
        loop {
            let Some(i) = b.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4) else { break };
            if !b[i..].starts_with(b"HTTP/") {
                break;
            }
            b.drain(..i);
        }
        Ok(b)
    }
    fn read(&mut self, p: &str) -> Option<Vec<u8>> {
        std::fs::read(format!("../root{}", p)).ok()
    }
    fn write(&mut self, _: &str, _: &[u8]) -> bool { true }
    fn exists(&mut self, _: &str) -> bool { false }
    fn list(&mut self, _: &str) -> Vec<String> { vec![] }
    fn log(&mut self, l: &str) { eprintln!("{}", l) }
    fn status(&mut self, _: &str) {}
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (w, h) = (1200, 690);
    let mut b = Browser::new(w, h, 0xe8331c);
    let page = a.get(3).filter(|f| f.as_str() != "-").map(|f| (a[2].clone(), std::fs::read(f).unwrap()));
    let mut host = H(page);
    if std::env::var("NOBLOCK").is_err() { b.load_state(&mut host); }
    let addr = a.get(2).cloned().unwrap_or_else(|| "about:start".into());
    b.go(&mut host, &addr);
    if a.get(4).map(|s| s.as_str()) == Some("shield") {
        let l = b.layout();
        b.click(&mut host, l.shield.x + 3, l.shield.y + 3);
    }
    if let Ok(s) = std::env::var("SCROLL") { b.wheel(s.parse::<i32>().unwrap() / 60); }
    let mut px = vec![0u32; (w * h) as usize];
    chrome::draw(&b, &mut px);
    let mut f = std::fs::File::create(&a[1]).unwrap();
    write!(f, "P6\n{} {}\n255\n", w, h).unwrap();
    let mut out = Vec::new();
    for p in px { out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]); }
    f.write_all(&out).unwrap();
}
