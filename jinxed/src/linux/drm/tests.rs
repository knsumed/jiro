use super::*;

fn arg(words: &[u32]) -> Arg {
    let mut a = Arg([0; ARG]);
    for (i, w) in words.iter().enumerate() {
        a.put(4 * i, *w);
    }
    a
}

/// The numbers a C compiler makes of virtgpu_drm.h and drm.h.
#[test]
fn calls_are_known_by_their_numbers() {
    assert_eq!(call(0xC040_6400), Some((req::VERSION, 64)));
    assert_eq!(call(0x4008_6409), Some((req::GEM_CLOSE, 8)));
    assert_eq!(call(0xC00C_642D), Some((req::HANDLE_TO_FD, 12)));
    assert_eq!(call(0xC040_6442), Some((req::EXECBUFFER, 64)));
    assert_eq!(call(0xC038_6444), Some((req::CREATE, 56)));
    assert_eq!(call(0xC02C_6447), Some((req::TO_HOST, 44)));
    // Too short, too long, another device's, one that is not there.
    for r in [0xC03C_6400, 0xC0FF_6442, 0xC038_5444, 0xC010_644B, 0x8008_6409, 0x5421] {
        assert_eq!(call(r), None, "{r:#x}");
    }
}

#[test]
fn only_what_a_gpu_can_make_is_made() {
    let window = [2, 1, 1 << 20 | 2, 640, 480, 1, 1, 0, 0, 0, 0, 0, 640 * 480 * 4, 0];
    let c = create(&arg(&window)).unwrap();
    assert!(c.shared && c.pages == 300 && shows(&c));
    let with = |i: usize, v: u32| {
        let mut w = window;
        w[i] = v;
        create(&arg(&w))
    };
    for (i, v) in [(0, 9), (3, 0), (3, 20000), (4, u32::MAX), (5, u32::MAX), (6, 4096), (7, 16), (8, 64), (12, u32::MAX)] {
        assert_eq!(with(i, v), None, "{i} {v}");
    }
    // Made, but no window shows it: less memory than pixels, samples...
    for (i, v) in [(12, 0), (8, 4), (7, 1), (1, 67), (0, 3)] {
        assert!(!shows(&with(i, v).unwrap()), "{i} {v}");
    }
}

#[test]
fn pages_are_taken_and_given_back() {
    let mut p = Box::new(Pages([0; Pages::N / 64]));
    assert_eq!(p.take(100), Some(0));
    assert_eq!(p.take(3), Some(100));
    assert_eq!(p.take(1), Some(103));
    p.give(0, 100);
    // The first place that is long enough.
    assert_eq!(p.take(101), Some(104));
    assert_eq!(p.take(64), Some(0));
    assert_eq!(p.take(36), Some(64));
    assert_eq!(p.take(Pages::N as u32 - 205), Some(205));
    assert_eq!(p.take(1), None);
    p.give(Pages::N as u32 - 1, 1);
    assert_eq!(p.take(2), None);
    assert_eq!(p.take(1), Some(Pages::N as u32 - 1));
}

#[test]
fn a_picture_is_inside_its_resource() {
    let ok = |size, offset, stride| holds((640, 480), 300, size, offset, stride);
    assert!(ok((640, 480), 0, 2560) && ok((1, 1), 0, 4));
    assert!(!ok((641, 480), 0, 2564) && !ok((640, 481), 0, 2560) && !ok((640, 480), 4, 2560));
    assert!(!ok((640, 480), 0, 2556) && !ok((640, 480), 0, 2564) && !ok((640, 480), 0, u32::MAX) && !ok((0, 480), 0, 2560) && !ok((640, -1), 0, 2560));
}
