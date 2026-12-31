use super::*;

const W: usize = 200;
const H: usize = 120;

#[test]
fn icons() {
    let room = || -> &'static mut [u32] { Box::leak(vec![0u32; ICON * ICON].into_boxed_slice()) };
    let mut file = b"ICON".to_vec();
    // Half covered, and more red than a half covered pixel can have.
    file.extend([0, 0, 255, 128].repeat(ICON * ICON));
    let i = Icon::read(&file, room()).unwrap();
    let mut px = vec![0x0000FF; W * H];
    i.draw(&mut Canvas::new(&mut px, W, H), -4, 100, 48);
    assert_eq!(px[110 * W + 10], 0x80007F);
    assert_eq!(px[110 * W + 44], 0x0000FF, "not past its right edge");
    assert!(Icon::read(&file[..file.len() - 1], room()).is_none());
    assert!(Icon::read(b"PNG", room()).is_none());
    assert!(Icon::read(&[b"icon", &file[4..]].concat(), room()).is_none());
}
