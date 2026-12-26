use super::*;
use std::vec::Vec;

fn frame(kind: u8, n: u8, w: u16, h: u16, times: &[u32], range: bool) -> Vec<u8> {
    let mut d = [26 + 4 * times.len() as u8, 0x24, kind, n, 0].to_vec();
    d.extend([w.to_le_bytes(), h.to_le_bytes()].concat());
    d.extend([0; 12]);
    d.extend(times[0].to_le_bytes());
    d.push(if range { 0 } else { times.len() as u8 });
    times.iter().for_each(|t| d.extend(t.to_le_bytes()));
    d
}

fn raw(n: u8, fourcc: &[u8; 4]) -> Vec<u8> {
    let mut d = [27, 0x24, 4, n, 1].to_vec();
    d.extend(fourcc);
    d.extend([0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113, 16, 1, 0, 0, 0, 0]);
    d
}

/// A camera at high speed: YUY2 and JPEG, something unknown between them, and
/// four settings.
fn camera() -> Vec<u8> {
    let mut v: Vec<u8> = [9, 2, 0, 0, 2, 7, 0, 0x80, 50].into();
    let parts: Vec<Vec<u8>> = [
        [9, 4, 0, 0, 0, 14, 1, 0, 0].to_vec(),
        [13, 0x24, 1, 0x10, 1, 0, 0, 0, 0, 0, 0, 1, 1].to_vec(),
        [9, 4, 1, 0, 0, 14, 2, 0, 0].to_vec(),
        [15, 0x24, 1, 3, 0, 0, 0x81, 0, 0, 0, 0, 1, 0, 0, 0].to_vec(),
        raw(1, b"YUY2"),
        frame(5, 1, 640, 480, &[333_333, 666_666], false),
        frame(5, 2, 161, 120, &[333_333], false),
        frame(5, 3, 1280, 720, &[1_000_000], false),
        frame(5, 4, 9000, 9000, &[333_333], false),
        raw(2, b"H264"),
        frame(5, 1, 320, 240, &[333_333], false),
        [11, 0x24, 6, 3, 1, 1, 1, 0, 0, 0, 0].to_vec(),
        frame(7, 1, 1280, 720, &[166_666, 2_000_000, 10_000], true),
        frame(7, 2, 1920, 1080, &[0], false),
    ]
    .to_vec();
    parts.iter().for_each(|p| v.extend(p));
    for (setting, size) in [(1, 128), (2, 0x0200), (3, 0x0B20), (4, 0x1400)] {
        v.extend([9, 4, 1, setting, 1, 14, 2, 0, 0]);
        v.extend([7, 5, 0x81, 5, size as u8, (size >> 8) as u8, 1]);
    }
    let n = v.len() as u16;
    v[2..4].copy_from_slice(&n.to_le_bytes());
    v
}

#[test]
fn a_camera_says_its_sizes_and_settings() {
    let d = camera();
    let f = find(&d, true).unwrap();
    assert_eq!(f, Found { config: 7, streaming: 1, version: 0x110 });
    let sizes: Vec<_> = modes(&d, 1).map(|m| (m.kind, m.format, m.frame, m.w, m.h, m.usual)).collect();
    // Not the odd width, the giant one, the one without a time, nor H.264.
    assert_eq!(sizes, [(Kind::Yuy2, 1, 1, 640, 480, 333_333), (Kind::Yuy2, 1, 3, 1280, 720, 1_000_000), (Kind::Jpeg, 3, 1, 1280, 720, 166_666)]);
    let jpeg = modes(&d, 1).nth(2).unwrap();
    assert_eq!((jpeg.near(0), jpeg.near(333_333), jpeg.near(u32::MAX)), (166_666, 326_666, 1_996_666));
    let yuy2 = modes(&d, 1).next().unwrap();
    assert_eq!((yuy2.near(1), yuy2.near(600_000)), (333_333, 666_666));
    assert_eq!(best(modes(&d, 1), 1280, 720).unwrap().kind, Kind::Jpeg, "ten pictures a second are too few");
    assert_eq!(best(modes(&d, 1), 800, 600).unwrap().kind, Kind::Yuy2);
    assert_eq!(best(modes(&d, 1), 100, 100).unwrap().w, 640, "none so small");
    // 128; 512; 2 of 800; 3 of 1024.
    let all: Vec<_> = links(&d, 1, true).map(|l| (l.setting, l.bytes, l.burst)).collect();
    assert_eq!(all, [(1, 128, 0), (2, 512, 0), (3, 1600, 1), (4, 3072, 2)]);
    for (need, setting) in [(100, 1), (129, 2), (1600, 3), (1601, 4), (9999, 4)] {
        assert_eq!(link(&d, 1, true, need).unwrap().setting, setting, "{need}");
    }
}

#[test]
fn what_is_agreed_must_be_what_was_asked() {
    let d = camera();
    let m = modes(&d, 1).next().unwrap();
    let mut b = shape(&m, 333_333);
    assert_eq!((b[2], b[3], &b[4..8]), (1, 1, &333_333u32.to_le_bytes()[..]));
    assert_eq!(agreed(&b, &m), None, "payloads of nothing");
    b[22..26].copy_from_slice(&3072u32.to_le_bytes());
    assert_eq!(agreed(&b, &m), Some(3072));
    b[3] = 2;
    assert_eq!(agreed(&b, &m), None);
    assert_eq!([0x100, 0x110, 0x150, 0xFFFF].map(shape_len), [26, 34, 48, 48]);
}

#[test]
fn broken_descriptors_are_no_harm() {
    let d = camera();
    for n in 0..d.len() {
        let cut = &d[..n];
        let _ = find(cut, true);
        modes(cut, 1).for_each(|m| assert!(m.bytes() <= FRAME_MAX && m.near(5) > 0));
    }
    let mut seed = 1u32;
    for _ in 0..40_000 {
        let mut e = d.clone();
        for _ in 0..4 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let at = (seed >> 8) as usize % e.len();
            e[at] = (seed >> 24) as u8;
        }
        let _ = find(&e, seed & 1 != 0);
        for m in modes(&e, 1) {
            assert!(m.bytes() <= FRAME_MAX && m.usual > 0 && m.times().next().is_some());
            assert!([0, 333_333, u32::MAX].iter().all(|t| m.near(*t) > 0));
        }
        links(&e, 1, true).for_each(|l| assert!(l.mps > 0 && (1..=INTERVAL_MAX).contains(&l.bytes)));
    }
}

/// What comes of payloads: the pictures that are whole.
fn put_together(m: &Mode, payloads: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let (mut p, mut now, mut all) = (Pictures::new(m), vec![0; m.bytes() as usize], Vec::new());
    for b in payloads {
        let mut give = |x: Part| match x {
            Part::Bytes(at, b) => now[at as usize..at as usize + b.len()].copy_from_slice(b),
            Part::Whole(n) => all.push(now[..n as usize].to_vec()),
        };
        if p.starts(b, &mut give) {
            p.ends(b[1], &mut give);
        }
    }
    all
}

#[test]
fn pictures_are_whole_or_not_there() {
    let mut d = camera();
    // 4 x 2: 16 bytes.
    let at = d.windows(4).position(|w| w == [0x80, 2, 0xE0, 1]).unwrap();
    d[at..at + 4].copy_from_slice(&[4, 0, 2, 0]);
    let m = modes(&d, 1).next().unwrap();
    assert_eq!(m.bytes(), 16);
    let p = |bits: u8, n: usize, v: u8| [vec![2, 0x80 | bits], vec![v; n]].concat();
    // The first may have started before; then one that ends by its bit, and
    // one by the next one's turn.
    let good = [p(0, 8, 1), p(2, 8, 1), p(1, 8, 2), p(1, 0, 0), p(3, 8, 3), p(1, 8, 9), p(0, 16, 4), p(1, 1, 0)];
    let whole = put_together(&m, &good);
    assert_eq!(whole, [[vec![2; 8], vec![3; 8]].concat(), vec![4; 16]]);
    // Too short, too long, an error, a header that lies: none of them.
    for bad in [p(3, 15, 1), p(3, 17, 1), p(0x43, 16, 1), vec![200, 3, 1], vec![0, 3], vec![1], vec![]] {
        let whole = put_together(&m, &[p(0, 1, 0), bad, p(0, 1, 0), p(3, 16, 7)]);
        assert_eq!(whole, [vec![7; 16]]);
    }
    let mut lost = Pictures::new(&m);
    lost.starts(&p(0, 1, 0), |_| {});
    lost.starts(&p(1, 8, 0), |_| {});
    lost.lost();
    lost.starts(&p(1, 8, 0), |_| {});
    lost.ends(3, |x| panic!("{x:?}"));
}

#[test]
fn bulk_transfers_are_cut_into_payloads() {
    let d = camera();
    let m = modes(&d, 1).nth(2).unwrap();
    assert_eq!([(3072, 1024), (16384, 512), (512, 512), (5000, 512), (0x10200, 512)].map(|(n, mps)| Cutter::new(n, mps).1), [1024, 4096, 512, 4096, 512]);
    // Payloads of 6000 at most, their header in each: pictures of 9000 bytes.
    let (mut c, room) = Cutter::new(6000, 512);
    let mut p = Pictures::new(&m);
    let (mut n, mut whole) = (0, Vec::new());
    for picture in 0..4u8 {
        for (size, last) in [(6000, 0), (3024, 2)] {
            let mut b = vec![picture; size];
            (b[0], b[1]) = (12, picture & 1 | last);
            for t in b.chunks(room as usize) {
                c.take(&mut p, t, t.len() < room as usize, |x| match x {
                    Part::Bytes(at, b) => {
                        assert!(at == n && b.iter().all(|v| *v == picture));
                        n += b.len() as u32;
                    }
                    Part::Whole(len) => {
                        whole.push(len);
                        n = 0;
                    }
                });
            }
        }
    }
    assert_eq!(whole, [9000; 3], "but the first");
}
