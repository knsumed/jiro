//! Where the user is: language, keyboard layout and time zone, kept in
//! `/arcane/system/region.txt`:
//!
//! ```text
//! region 1
//! language english
//! keyboard fr
//! timezone Europe/Paris
//! ```
//!
//! arcane speaks English for now: the other languages are kept for when it
//! speaks them. The CMOS clock is taken as UTC, and the time zone gives the
//! time shown, summer time included.

use crate::clock::DateTime;
use crate::keymap::{self, Layout};

#[cfg(test)]
mod tests;

pub const PATH: &str = "/arcane/system/region.txt";
pub const FILE_MAX: usize = 128;

/// Languages: the name in the file, what the installer shows, and whether
/// arcane speaks it yet.
pub const LANGUAGES: [(&str, &str, bool); 5] = [
    ("english", "English", true),
    ("french", "French", false),
    ("spanish", "Spanish", false),
    ("german", "German", false),
    ("japanese", "Japanese", false),
];

/// When summer time starts and ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Summer {
    None,
    /// Last Sunday of March to last Sunday of October, 01:00 UTC.
    Europe,
    /// Second Sunday of March to first Sunday of November, 02:00 local.
    America,
    /// First Sunday of October to first Sunday of April, 02:00 standard.
    Australia,
}

/// Time zones: name, minutes from UTC (standard time), summer time.
pub const ZONES: [(&str, i32, Summer); 16] = [
    ("UTC", 0, Summer::None),
    ("Europe/London", 0, Summer::Europe),
    ("Europe/Paris", 60, Summer::Europe),
    ("Europe/Berlin", 60, Summer::Europe),
    ("Europe/Madrid", 60, Summer::Europe),
    ("Europe/Athens", 120, Summer::Europe),
    ("Europe/Moscow", 180, Summer::None),
    ("Africa/Lagos", 60, Summer::None),
    ("America/New_York", -300, Summer::America),
    ("America/Chicago", -360, Summer::America),
    ("America/Denver", -420, Summer::America),
    ("America/Los_Angeles", -480, Summer::America),
    ("America/Sao_Paulo", -180, Summer::None),
    ("Asia/Kolkata", 330, Summer::None),
    ("Asia/Tokyo", 540, Summer::None),
    ("Australia/Sydney", 600, Summer::Australia),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// Indices into `LANGUAGES` and `ZONES`.
    pub language: usize,
    pub keyboard: Layout,
    pub zone: usize,
}

impl Default for Region {
    fn default() -> Self {
        Self::new()
    }
}

impl Region {
    pub const fn new() -> Region {
        Region { language: 0, keyboard: Layout::Us, zone: 0 }
    }

    pub fn language_name(&self) -> &'static str {
        LANGUAGES[self.language.min(LANGUAGES.len() - 1)].1
    }

    pub fn zone_name(&self) -> &'static str {
        ZONES[self.zone.min(ZONES.len() - 1)].0
    }

    /// Reads the file; lines it does not know keep the defaults.
    pub fn parse(text: &[u8]) -> Region {
        let mut r = Region::new();
        let text = &text[..text.len().min(FILE_MAX)];
        // A file cut in the middle of a character keeps what comes before.
        let text = match core::str::from_utf8(text) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
        };
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some("region 1") {
            return r;
        }
        for line in lines {
            let mut words = line.split_ascii_whitespace();
            let (Some(key), Some(value)) = (words.next(), words.next()) else { continue };
            match key {
                "language" => {
                    if let Some(i) = LANGUAGES.iter().position(|l| l.0 == value) {
                        r.language = i;
                    }
                }
                "keyboard" => {
                    if let Some(l) = keymap::named(value) {
                        r.keyboard = l;
                    }
                }
                "timezone" => {
                    if let Some(i) = ZONES.iter().position(|z| z.0 == value) {
                        r.zone = i;
                    }
                }
                _ => {}
            }
        }
        r
    }

    /// The file's text; returns its length.
    pub fn write(&self, out: &mut [u8; FILE_MAX]) -> usize {
        let mut n = 0;
        for s in [
            "region 1\nlanguage ",
            LANGUAGES[self.language.min(LANGUAGES.len() - 1)].0,
            "\nkeyboard ",
            keymap::name(self.keyboard),
            "\ntimezone ",
            self.zone_name(),
            "\n",
        ] {
            let b = s.as_bytes();
            let k = b.len().min(FILE_MAX - n);
            out[n..n + k].copy_from_slice(&b[..k]);
            n += k;
        }
        n
    }

    /// `utc` in this region's time zone.
    pub fn local(&self, utc: DateTime) -> DateTime {
        local(self.zone.min(ZONES.len() - 1), utc)
    }
}

/// Days since 1970-01-01 (proleptic Gregorian).
pub(crate) fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The date `n` days after 1970-01-01.
pub(crate) fn date(n: i64) -> (i64, i64, i64) {
    let z = n + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// 0 = Sunday.
fn weekday(n: i64) -> i64 {
    (n + 4).rem_euclid(7)
}

/// The day (since 1970) of the `k`th Sunday of month `m` (k = 1..; 0 for
/// the last one).
fn sunday(y: i64, m: i64, k: i64) -> i64 {
    if k == 0 {
        let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
        let last = days(ny, nm, 1) - 1;
        return last - weekday(last);
    }
    let first = days(y, m, 1);
    first + (7 - weekday(first)) % 7 + 7 * (k - 1)
}

/// Minutes since 1970 of a UTC date and time.
fn minutes(t: &DateTime) -> i64 {
    days(t.year as i64, t.month as i64, t.day as i64) * 1440 + t.hour as i64 * 60 + t.minute as i64
}

/// Whether summer time is on at `at` (UTC minutes since 1970) in a zone
/// `offset` minutes from UTC.
fn summer(rule: Summer, offset: i64, at: i64, year: i64) -> bool {
    match rule {
        Summer::None => false,
        Summer::Europe => {
            let start = sunday(year, 3, 0) * 1440 + 60;
            let end = sunday(year, 10, 0) * 1440 + 60;
            (start..end).contains(&at)
        }
        Summer::America => {
            let start = sunday(year, 3, 2) * 1440 + 120 - offset;
            let end = sunday(year, 11, 1) * 1440 + 120 - (offset + 60);
            (start..end).contains(&at)
        }
        Summer::Australia => {
            // Southern summer: on from October, off from April.
            let off = sunday(year, 4, 1) * 1440 + 180 - (offset + 60);
            let on = sunday(year, 10, 1) * 1440 + 120 - offset;
            !(off..on).contains(&at)
        }
    }
}

/// `utc` in time zone `zone`.
pub fn local(zone: usize, utc: DateTime) -> DateTime {
    let (_, offset, rule) = ZONES[zone.min(ZONES.len() - 1)];
    let offset = offset as i64;
    let at = minutes(&utc);
    let shift = offset + if summer(rule, offset, at, utc.year as i64) { 60 } else { 0 };
    let t = at + shift;
    let (y, m, d) = date(t.div_euclid(1440));
    let rest = t.rem_euclid(1440);
    DateTime {
        year: y.clamp(0, 9999) as u16,
        month: m as u8,
        day: d as u8,
        hour: (rest / 60) as u8,
        minute: (rest % 60) as u8,
        second: utc.second,
    }
}

static ZONE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The time zone of the clock everyone sees.
pub fn zone() -> usize {
    ZONE.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn set_zone(z: usize) {
    ZONE.store(z.min(ZONES.len() - 1), core::sync::atomic::Ordering::Relaxed);
}

static LANGUAGE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Makes `r` the region jinxed uses: its language, keyboard and time zone.
pub fn apply(r: &Region) {
    LANGUAGE.store(r.language.min(LANGUAGES.len() - 1), core::sync::atomic::Ordering::Relaxed);
    keymap::set_current(r.keyboard);
    set_zone(r.zone);
}

/// The region in use now (as `apply` last set it).
pub fn current() -> Region {
    let mut r = Region::new();
    r.language = LANGUAGE.load(core::sync::atomic::Ordering::Relaxed);
    r.keyboard = keymap::current();
    r.zone = zone();
    r
}
