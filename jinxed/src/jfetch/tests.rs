use std::string::String;
use std::vec::Vec;

use super::*;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// The lines of the terminal in docs/mockups/jfetch.html, as text.
fn mockup() -> Vec<String> {
    let html = include_str!("../../../docs/mockups/jfetch.html");
    let term = &html[html.find("<div class=\"term\"").unwrap()..];
    let term = &term[term.find('>').unwrap() + 1..];
    let mut lines = Vec::new();
    for part in term.split("<div>").skip(1) {
        let Some(end) = part.find("</div>\n") else { break };
        let mut text = String::new();
        let mut in_tag = false;
        for c in part[..end].chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => text.push(c),
                _ => {}
            }
        }
        lines.push(text.replace("&gt;", ">").replace("&lt;", "<").replace("&amp;", "&"));
    }
    lines
}

/// The facts of the mockup.
fn facts() -> Facts<'static> {
    Facts {
        user: Some("pao"),
        uptime_ms: 12 * 60_000 + 7_000,
        screen: Some((1920, 1080)),
        accent: RED,
        cpu: "qemu virtual cpu @ 2.40 GHz",
        cpus: 1,
        memory_used: 42 * MIB,
        memory_total: 512 * MIB,
        disk_used: 3 * MIB + 100_000,
        disk_total: 32 * GIB,
        disk_in_memory: false,
    }
}

fn text(f: &Facts) -> String {
    let mut s = String::new();
    write(&mut s, f).unwrap();
    s
}

fn line<'a>(out: &'a str, key: &str) -> &'a str {
    let want = format!("{}: ", key);
    out.lines().find(|l| l.get(INFO_COL..).is_some_and(|i| i.starts_with(&want))).unwrap_or_else(|| {
        panic!("no {} line in\n{}", key, out);
    })
}

fn value<'a>(out: &'a str, key: &str) -> &'a str {
    &line(out, key)[INFO_COL + key.len() + 2..]
}

#[test]
fn the_logo_is_the_mockups() {
    let m = mockup();
    assert_eq!(m[0], "jsh> jfetch");
    for (i, logo) in LOGO.iter().enumerate() {
        let row = &m[2 + i];
        let art = &row[..INFO_COL.min(row.len())];
        assert_eq!(*logo, art.trim_end(), "logo line {}", i);
        assert!(logo.len() < INFO_COL - 2, "a gap after logo line {}", i);
    }
}

#[test]
fn the_text_is_the_mockups() {
    let m = mockup();
    let out = text(&facts());
    let lines: Vec<&str> = out.split('\n').collect();
    assert_eq!(lines[0], "", "a blank line first");
    for (i, l) in lines[1..=LOGO.len()].iter().enumerate() {
        assert_eq!(*l, m[2 + i].trim_end(), "line {}", i);
    }
    assert_eq!(&lines[LOGO.len() + 1..], ["", ""], "a blank line at the end");
}

#[test]
fn every_line_fits_80_columns() {
    let long = "x".repeat(300);
    let mut f = facts();
    f.user = Some("abcdefghijklmnop");
    f.cpu = &long;
    f.uptime_ms = u64::MAX;
    f.memory_used = u64::MAX;
    f.memory_total = u64::MAX;
    f.disk_used = u64::MAX;
    f.disk_total = u64::MAX;
    f.disk_in_memory = true;
    f.screen = Some((u32::MAX, u32::MAX));
    f.accent = 0xFFFF_FFFF;
    let mut painted = Recorder::default();
    write_painted(&mut painted, &f).unwrap();
    for out in [text(&f), text(&facts()), painted.text] {
        for l in out.lines() {
            assert!(l.chars().count() <= WIDTH, "{} columns: {:?}", l.len(), l);
            assert!(l.is_ascii());
        }
        assert!(out.lines().count() + 1 < crate::screen::HEIGHT, "fits with the prompt");
    }
}

#[test]
fn long_values_are_cut() {
    let long = format!("AMD Ryzen 9 7950X 16-Core Processor {}", "y".repeat(60));
    let mut f = facts();
    f.cpu = &long;
    let out = text(&f);
    let cpu = line(&out, "cpu");
    assert_eq!(cpu.len(), WIDTH);
    assert!(value(&out, "cpu").starts_with("AMD Ryzen 9 7950X"));
}

#[test]
fn with_a_name() {
    let out = text(&facts());
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(&lines[1][INFO_COL..], "pao@arcane");
    assert_eq!(&lines[2][INFO_COL..], "----------");
}

#[test]
fn without_a_name() {
    let mut f = facts();
    f.user = None;
    let out = text(&f);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(&lines[1][INFO_COL..], "arcane");
    assert_eq!(&lines[2][INFO_COL..], "------");
    assert!(!lines[1].contains('@'));
}

#[test]
fn uptime() {
    let up = |ms| format!("{}", Uptime(ms));
    assert_eq!(up(0), "0 s");
    assert_eq!(up(45_999), "45 s");
    assert_eq!(up(60_000), "1 min");
    assert_eq!(up(12 * 60_000 + 59_000), "12 min");
    assert_eq!(up(3 * 3_600_000), "3 h");
    assert_eq!(up(3 * 3_600_000 + 5 * 60_000 + 30_000), "3 h 5 min");
    let mut f = facts();
    f.uptime_ms = 45_000;
    assert_eq!(value(&text(&f), "uptime"), "45 s");
    f.uptime_ms = (3 * 60 + 5) * 60_000;
    assert_eq!(value(&text(&f), "uptime"), "3 h 5 min");
}

#[test]
fn sizes() {
    let s = |b| format!("{}", Size(b));
    assert_eq!(s(0), "0 KiB");
    assert_eq!(s(1), "1 KiB");
    assert_eq!(s(640 * 1024), "640 KiB");
    assert_eq!(s(42 * MIB + 5), "42 MiB");
    assert_eq!(s(32 * GIB), "32 GiB");
    assert_eq!(s(GIB + GIB / 2), "1.5 GiB");
    assert_eq!(s(12 * GIB + GIB / 2), "12 GiB");
}

#[test]
fn memory_and_disk() {
    let mut f = facts();
    let out = text(&f);
    assert_eq!(value(&out, "memory"), "42 MiB / 512 MiB");
    assert_eq!(value(&out, "disk"), "3 MiB / 32 GiB (jfs)");
    f.disk_in_memory = true;
    f.disk_used = 200 * 1024;
    f.disk_total = 32 * MIB;
    assert_eq!(value(&text(&f), "disk"), "200 KiB / 32 MiB (jfs in RAM)");
}

#[test]
fn the_accent_is_shown() {
    let mut f = facts();
    assert_eq!(value(&text(&f), "theme"), "dark / red");
    f.accent = 0x3a7bd5;
    assert_eq!(value(&text(&f), "theme"), "dark / #3a7bd5");
    f.accent = 0x00000f;
    assert_eq!(value(&text(&f), "theme"), "dark / #00000f");
}

#[test]
fn text_mode() {
    let mut f = facts();
    f.screen = None;
    let out = text(&f);
    assert_eq!(value(&out, "resolution"), "text 80x25");
    assert_eq!(value(&out, "de"), "none");
    assert_eq!(value(&out, "font"), "vga 8x16");
    let out = text(&facts());
    assert_eq!(value(&out, "resolution"), "1920x1080");
    assert_eq!(value(&out, "de"), "arcane desktop");
    assert_eq!(value(&out, "font"), "dejavu sans mono 13");
}

#[test]
fn no_cpu_name() {
    let mut f = facts();
    f.cpu = "";
    assert_eq!(value(&text(&f), "cpu"), "unknown");
    (f.cpu, f.cpus) = ("Some CPU", 4);
    assert_eq!(value(&text(&f), "cpu"), "4 x Some CPU");
}

/// Keeps the text and, for each character, the style it was written in.
#[derive(Default)]
struct Recorder {
    text: String,
    styles: Vec<Style>,
    now: Option<Style>,
}

impl Write for Recorder {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.text.push_str(s);
        for _ in s.chars() {
            self.styles.push(self.now.unwrap_or(Style::Text));
        }
        Ok(())
    }
}

impl Paint for Recorder {
    fn paint(&mut self, s: Style) {
        self.now = Some(s);
    }
}

#[test]
fn colour() {
    let mut r = Recorder::default();
    write_painted(&mut r, &facts()).unwrap();
    assert_eq!(r.now, Some(Style::Text), "ends in plain text");
    let chars: Vec<char> = r.text.chars().collect();
    let style_of = |needle: &str| {
        let at = r.text.find(needle).unwrap();
        r.styles[r.text[..at].chars().count()]
    };
    assert_eq!(style_of("####"), Style::Logo);
    assert_eq!(style_of("pao"), Style::Key);
    assert_eq!(style_of("@"), Style::Bright);
    assert_eq!(style_of("---"), Style::Dim);
    assert_eq!(style_of("kernel"), Style::Key);
    assert_eq!(style_of(": jinxed"), Style::Dim);
    assert_eq!(style_of("jinxed 0.1"), Style::Text);
    // The colour blocks: three spaces each, in order, after the logo.
    let blocks: Vec<u8> = r
        .styles
        .iter()
        .filter_map(|s| if let Style::Swatch(i) = s { Some(*i) } else { None })
        .collect();
    assert_eq!(blocks.len(), 3 * SWATCHES.len());
    assert!(blocks.chunks(3).enumerate().all(|(i, c)| c.iter().all(|&b| b as usize == i)));
    let first = r.styles.iter().position(|s| matches!(s, Style::Swatch(_))).unwrap();
    assert!(chars[first..first + 24].iter().all(|&c| c == ' '));
    // Without the blocks, the text is the plain one.
    let lines: Vec<&str> = r.text.lines().collect();
    assert_eq!(lines[LOGO.len() + 1].trim(), "");
    let mut without: Vec<&str> = lines.clone();
    without.remove(LOGO.len() + 1);
    assert_eq!(without.join("\n") + "\n", text(&facts()));
}

fn leaves(s: &[u8]) -> [[u32; 4]; 3] {
    let mut b = [0u8; 48];
    b[..s.len()].copy_from_slice(s);
    let mut l = [[0u32; 4]; 3];
    for (i, w) in b.chunks(4).enumerate() {
        l[i / 4][i % 4] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
    }
    l
}

#[test]
fn cpu_brand() {
    let mut out = [0u8; 48];
    assert_eq!(brand(&leaves(b"QEMU Virtual CPU version 2.5+"), &mut out), "QEMU Virtual CPU version 2.5+");
    let intel = b"       Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz";
    assert_eq!(brand(&leaves(intel), &mut out), "Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz");
    assert_eq!(brand(&leaves(b"AMD  Ryzen\x01 5  \xff"), &mut out), "AMD Ryzen 5");
    assert_eq!(brand(&leaves(b"a\0b"), &mut out), "a");
    assert_eq!(brand(&[[0; 4]; 3], &mut out), "");
    assert_eq!(brand(&leaves(&[b'z'; 48]), &mut out).len(), 48);
}

#[test]
fn local_keeps_only_a_valid_name() {
    let l = Local::new(Some("pao"), 1, 2, false);
    assert_eq!(l.name(), Some("pao"));
    assert_eq!((l.disk_used, l.disk_total, l.disk_in_memory), (1, 2, false));
    assert_eq!(Local::new(None, 0, 0, true).name(), None);
    assert_eq!(Local::new(Some("Not a name!"), 0, 0, true).name(), None);
    assert_eq!(Local::new(Some(&"a".repeat(17)), 0, 0, true).name(), None);
}
