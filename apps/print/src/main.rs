//! print: sends a text or a picture to a printer of the network, without a
//! driver: over IPP (RFC 8010 and 8011), in what the printer says it takes.
//!
//! - `print FILE`: to the printer chosen in the settings. A JPEG or a PDF goes
//!   as it is where the printer takes that, all else as PWG raster or URF.
//! - `run print --test`: the test page.
//! - `--tell` before either: what becomes of it is said by a notification
//!   (for the settings and the programs with Ctrl+P); `--once`: FILE was made
//!   for this, and is deleted.
//!
//! shortcut: plain `ipp://` alone; `ipps://` needs a way to trust the
//! certificate that a printer made for itself.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p print --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use jinxed::printers::{place, Place, Printer, Printers, PATH};
use jrt::sys;
use lang::{t, text};

mod ipp;
mod page;
mod raster;

use ipp::{Answer, Error, Net};
use page::Paper;
use raster::{Form, Kind};

#[cfg(not(test))]
jrt::entry!(main);

const FILE_MAX: u32 = 64 << 20;
const TEXT_MAX: usize = 4 << 20;
/// The longest document sent.
const SENT_MAX: usize = 100 << 20;
/// How long a job is watched.
const WATCH_MS: u64 = 30_000;

struct Conn(jrt::net::Conn);

impl Net for Conn {
    fn send(&mut self, b: &[u8]) -> Result<(), i64> {
        self.0.send(b)
    }
    fn receive(&mut self, b: &mut [u8]) -> Result<usize, i64> {
        self.0.receive(b)
    }
    fn now(&mut self) -> u64 {
        sys::time_ms()
    }
}

/// What a printer takes, by what it says.
#[derive(Debug, PartialEq)]
struct Takes {
    jpeg: bool,
    pdf: bool,
    raster: Option<Form>,
}

fn takes(a: &Answer) -> Takes {
    let has = |what: &str| a.words("document-format-supported", ipp::MIME).any(|f| f.eq_ignore_ascii_case(what));
    let (w, h) = ["media-default", "media-ready"].iter().flat_map(|n| a.words(n, ipp::KEYWORD).chain(a.words(n, ipp::NAME))).find_map(media).unwrap_or((21000, 29700));
    let form = |kind, colour, dpi: u32| {
        let dots = |n: u32| (n * dpi + 1270) / 2540;
        Form { kind, colour, dpi, w: dots(w), h: dots(h) }
    };
    let near = |all: &mut dyn Iterator<Item = u32>| all.filter(|d| (72..=1200).contains(d)).min_by_key(|d| d.abs_diff(300));
    let raster = if has("image/pwg-raster") {
        // Two numbers and "an inch" or "a centimetre".
        let mut dpi = a.all("pwg-raster-document-resolution-supported", ipp::RESOLUTION).filter(|v| v.len() == 9 && v[..4] == v[4..8] && v[8] == 3).map(|v| u32::from_be_bytes([v[0], v[1], v[2], v[3]]));
        let types = |what: &str| a.words("pwg-raster-document-type-supported", ipp::KEYWORD).any(|t| t == what);
        near(&mut dpi).filter(|_| types("srgb_8") || types("sgray_8")).map(|dpi| form(Kind::Pwg, types("srgb_8"), dpi))
    } else {
        None
    };
    let urf = || {
        let words = || a.words("urf-supported", ipp::KEYWORD).flat_map(|w| w.split(','));
        let mut dpi = words().filter_map(|w| w.strip_prefix("RS")).flat_map(|w| w.split('-')).filter_map(|n| n.parse().ok());
        near(&mut dpi).filter(|_| has("image/urf")).map(|dpi| form(Kind::Urf, words().any(|w| w == "SRGB24"), dpi))
    };
    Takes { jpeg: has("image/jpeg"), pdf: has("application/pdf"), raster: raster.or_else(urf) }
}

/// The size of a paper by its name (PWG 5101.1), in hundredths of a
/// millimetre: `iso_a4_210x297mm`, `na_letter_8.5x11in`.
fn media(name: &str) -> Option<(u32, u32)> {
    let size = name.rsplit('_').next()?;
    let (size, unit) = size.strip_suffix("mm").map(|s| (s, 100)).or_else(|| Some((size.strip_suffix("in")?, 2540)))?;
    let (w, h) = size.split_once('x')?;
    let number = |s: &str| {
        let (whole, part) = s.split_once('.').unwrap_or((s, ""));
        let part = &part.as_bytes()[..part.len().min(3)];
        let ones = whole.parse::<u32>().ok().filter(|n| *n < 1000)? * unit;
        part.iter().try_fold((ones, unit), |(sum, unit), d| d.is_ascii_digit().then(|| (sum + (d - b'0') as u32 * unit / 10, unit / 10))).map(|x| x.0)
    };
    // From a small photo to A3.
    let good = |n: &u32| (5000..=43200).contains(n);
    Some((number(w).filter(good)?, number(h).filter(good)?))
}

/// What is printed.
enum What<'a> {
    File(Vec<u8>),
    Test(&'a Printer),
}

/// The document for a printer that takes `t`: what kind it is, and it.
fn document(what: What, t: &Takes) -> Result<(&'static str, Vec<u8>), String> {
    let b = match &what {
        What::File(b) => &b[..],
        What::Test(_) => &[],
    };
    if t.jpeg && b.starts_with(&[0xFF, 0xD8]) {
        return Ok(("image/jpeg", b.to_vec()));
    }
    if b.starts_with(b"%PDF-") {
        return if t.pdf { Ok(("application/pdf", b.to_vec())) } else { Err(t!("this printer takes no PDF, and arcane cannot draw one").into()) };
    }
    let mut f = t.raster.ok_or_else(|| String::from(t!("this printer takes nothing that arcane can make")))?;
    // 600 dots an inch are drawn as 300.
    let double = if f.dpi > 400 { 2 } else { 1 };
    let paper = Paper { w: f.w.div_ceil(double) as i32, h: f.h.div_ceil(double) as i32, dpi: (f.dpi / double) as i32 };
    let double = double as usize;
    let one = |f: &mut Form, px: Vec<u32>| {
        f.colour &= px.iter().any(|c| raster::grey(*c) as u32 * 0x10101 != *c);
        let mut out = raster::start(f, 1);
        raster::page(f, 1, &px, double, &mut out);
        out
    };
    let out = match &what {
        What::Test(p) => {
            let lines = [String::from(t!("the test page")), p.name().into(), p.uri().into(), alloc::format!("{} dpi, {} x {}", f.dpi, f.w, f.h)];
            one(&mut f, page::test(&paper, &lines))
        }
        What::File(..) if jinxed::image::info_filling(b, 100, 100).is_ok() => one(&mut f, page::picture(b, &paper)?),
        What::File(..) => {
            if b.len() > TEXT_MAX || b.iter().any(|b| *b < 8) {
                return Err(t!("this is neither a text nor a picture").into());
            }
            let all = page::pages(&String::from_utf8_lossy(b), &paper);
            if all.len() > page::PAGES_MAX {
                return Err(text!("more than {} pages: print a part of it", page::PAGES_MAX));
            }
            f.colour = false;
            let n = all.len() as u32;
            let mut out = raster::start(&f, n);
            for lines in &all {
                raster::page(&f, n, &page::text(lines, &paper), double, &mut out);
                if out.len() > SENT_MAX {
                    return Err(t!("too much for one print").into());
                }
            }
            out
        }
    };
    Ok((if f.kind == Kind::Pwg { "image/pwg-raster" } else { "image/urf" }, out))
}

fn why(e: Error) -> String {
    match e {
        Error::Net(code) => jrt::net::error_text(code).into(),
        Error::Strange => t!("what answers there is no printer").into(),
        Error::Http(n) => text!("the printer says no (HTTP {})", n),
        Error::Refused(n) => text!("the printer says no ({:04x})", n),
    }
}

/// Asks the printer at `at` something, over a connection of its own.
fn ask(at: &Place, id: u32, request: &[u8], document: &[u8]) -> Result<Answer, Error> {
    let once = |request: &[u8]| {
        let mut c = Conn(jrt::net::connect(at.host, at.port, false).map_err(Error::Net)?);
        Answer::read(&ipp::post(&mut c, at, request, document)?, id)
    };
    match once(request) {
        // "Not this version": older printers know 1.1 only.
        Err(Error::Refused(0x0503)) => once(&[&[1, 1], &request[2..]].concat()),
        a => a,
    }
}

/// Prints it; what to say of it.
fn print(p: &Printer, name: &str, what: What) -> Result<String, String> {
    let at = place(p.uri()).ok_or_else(|| why(Error::Strange))?;
    let all: Vec<(u8, &str, &[u8])> = ["document-format-supported", "media-default", "media-ready", "pwg-raster-document-resolution-supported", "pwg-raster-document-type-supported", "urf-supported"]
        .iter()
        .enumerate()
        .map(|(i, a)| (ipp::KEYWORD, if i == 0 { "requested-attributes" } else { "" }, a.as_bytes()))
        .collect();
    let a = ask(&at, 1, &ipp::request(ipp::GET_PRINTER, 1, p.uri(), &all), &[]).map_err(why)?;
    let (kind, document) = document(what, &takes(&a))?;
    // The longest name IPP has is 255 bytes.
    let mut name = name;
    while name.len() > 255 {
        name = &name[..name.char_indices().next_back().map_or(0, |c| c.0)];
    }
    let job = ipp::request(ipp::PRINT_JOB, 2, p.uri(), &[(ipp::NAME, "requesting-user-name", b"arcane"), (ipp::NAME, "job-name", name.as_bytes()), (ipp::MIME, "document-format", kind.as_bytes())]);
    let a = ask(&at, 2, &job, &document).map_err(why)?;
    let Some(id) = a.number("job-id", ipp::INTEGER) else { return Err(why(Error::Strange)) };
    let until = sys::time_ms() + WATCH_MS;
    let mut state = a.number("job-state", ipp::ENUM);
    // Until it is held, stopped or over.
    while matches!(state, Some(3 | 5)) && sys::time_ms() < until {
        sys::sleep(1000);
        let watch = ipp::request(ipp::GET_JOB, 3, p.uri(), &[(ipp::INTEGER, "job-id", &id.to_be_bytes()), (ipp::NAME, "requesting-user-name", b"arcane"), (ipp::KEYWORD, "requested-attributes", b"job-state")]);
        // One that forgets its jobs is done with them.
        state = ask(&at, 3, &watch, &[]).ok().and_then(|a| a.number("job-state", ipp::ENUM));
    }
    match state {
        Some(6..=8) => Err(t!("the printer stopped: see what it shows").into()),
        Some(9) => Ok(text!("printed by {}", p.name())),
        _ => Ok(text!("sent to {}", p.name())),
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(args: &str) -> i64 {
    let mut args = args.trim();
    let mut flag = |f: &str| args.strip_prefix(f).map(|rest| args = rest.trim_start()).is_some();
    let (tell, once, test) = (flag("--tell"), flag("--once"), flag("--test"));
    if args.is_empty() && !test {
        jrt::println!("{}", t!("usage: print FILE"));
        return 1;
    }
    // A name in quotes, as in jsh.
    let args = ['"', '\''].iter().find_map(|q| args.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(args);
    let path = sys::full_path(args).unwrap_or_default();
    let name = if test { t!("the test page") } else { path.rsplit('/').next().unwrap_or("") };
    let mut list = Vec::new();
    sys::read_file(PATH, &mut list);
    let list = Printers::parse(&list);
    let done = match list.list().first() {
        None => Err(t!("no printer is chosen: settings, printers").into()),
        Some(p) if test => print(p, name, What::Test(p)),
        Some(p) => {
            let mut b = Vec::new();
            let there = sys::file_size(&path).is_some_and(|n| n <= FILE_MAX) && sys::read_file(&path, &mut b);
            if there { print(p, name, What::File(b)) } else { Err(t!("the file could not be read").into()) }
        }
    };
    if once {
        let _ = sys::delete(&path);
    }
    let (Ok(said) | Err(said)) = &done;
    jrt::println!("{}: {}", name, said);
    if tell {
        sys::notify(&alloc::format!("title\t{}\ntext\t{}", name, said));
    }
    done.is_err() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn papers_have_their_size_in_their_name() {
        assert_eq!(media("iso_a4_210x297mm"), Some((21000, 29700)));
        assert_eq!(media("na_letter_8.5x11in"), Some((21590, 27940)));
        assert_eq!(media("na_index-4x6_4x6in"), Some((10160, 15240)));
        for bad in ["", "a4", "x_x", "a_0x0mm", "a_9999999999x1mm", "a_-1x5in", "a_1x1mm", "a_é.éxéin", "a_210xmm"] {
            assert_eq!(media(bad), None, "{bad}");
        }
    }

    fn says(all: &[(u8, &str, &[u8])]) -> Takes {
        let mut b = ipp::request(0, 1, "", all);
        (b[2], b[3]) = (0, 0);
        takes(&Answer::read(&b, 1).unwrap())
    }

    #[test]
    fn a_printer_gets_what_it_takes() {
        let dpi = |n: u32| [n.to_be_bytes(), n.to_be_bytes()].concat().into_iter().chain([3]).collect::<Vec<u8>>();
        let pwg = says(&[
            (ipp::MIME, "document-format-supported", b"image/jpeg"),
            (ipp::MIME, "", b"image/pwg-raster"),
            (ipp::KEYWORD, "media-default", b"na_letter_8.5x11in"),
            (ipp::RESOLUTION, "pwg-raster-document-resolution-supported", &dpi(600)),
            (ipp::RESOLUTION, "", &dpi(0)),
            (ipp::RESOLUTION, "", b"xx"),
            (ipp::KEYWORD, "pwg-raster-document-type-supported", b"sgray_8"),
        ]);
        assert_eq!(pwg, Takes { jpeg: true, pdf: false, raster: Some(Form { kind: Kind::Pwg, colour: false, dpi: 600, w: 5100, h: 6600 }) });
        let urf = says(&[(ipp::MIME, "document-format-supported", b"image/urf"), (ipp::KEYWORD, "urf-supported", b"SRGB24,W8,RS300-600")]);
        assert_eq!(urf.raster, Some(Form { kind: Kind::Urf, colour: true, dpi: 300, w: 2480, h: 3508 }));
        assert_eq!(says(&[]), Takes { jpeg: false, pdf: false, raster: None });
        // A resolution that would fill the memory is none.
        let bad = says(&[(ipp::MIME, "document-format-supported", b"image/urf"), (ipp::KEYWORD, "urf-supported", b"W8,RS99999")]);
        assert_eq!(bad.raster, None);
        let (kind, b) = document(What::File(b"hello\n".to_vec()), &pwg).unwrap();
        assert!(kind == "image/pwg-raster" && b.starts_with(b"RaS2PwgRaster\0") && b.len() < 100_000);
        let (kind, b) = document(What::File(b"one\x0ctwo".to_vec()), &urf).unwrap();
        assert!(kind == "image/urf" && b.starts_with(b"UNIRAST\0\0\0\0\x02\x08\0"));
        let jpeg = [0xFF, 0xD8, 1, 2].to_vec();
        assert_eq!(document(What::File(jpeg.clone()), &pwg).unwrap(), ("image/jpeg", jpeg.clone()));
        for b in [b"%PDF-1.7".to_vec(), vec![0; 9], jpeg] {
            assert!(document(What::File(b), &urf).is_err());
        }
    }
}
