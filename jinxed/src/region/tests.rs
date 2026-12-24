use super::*;

fn at(year: u16, month: u8, day: u8, hour: u8, minute: u8) -> DateTime {
    DateTime { year, month, day, hour, minute, second: 7 }
}

fn zone(name: &str) -> usize {
    ZONES.iter().position(|z| z.0 == name).unwrap()
}

fn hm(t: DateTime) -> (u16, u8, u8, u8, u8) {
    (t.year, t.month, t.day, t.hour, t.minute)
}

#[test]
fn days_and_dates() {
    assert_eq!(days(1970, 1, 1), 0);
    assert_eq!(days(2000, 3, 1), 11017);
    for n in [-1000, 0, 59, 11016, 11017, 20000, 20819] {
        let (y, m, d) = date(n);
        assert_eq!(days(y, m, d), n);
    }
    assert_eq!(weekday(days(2026, 12, 16)), 3, "a Wednesday");
    assert_eq!(date(sunday(2026, 3, 0)), (2026, 3, 29));
    assert_eq!(date(sunday(2026, 10, 0)), (2026, 10, 25));
    assert_eq!(date(sunday(2026, 3, 2)), (2026, 3, 8));
    assert_eq!(date(sunday(2026, 11, 1)), (2026, 11, 1));
    assert_eq!(date(sunday(2026, 4, 1)), (2026, 4, 5));
}

#[test]
fn utc_stays() {
    assert_eq!(hm(local(0, at(2026, 12, 16, 14, 32))), (2026, 12, 16, 14, 32));
    assert_eq!(local(0, at(2026, 12, 16, 14, 32)).second, 7);
}

#[test]
fn paris_winter_and_summer() {
    let p = zone("Europe/Paris");
    assert_eq!(hm(local(p, at(2026, 12, 16, 14, 32))), (2026, 12, 16, 15, 32));
    assert_eq!(hm(local(p, at(2026, 7, 1, 12, 0))), (2026, 7, 1, 14, 0));
    // 2026-03-29 01:00 UTC: 02:00 becomes 03:00.
    assert_eq!(hm(local(p, at(2026, 3, 29, 0, 59))), (2026, 3, 29, 1, 59));
    assert_eq!(hm(local(p, at(2026, 3, 29, 1, 0))), (2026, 3, 29, 3, 0));
    // 2026-10-25 01:00 UTC: 03:00 becomes 02:00.
    assert_eq!(hm(local(p, at(2026, 10, 25, 0, 59))), (2026, 10, 25, 2, 59));
    assert_eq!(hm(local(p, at(2026, 10, 25, 1, 0))), (2026, 10, 25, 2, 0));
    // Across a new year.
    assert_eq!(hm(local(p, at(2026, 12, 31, 23, 30))), (2027, 1, 1, 0, 30));
}

#[test]
fn new_york() {
    let ny = zone("America/New_York");
    assert_eq!(hm(local(ny, at(2026, 1, 1, 3, 0))), (2025, 12, 31, 22, 0));
    // 2026-03-08 02:00 EST = 07:00 UTC.
    assert_eq!(hm(local(ny, at(2026, 3, 8, 6, 59))), (2026, 3, 8, 1, 59));
    assert_eq!(hm(local(ny, at(2026, 3, 8, 7, 0))), (2026, 3, 8, 3, 0));
    // 2026-11-01 02:00 EDT = 06:00 UTC.
    assert_eq!(hm(local(ny, at(2026, 11, 1, 5, 59))), (2026, 11, 1, 1, 59));
    assert_eq!(hm(local(ny, at(2026, 11, 1, 6, 0))), (2026, 11, 1, 1, 0));
}

#[test]
fn sydney_and_half_hours() {
    let s = zone("Australia/Sydney");
    assert_eq!(hm(local(s, at(2026, 1, 10, 0, 0))), (2026, 1, 10, 11, 0), "summer in January");
    assert_eq!(hm(local(s, at(2026, 7, 10, 0, 0))), (2026, 7, 10, 10, 0));
    let k = zone("Asia/Kolkata");
    assert_eq!(hm(local(k, at(2026, 7, 10, 20, 45))), (2026, 7, 11, 2, 15));
}

#[test]
fn the_file() {
    let r = Region { language: 1, keyboard: Layout::Fr, zone: zone("Europe/Paris") };
    let mut out = [0u8; FILE_MAX];
    let n = r.write(&mut out);
    assert_eq!(&out[..n], b"region 1\nlanguage french\nkeyboard fr\ntimezone Europe/Paris\n");
    assert_eq!(Region::parse(&out[..n]), r);
    for z in 0..ZONES.len() {
        let r = Region { language: 4, keyboard: Layout::De, zone: z };
        let n = r.write(&mut out);
        assert_eq!(Region::parse(&out[..n]), r);
    }
    assert_eq!(Region::parse(b""), Region::new());
    assert_eq!(Region::parse(b"keyboard fr\n"), Region::new(), "no first line");
    assert_eq!(Region::parse(b"region 1\nkeyboard dvorak\ntimezone Mars/Base\nlanguage klingon\n"), Region::new());
    assert_eq!(Region::parse(&[0xff; 300]), Region::new());
}

#[test]
fn a_file_cut_in_a_character_keeps_its_start() {
    let mut text = b"region 1\nkeyboard fr\ntimezone Europe/Paris\n".to_vec();
    text.extend_from_slice(&[0xe2, 0x80]);
    let r = Region::parse(&text);
    assert_eq!(r.zone_name(), "Europe/Paris");
    assert_eq!(r.keyboard, crate::keymap::Layout::Fr);
}
