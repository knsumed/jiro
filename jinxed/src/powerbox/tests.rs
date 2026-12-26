use super::*;

fn middle(b: &PowerBox, i: usize) -> (i32, i32) {
    let r = b.place(i);
    (r.x + r.w / 2, r.y + r.h / 2)
}

#[test]
fn keys_choose() {
    let mut b = PowerBox::button(0);
    assert!(b.asks());
    assert_eq!(b.key(Key::Enter), Answer::ShutDown, "what most press the button for");
    assert_eq!(b.key(Key::Escape), Answer::Close);
    assert_eq!((b.key(Key::Left), b.key(Key::Enter)), (Answer::Wait, Answer::Restart));
    assert_eq!((b.key(Key::Left), b.key(Key::Enter)), (Answer::Wait, Answer::Close));
    assert_eq!((b.key(Key::Tab), b.key(Key::Enter)), (Answer::Wait, Answer::Restart));
    assert_eq!(b.key(Key::Char('y')), Answer::Wait);
    let mut b = PowerBox::low(9);
    assert!(!b.asks());
    assert_eq!((b.key(Key::Right), b.key(Key::Enter)), (Answer::Wait, Answer::Close));
}

#[test]
fn the_mouse_goes_down_and_up_on_a_button() {
    let mut b = PowerBox::button(0);
    let (x, y) = middle(&b, 0);
    // Held as the box came: letting go on a button says nothing.
    assert_eq!(b.pointer(x, y, true), Answer::Wait);
    assert_eq!(b.pointer(x, y, false), Answer::Wait);
    assert_eq!(b.pointer(x, y, true), Answer::Wait);
    let (ox, oy) = middle(&b, 1);
    assert_eq!(b.pointer(ox, oy, false), Answer::Wait, "let go on another one");
    for (i, want) in [Answer::Restart, Answer::ShutDown, Answer::Close].into_iter().enumerate() {
        let (x, y) = middle(&b, i);
        assert_eq!((b.pointer(x, y, true), b.pointer(x, y, false)), (Answer::Wait, want));
    }
    assert_eq!((b.pointer(0, 0, true), b.pointer(0, 0, false)), (Answer::Wait, Answer::Wait));
    for i in 0..3 {
        assert_eq!(b.place(i).intersect(area()), b.place(i));
    }
}

#[test]
fn no_answer_turns_it_off() {
    let mut b = PowerBox::button(1000);
    assert_eq!(b.tick(1000), (false, Answer::Wait));
    assert_eq!(b.tick(2500), (true, Answer::Wait));
    assert_eq!(b.left, 59);
    assert_eq!(b.tick(60_999), (true, Answer::Wait));
    assert_eq!(b.tick(61_000), (true, Answer::ShutDown));
    assert_eq!(PowerBox::low(10).tick(u64::MAX), (false, Answer::Wait), "the warning waits for ever");
}

#[test]
fn a_new_resolution_goes_back_by_itself() {
    let mut b = PowerBox::screen(1000, Before::Size(1280, 800));
    assert_eq!((b.before(), b.asks()), (Some(Before::Size(1280, 800)), false));
    assert_eq!(b.key(Key::Enter), Answer::Back, "a key pressed blindly");
    assert_eq!(b.key(Key::Escape), Answer::Back);
    assert_eq!(b.tick(15_999), (true, Answer::Wait));
    assert_eq!(b.tick(16_000), (true, Answer::Back));
    assert_eq!((b.key(Key::Left), b.key(Key::Enter)), (Answer::Wait, Answer::Keep));
    assert_eq!((PowerBox::button(0).before(), PowerBox::low(9).before()), (None, None));
}

#[test]
fn it_draws_in_its_place() {
    let (sw, sh) = (w() as usize, h() as usize);
    for b in [PowerBox::button(0), PowerBox::low(10), PowerBox::screen(0, Before::Size(800, 600)), PowerBox::screen(0, Before::Firmware)] {
        let mut px = vec![1; sw * sh];
        b.draw(&mut Canvas::new(&mut px, sw, sh), &Assets::load());
        let r = area();
        for (i, &p) in px.iter().enumerate() {
            assert_eq!(p == 1, !r.contains((i % sw) as i32, (i / sw) as i32));
        }
        let on = b.place(b.chosen);
        assert_eq!(px[(on.y + 2) as usize * sw + on.x as usize + 2], HOVER);
    }
}
