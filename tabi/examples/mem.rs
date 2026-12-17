//! Peak memory of loading a page in tabi's engine (host only):
//!   cargo run --release --features std --example mem -- KIND SIZE
//! KIND: divs (plain <div class=a>xy</div>), vars (custom properties),
//! title (a huge title). SIZE in KiB.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use tabi::app::{Browser, FetchError, Host};
use tabi::url::Url;

struct Count;
static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let n = NOW.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(n, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        NOW.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static A: Count = Count;

struct H(Vec<u8>);
impl Host for H {
    fn fetch(&mut self, _: &Url, _: &[u8]) -> Result<Vec<u8>, FetchError> {
        let mut r = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n", self.0.len()).into_bytes();
        r.extend_from_slice(&self.0);
        Ok(r)
    }
    fn read(&mut self, _: &str) -> Option<Vec<u8>> { None }
    fn write(&mut self, _: &str, _: &[u8]) -> bool { true }
    fn exists(&mut self, _: &str) -> bool { false }
    fn list(&mut self, _: &str) -> Vec<String> { Vec::new() }
    fn log(&mut self, l: &str) { eprintln!("{l}"); }
    fn status(&mut self, _: &str) {}
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let kib: usize = a[2].parse().unwrap();
    let page = match a[1].as_str() {
        "divs" => "<div class=a>xy</div>".repeat(kib * 1024 / 21),
        "vars" => {
            let mut s = String::from("<style>:root{");
            for i in 0..2000 { s += &format!("--p{i}:1px;"); }
            s += "} div{--z:1}</style>";
            s + &"<div>x</div>".repeat(kib * 1024 / 12)
        }
        "title" => format!("<title>{}</title>", "x".repeat(kib * 1024)),
        f => String::from_utf8_lossy(&std::fs::read(f).unwrap()).into_owned(),
    };
    let mut h = H(page.into_bytes());
    let mut b = Browser::new(1200, 690, 0xe8331c);
    let base = NOW.load(Relaxed);
    PEAK.store(base, Relaxed);
    let t = std::time::Instant::now();
    b.go(&mut h, "https://m.test/");
    println!("{} {} KiB: peak {:.1} MiB over the start, {:.2} s", a[1], kib, (PEAK.load(Relaxed) - base) as f64 / 1048576.0, t.elapsed().as_secs_f64());
}
