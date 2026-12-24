use super::*;

/// The boot mouse of the HID specification (E.10), with a wheel.
pub const MOUSE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03,
    0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F,
    0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xC0, 0xC0,
];

fn layout(d: &[u8]) -> Layout {
    let mut l = Layout::new();
    l.read(d);
    l
}

#[test]
fn a_mouse() {
    let l = layout(MOUSE);
    assert_eq!((l.fields().len(), l.longest(true), l.longest(false), l.has_ids()), (2, 4, 0, false));
    let (b, m) = (l.fields()[0], l.fields()[1]);
    assert_eq!((b.app, b.at, b.bits, b.count, b.array), (0x1_0002, 0, 1, 3, false));
    assert_eq!((m.at, m.bits, m.count, m.relative, m.min, m.max), (8, 8, 3, true, -127, 127));
    assert_eq!([0, 1, 2, 3].map(|i| l.usage(&m, i)), [0x1_0030, 0x1_0031, 0x1_0038, 0x1_0038].map(Some));
    assert_eq!((l.index(&m, 0x1_0038), l.index(&b, 0x9_0003), l.index(&b, 0x9_0004)), (Some(2), Some(2), None));
    let (id, data) = l.split(&[0b101, 5, 0xFB, 0xFF]).unwrap();
    assert_eq!((id, b.value(data, 0), b.value(data, 1), b.value(data, 2), b.value(data, 3)), (0, Some(1), Some(0), Some(1), None));
    assert_eq!([0, 1, 2].map(|i| m.value(data, i)), [Some(5), Some(-5), Some(-1)]);
    assert_eq!(m.value(&data[..3], 2), None, "a short report");
}

#[test]
fn report_ids_padding_and_values_across_bytes() {
    // Id 2: 4 bits of padding, then X and Y of 12 bits; id 5: a consumer
    // array of 16 bits.
    let l = layout(&[
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 2, 0x75, 4, 0x95, 1, 0x81, 0x03, 0x09, 0x30, 0x09, 0x31, 0x16, 0x00, 0xF8, 0x26, 0xFF, 0x07,
        0x75, 12, 0x95, 2, 0x81, 0x06, 0xC0, 0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, 5, 0x19, 0, 0x2A, 0x3C, 0x02, 0x15, 0, 0x26, 0x3C, 0x02,
        0x75, 16, 0x95, 1, 0x81, 0x00, 0xC0,
    ]);
    assert!(l.has_ids());
    let (xy, media) = (l.fields()[0], l.fields()[1]);
    assert_eq!((xy.id, xy.at, l.len_of(2, true), l.len_of(5, true), l.len_of(9, true)), (2, 4, 5, 3, 1));
    let (id, data) = l.split(&[2, 0x5F, 0x12, 0xFE, 0xFF]).unwrap();
    assert_eq!((id, xy.value(data, 0), xy.value(data, 1)), (2, Some(0x125), Some(-2)));
    assert_eq!((media.app, media.array, l.usage(&media, 0xE9)), (0xC_0001, true, Some(0xC_00E9)));
    assert_eq!(l.usage(&media, 0x23D), None, "past an array's last usage");
    assert_eq!((l.place(2), l.place(5), l.place(1)), (Some(0), Some(1), None));
    assert_eq!(l.split(&[]), None);
}

#[test]
fn an_unsigned_maximum_in_as_many_bytes() {
    let l = layout(&[0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0x09, 0x30, 0x15, 0, 0x25, 0xFF, 0x75, 8, 0x95, 1, 0x81, 0x02, 0xC0]);
    let f = l.fields()[0];
    assert_eq!((f.min, f.max, f.value(&[0xFF], 0)), (0, 255, Some(255)));
    assert_eq!((f.scaled(0), f.scaled(255), f.scaled(128)), (0, 0xFFFF, 32896));
}

#[test]
fn push_and_pop() {
    let l = layout(&[
        0x05, 0x01, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 1, 0xA4, 0x05, 0x09, 0x95, 2, 0x09, 1, 0x81, 2, 0xB4, 0x09, 0x30, 0x81, 2, 0xB4, 0x09, 0x31, 0x81, 2,
    ]);
    let got: Vec<_> = l.fields().iter().map(|f| (l.usage(f, 0).unwrap(), f.count, f.at)).collect();
    assert_eq!(got, [(0x9_0001, 2, 0), (0x1_0030, 1, 2), (0x1_0031, 1, 3)], "a Pop too many is nothing");
}

#[test]
fn descriptors_that_lie() {
    let mut l = Layout::new();
    // A field larger than any report, a count that overflows, an item cut
    // short, a long item past the end, ranges the wrong way round.
    assert!(!l.read(&[0x05, 1, 0x09, 0x30, 0x77, 0, 0, 0, 0x10, 0x97, 0, 0, 0, 0x10, 0x81, 2]));
    assert!(!l.read(&[0x05, 1, 0x09, 0x30, 0x75, 8, 0x97, 0xFF, 0xFF, 0xFF, 0xFF, 0x81, 2, 0x95, 1, 0x09, 0x31, 0x81, 2]), "nor what follows it");
    assert!(!l.read(&[0x05, 1, 0x27, 0xFF]));
    assert!(!l.read(&[0xFE, 0xFF]));
    assert!(!l.read(&[0x05, 7, 0x19, 9, 0x29, 3, 0x75, 1, 0x95, 1, 0x81, 2]));
    assert!(!l.read(&[]));
    // More of everything than there is room for.
    let many: Vec<u8> = (0..2000u32).flat_map(|i| [0x85, i as u8, 0x09, (i * 3) as u8, 0xA1, 1, 0x09, i as u8, 0x75, 1, 0x95, 1, 0x81, 2]).collect();
    assert!(l.read(&many));
    assert_eq!(l.fields().len(), MAX_IDS, "one field for each id there is room for");
}

/// Any bytes at all: read, then every field asked for in every way.
#[test]
fn any_bytes() {
    let mut seed = 1u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mut l = Layout::new();
    for _ in 0..20_000 {
        let n = next() as usize % 120;
        // Mostly items that do something.
        const ITEMS: [u8; 16] = [0x05, 0x09, 0x19, 0x29, 0x15, 0x25, 0x26, 0x27, 0x75, 0x95, 0x81, 0x81, 0x91, 0xA1, 0xC0, 0x85];
        let d: Vec<u8> = (0..n).map(|_| if next() % 2 == 0 { ITEMS[next() as usize % 16] } else { next() as u8 }).collect();
        l.read(&d);
        let data: Vec<u8> = (0..next() % 40).map(|_| next() as u8).collect();
        for f in l.fields() {
            for i in [0, 1, f.count as u32 - 1, f.count as u32, u32::MAX] {
                let v = f.value(&data, i).unwrap_or(i as i32);
                f.scaled(v);
                l.usage(f, v.wrapping_sub(f.min) as u32);
                l.index(f, i);
                f.put(&mut data.clone(), i, true);
            }
        }
        assert!(l.longest(true) <= 1025 && l.longest(false) <= 1025);
    }
}
