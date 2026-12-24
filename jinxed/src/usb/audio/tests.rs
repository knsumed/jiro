use super::*;
use std::vec::Vec;

/// A configuration made of these descriptors, its length put in.
fn config(parts: &[&[u8]]) -> Vec<u8> {
    let mut v: Vec<u8> = [9, 2, 0, 0, 3, 1, 0, 0x80, 50].into();
    for p in parts {
        v.extend_from_slice(p);
    }
    let n = v.len() as u16;
    v[2..4].copy_from_slice(&n.to_le_bytes());
    v
}

/// QEMU's `usb-audio`: class 1, stereo, 48 kHz, 16 bits, a packet just long
/// enough.
fn plain() -> Vec<u8> {
    config(&[
        &[9, 4, 0, 0, 0, 1, 1, 4, 5],
        &[9, 0x24, 1, 0, 1, 43, 0, 1, 1],
        &[12, 0x24, 2, 1, 1, 1, 0, 2, 3, 0, 0, 0],
        &[13, 0x24, 6, 2, 1, 2, 1, 0, 2, 0, 2, 0, 0],
        &[9, 0x24, 3, 3, 1, 3, 0, 2, 0],
        &[9, 4, 1, 0, 0, 1, 2, 0, 0],
        &[9, 4, 1, 1, 1, 1, 2, 0, 0],
        &[7, 0x24, 1, 1, 0, 1, 0],
        &[11, 0x24, 2, 1, 2, 2, 16, 1, 0x80, 0xBB, 0],
        &[9, 5, 1, 0xD, 192, 0, 1, 0, 0],
        &[7, 0x25, 1, 0, 0, 0, 0],
    ])
}

/// A class 1 headset: 44.1 and 48 kHz with its own clock and feedback, a
/// 24-bit setting too, and a mono microphone of 16 kHz behind a selector.
fn headset() -> Vec<u8> {
    config(&[
        &[9, 4, 0, 0, 1, 3, 0, 0, 0],
        &[9, 4, 1, 0, 0, 1, 1, 0, 0],
        &[10, 0x24, 1, 0, 1, 0, 0, 2, 2, 3],
        &[12, 0x24, 2, 1, 1, 1, 0, 2, 3, 0, 0, 0],
        &[10, 0x24, 6, 2, 1, 1, 3, 0, 0, 0],
        &[9, 0x24, 3, 3, 2, 4, 0, 2, 0],
        &[12, 0x24, 2, 4, 1, 2, 0, 1, 0, 0, 0, 0],
        &[9, 0x24, 6, 5, 4, 1, 1, 2, 0],
        &[7, 0x24, 5, 6, 1, 5, 0],
        &[9, 0x24, 3, 7, 1, 1, 0, 6, 0],
        &[9, 4, 2, 0, 0, 1, 2, 0, 0],
        &[9, 4, 2, 1, 2, 1, 2, 0, 0],
        &[7, 0x24, 1, 1, 1, 1, 0],
        &[14, 0x24, 2, 1, 2, 3, 24, 2, 0x44, 0xAC, 0, 0x80, 0xBB, 0],
        &[9, 5, 2, 5, 0x26, 1, 1, 0, 0x83],
        &[7, 0x25, 1, 1, 0, 0, 0],
        &[9, 5, 0x83, 1, 3, 0, 1, 5, 0],
        &[9, 4, 2, 2, 2, 1, 2, 0, 0],
        &[7, 0x24, 1, 1, 1, 1, 0],
        &[14, 0x24, 2, 1, 2, 2, 16, 2, 0x44, 0xAC, 0, 0x80, 0xBB, 0],
        &[9, 5, 2, 5, 0xC8, 0, 1, 0, 0x83],
        &[7, 0x25, 1, 1, 0, 0, 0],
        &[9, 5, 0x83, 1, 3, 0, 1, 5, 0],
        &[9, 4, 3, 0, 0, 1, 2, 0, 0],
        &[9, 4, 3, 1, 1, 1, 2, 0, 0],
        &[7, 0x24, 1, 7, 1, 1, 0],
        &[11, 0x24, 2, 1, 1, 2, 16, 1, 0x80, 0x3E, 0],
        &[9, 5, 0x84, 5, 34, 0, 1, 0, 0],
        &[7, 0x25, 1, 0, 0, 0, 0],
    ])
}

/// A class 2 device: a clock behind a selector and a multiplier, a feature
/// unit with a volume of each side, feedback by its usage.
fn two() -> Vec<u8> {
    config(&[
        &[8, 11, 0, 3, 1, 0, 0x20, 0],
        &[9, 4, 0, 0, 0, 1, 1, 0x20, 0],
        &[9, 0x24, 1, 0, 2, 1, 0, 0, 0],
        &[8, 0x24, 10, 40, 1, 7, 0, 0],
        &[8, 0x24, 11, 41, 1, 40, 3, 0],
        &[7, 0x24, 12, 42, 41, 0, 0],
        &[17, 0x24, 2, 1, 1, 1, 0, 42, 2, 3, 0, 0, 0, 0, 0, 0, 0],
        &[18, 0x24, 6, 2, 1, 3, 0, 0, 0, 0xC, 0, 0, 0, 0xC, 0, 0, 0, 0],
        &[12, 0x24, 3, 3, 1, 3, 0, 2, 40, 0, 0, 0],
        &[17, 0x24, 2, 4, 1, 2, 0, 40, 2, 3, 0, 0, 0, 0, 0, 0, 0],
        &[12, 0x24, 3, 5, 1, 1, 0, 4, 40, 0, 0, 0],
        &[9, 4, 1, 0, 0, 1, 2, 0x20, 0],
        &[9, 4, 1, 1, 2, 1, 2, 0x20, 0],
        &[16, 0x24, 1, 1, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0, 0, 0],
        &[6, 0x24, 2, 1, 4, 32],
        &[7, 5, 1, 5, 0x40, 0, 1],
        &[8, 0x25, 1, 0, 0, 0, 0, 0],
        &[7, 5, 0x81, 0x11, 4, 0, 4],
        &[9, 4, 2, 0, 0, 1, 2, 0x20, 0],
        &[9, 4, 2, 1, 1, 1, 2, 0x20, 0],
        &[16, 0x24, 1, 5, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0, 0, 0],
        &[6, 0x24, 2, 1, 3, 24],
        &[7, 5, 0x82, 5, 0x2C, 1, 4],
        &[8, 0x25, 1, 0, 0, 0, 0, 0],
    ])
}

#[test]
fn what_qemu_plugs_in() {
    let f = find(&plain(), false).unwrap();
    assert_eq!((f.config, f.control, f.two, f.input), (1, 0, false, None));
    let o = f.output.unwrap();
    assert_eq!((o.interface, o.setting, o.channels, o.bytes, o.rate), (1, 1, 2, 2, 48_000));
    assert_eq!(o.endpoint, Endpoint { number: 1, mps: 192, every: 0 });
    assert_eq!((o.feedback, o.tell_rate, o.clock), (None, false, None));
    assert_eq!(o.unit, Some(Unit { id: 2, volume: 0b110, mute: 1 }));
    assert_eq!(o.room(48_000, false, 1), Some(192), "no room for one more");
    assert_eq!(o.room(96_000, false, 0), None);
}

#[test]
fn a_headset_with_feedback_and_a_microphone() {
    let f = find(&headset(), false).unwrap();
    let o = f.output.unwrap();
    assert_eq!((f.control, o.interface, o.setting, o.channels, o.bytes, o.rate), (1, 2, 2, 2, 2, 48_000), "16 bits are enough");
    assert_eq!(o.endpoint, Endpoint { number: 2, mps: 200, every: 0 });
    assert_eq!(o.feedback, Some(Endpoint { number: 3, mps: 3, every: 5 }), "as rarely as it refreshes");
    assert!(o.tell_rate);
    assert_eq!(o.unit, Some(Unit { id: 2, volume: 1, mute: 1 }));
    assert_eq!(o.room(o.rate, false, 1), Some(196));
    let i = f.input.unwrap();
    assert_eq!((i.interface, i.setting, i.endpoint.number, i.channels, i.rate, i.tell_rate), (3, 1, 4, 1, 16_000, false));
    assert_eq!(i.unit, Some(Unit { id: 5, volume: 2, mute: 1 }), "through the selector");
}

#[test]
fn a_class_2_device_and_its_clock() {
    let f = find(&two(), true).unwrap();
    assert!(f.two && f.control == 0);
    let o = f.output.unwrap();
    assert_eq!((o.interface, o.bytes, o.channels), (1, 4, 2));
    assert_eq!(o.endpoint, Endpoint { number: 1, mps: 64, every: 0 });
    assert_eq!(o.feedback, Some(Endpoint { number: 1, mps: 4, every: 3 }));
    assert_eq!(o.clock, Some(Clock { source: 40, selector: Some((41, 1)) }));
    assert_eq!(o.unit, Some(Unit { id: 2, volume: 0b110, mute: 1 }));
    let i = f.input.unwrap();
    assert_eq!((i.interface, i.endpoint.number, i.bytes, i.endpoint.every), (2, 2, 3, 3));
    assert_eq!((i.clock, i.unit), (Some(Clock { source: 40, selector: None }), None));

    let range = |all: &[(u32, u32, u32)]| {
        let mut v = (all.len() as u16).to_le_bytes().to_vec();
        for r in all {
            for n in [r.0, r.1, r.2] {
                v.extend_from_slice(&n.to_le_bytes());
            }
        }
        rate_two(&v)
    };
    assert_eq!(range(&[(44_100, 44_100, 0), (48_000, 48_000, 0), (96_000, 96_000, 0)]), Some(48_000));
    assert_eq!(range(&[(44_100, 44_100, 0), (96_000, 96_000, 0)]), Some(44_100));
    assert_eq!(range(&[(8_000, 96_000, 1)]), Some(48_000));
    assert_eq!(range(&[(8_000, 96_000, 100)]), Some(48_000));
    assert_eq!(range(&[(11_025, 44_100, 11_025)]), Some(44_100));
    assert_eq!(range(&[(16_000, 16_000, 0)]), Some(16_000));
    assert_eq!(range(&[]), None);
    assert_eq!(rate_two(&[9, 0, 1, 2, 3]), None, "cut short");
    assert_eq!(rate_two(&[]), None);
}

#[test]
fn nothing_for_what_is_not_a_sound_card() {
    assert_eq!(find(&[], false), None);
    assert_eq!(find(&config(&[&[9, 4, 0, 0, 1, 3, 1, 1, 0], &[7, 5, 0x81, 3, 8, 0, 10]]), false), None);
    // Its only setting has more in a packet than fits, or is not PCM.
    let mut small = plain();
    let at = small.windows(3).position(|w| w == [9, 5, 1]).unwrap();
    small[at + 4] = 100;
    assert_eq!(find(&small, false), None);
    let mut other = plain();
    let at = other.windows(3).position(|w| w == [7, 0x24, 1]).unwrap();
    other[at + 5] = 2;
    assert_eq!(find(&other, false), None);
}

/// A small generator, the same each time.
fn random(seed: &mut u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed
}

#[test]
fn descriptors_that_say_anything() {
    let mut seed = 7;
    for base in [plain(), headset(), two()] {
        for n in 0..base.len() {
            let _ = find(&base[..n], true);
        }
        for _ in 0..30_000 {
            let mut d = base.clone();
            for _ in 0..1 + random(&mut seed) % 6 {
                let at = random(&mut seed) as usize % d.len();
                d[at] = random(&mut seed) as u8;
            }
            for high in [false, true] {
                let Some(f) = find(&d, high) else { continue };
                for s in f.output.iter().chain(&f.input) {
                    assert!(s.endpoint.number != 0 && s.frame() >= 2 && s.endpoint.mps <= PACKET_MAX);
                    let rate = if f.two { RATE } else { s.rate };
                    let room = s.room(rate, high, 1).unwrap();
                    let mut p = Pace::new(rate, s.endpoint.every, high);
                    for _ in 0..50 {
                        p.heard(&random(&mut seed).to_le_bytes()[..(random(&mut seed) % 5) as usize], s.endpoint.every);
                        assert!(p.next() * s.frame() <= room + 2 * s.frame());
                    }
                }
            }
        }
    }
    // Every entity hears every other one, and itself.
    let mut parts: Vec<Vec<u8>> = vec![vec![9, 4, 0, 0, 0, 1, 1, 0, 0]];
    for id in 1..60u8 {
        let mut u = vec![0, 0x24, 5, id, 59];
        u.extend(1..60u8);
        u.push(0);
        u[0] = u.len() as u8;
        parts.push(u);
    }
    parts.push(vec![9, 0x24, 3, 100, 1, 3, 0, 1, 0]);
    let stream = plain();
    parts.push(stream[9 + 9 + 9 + 12 + 13 + 9..].to_vec());
    let parts: Vec<&[u8]> = parts.iter().map(|p| &p[..]).collect();
    assert_eq!(find(&config(&parts), false).unwrap().output.unwrap().unit, None);
}

#[test]
fn packets_keep_the_rate() {
    let count = |p: &mut Pace, n: usize| (0..n).map(|_| p.next()).sum::<u32>();
    let mut p = Pace::new(48_000, 0, false);
    assert!((0..100).all(|_| p.next() == 48));
    let mut p = Pace::new(44_100, 0, false);
    let first: Vec<u32> = (0..11).map(|_| p.next()).collect();
    assert_eq!((first.iter().min(), first.iter().max()), (Some(&44), Some(&45)));
    assert!((440_990..=441_000).contains(&(count(&mut p, 9_989) + first.iter().sum::<u32>())));
    let mut p = Pace::new(48_000, 0, true);
    assert!((0..100).all(|_| p.next() == 6), "125 us");
    assert_eq!(Pace::new(48_000, 3, true).next(), 48);

    // 48.1 frames a ms, in 10.14; then the same in 16.16 for 125 us.
    let mut p = Pace::new(48_000, 0, false);
    p.heard(&((48.1 * 16384.0) as u32).to_le_bytes()[..3], 0);
    assert_eq!(count(&mut p, 1000), 48_099);
    let mut p = Pace::new(48_000, 3, true);
    p.heard(&((48.1 / 8.0 * 65536.0) as u32).to_le_bytes(), 3);
    assert!((48_098..=48_100).contains(&count(&mut p, 1000)));
    // The point somewhere else; nonsense; a device that stopped.
    let mut p = Pace::new(48_000, 0, false);
    p.heard(&((47.5 * 65536.0) as u32).to_le_bytes()[..3], 0);
    assert_eq!(count(&mut p, 1000), 47_500);
    p.heard(&[0; 3], 0);
    p.heard(&(60u32 << 16).to_le_bytes(), 0);
    p.heard(&[1], 0);
    assert_eq!(count(&mut p, 1000), 47_500);
}

#[test]
fn another_rate_is_the_same_sound() {
    for (from, to) in [(48_000, 44_100), (16_000, 48_000), (48_000, 48_000), (96_000, 48_000)] {
        let mut r = Resample::new(from, to);
        let mut got = Vec::new();
        for i in 0..from {
            let v = (10_000.0 * (i as f64 * 440.0 * core::f64::consts::TAU / from as f64).sin()) as i16;
            r.push([v, -v], |x| got.push(x));
        }
        assert!(got.len().abs_diff(to as usize) <= 1, "{from} to {to}: {}", got.len());
        // One frame late, then the sine at the other rate.
        let late = 1.0 / from as f64;
        for (k, x) in got.iter().enumerate().skip(10) {
            let want = 10_000.0 * ((k as f64 / to as f64 - late) * 440.0 * core::f64::consts::TAU).sin();
            assert!((x[0] as f64 - want).abs() < 60.0 && (x[0] as i32 + x[1] as i32).abs() <= 1, "{from} to {to}, {k}: {} {want}", x[0]);
        }
    }
}

#[test]
fn samples_in_their_bytes() {
    let mut b = [9; 4];
    put([0x1234, -2], &mut b, 2);
    assert_eq!(b, [0x34, 0x12, 0xFE, 0xFF]);
    let mut b = [9; 6];
    put([0x1234, -2], &mut b, 3);
    assert_eq!(b, [0, 0x34, 0x12, 0, 0xFE, 0xFF]);
    assert_eq!(take(&b, 3), [0x1234, -2]);
    let mut b = [9; 2];
    put([100, 50], &mut b, 2);
    assert_eq!(take(&b, 2), [75, 75], "one side of both");
    let mut b = [9; 16];
    put([1, 2], &mut b, 4);
    assert_eq!(b, [0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0], "the other channels are silent");
}

#[test]
fn a_volume_in_decibels() {
    assert_eq!(decibels(100), 0);
    for (p, db) in [(50, -6.0206), (80, -1.9382), (10, -20.0), (1, -40.0)] {
        assert!((decibels(p) as f64 / 256.0 - db).abs() < 0.02, "{p}: {}", decibels(p));
    }
    assert_eq!(decibels(0), -0x8000);
    assert!((1..=100).all(|p| decibels(p) > decibels(p - 1)));
    // A unit that goes far enough does it all.
    assert_eq!(volume(100, -0x7FFF, 0x800), (0, 100));
    assert_eq!(volume(50, -0x3000, 0), (decibels(50) as i16, 100));
    assert_eq!(volume(0, -0x7000, 0), (-0x7000, 0));
    // One that starts at -10 dB: jinxed does the rest.
    assert_eq!(volume(10, -10 * 256, 0), (-2560, 31));
    // One that is always loud, and one that says nonsense.
    assert_eq!(volume(50, 512, 1024).0, 512);
    assert_eq!(volume(50, 100, -100).0, 100);
}
