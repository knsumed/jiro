use super::*;
use crate::desktop::{set_size, H, W};

fn typed(l: &mut Login, s: &str, now: u64) -> bool {
    let mut submit = false;
    for c in s.chars() {
        submit |= l.key(if c == '\n' { Key::Enter } else { Key::Char(c) }, now);
    }
    submit
}

#[test]
fn enter_submits_what_was_typed() {
    let mut l = Login::new(Some("pao"));
    assert!(!l.key(Key::Enter, 0), "nothing typed, nothing to check");
    assert!(typed(&mut l, "abc\n", 0));
    assert_eq!(l.password(), b"abc");
    l.key(Key::Backspace, 0);
    assert_eq!(l.password(), b"ab");
    l.key(Key::CtrlC, 0);
    assert_eq!(l.password(), b"");
}

#[test]
fn a_long_password_keeps_its_first_64_characters() {
    let mut l = Login::new(Some("pao"));
    let long: String = (0..70).map(|i| (b'a' + (i % 26) as u8) as char).collect();
    typed(&mut l, &long, 0);
    assert_eq!(l.password(), &long.as_bytes()[..64]);
}

#[test]
fn after_a_wrong_password_keys_wait_two_seconds() {
    let mut l = Login::new(Some("pao"));
    typed(&mut l, "nope", 0);
    l.wrong(1000);
    assert!(l.is_wrong());
    assert_eq!(l.password(), b"", "forgotten");
    assert!(!typed(&mut l, "x\n", 2999));
    assert_eq!(l.password(), b"");
    for _ in 0..10 {
        assert!(!l.key(Key::Enter, 1500), "held Enter checks nothing");
    }
    assert!(typed(&mut l, "x\n", 3000));
    assert!(!l.is_wrong(), "typing again clears the message");
}

#[test]
fn a_damaged_account_lets_no_one_in() {
    let mut l = Login::new(None);
    assert!(l.is_damaged());
    assert!(!typed(&mut l, "anything\n", 0));
}

#[test]
fn weekdays() {
    assert_eq!(weekday(2026, 12, 16), "wednesday");
    assert_eq!(weekday(2000, 1, 1), "saturday");
    assert_eq!(weekday(2024, 2, 29), "thursday");
    assert_eq!(weekday_of("2026-12-16"), "wednesday");
    assert_eq!(weekday_of("2026-13-16"), "");
    assert_eq!(weekday_of("--"), "");
}

fn screen(w: i32, h: i32, l: &Login) -> Vec<u32> {
    set_size(w, h);
    let mut px = vec![0x123456; (w * h) as usize];
    let a = Assets::load();
    let mut c = Canvas::new(&mut px, w as usize, h as usize);
    draw(&mut c, &a, l, "14:32", "2026-12-16");
    px
}

#[test]
fn the_box_is_where_the_mockup_puts_it() {
    for (w, h) in [(1280, 800), (1920, 1080), (1440, 900)] {
        let l = Login::new(Some("pao"));
        let px = screen(w, h, &l);
        let p = panel();
        assert_eq!(p.x + p.w / 2, w / 2, "centred at {}x{}", w, h);
        assert_eq!(p.y, 206 * h / 900);
        assert_eq!(px[(p.y * w + p.x + p.w / 2) as usize], accent(), "red top line at {}x{}", w, h);
        assert_eq!(px[((p.y + 100) * w + p.x) as usize], LINE, "left border");
        let f = field();
        assert_eq!(px[((f.y + 1) * w + f.x) as usize], TEXT, "field border");
        assert!(!px.contains(&0x123456), "every pixel drawn at {}x{}", w, h);
        let k = clock();
        assert!(k.bottom() <= h && k.x > 0);
    }
    set_size(W, H);
}

#[test]
fn many_dots_stay_inside_the_field() {
    let mut l = Login::new(Some("pao"));
    typed(&mut l, &"x".repeat(64), 0);
    let px = screen(1280, 800, &l);
    let f = field();
    let row = f.y + f.h / 2;
    // Right of the field, on the dots' row: the panel, untouched.
    for x in f.right()..f.right() + 20 {
        assert_eq!(px[(row * 1280 + x) as usize], PANEL, "x {}", x);
    }
    assert_eq!(px[(row * 1280 + f.right() - 1) as usize], TEXT, "the border is still there");
    set_size(W, H);
}

#[test]
fn wrong_turns_the_field_red_and_says_so() {
    let mut l = Login::new(Some("pao"));
    l.wrong(0);
    let px = screen(1280, 800, &l);
    let f = field();
    assert_eq!(px[((f.y + 1) * 1280 + f.x) as usize], accent());
    let p = panel();
    assert_eq!(px[((p.y + 214 + 7) * 1280 + p.x + 34) as usize], accent(), "the red square of the message");
    set_size(W, H);
}

#[test]
fn the_buttons_answer_clicks() {
    set_size(1280, 800);
    let l = Login::new(Some("pao"));
    let [r, s] = buttons();
    assert_eq!(l.click(r.x + 5, r.y + 5), Some(Power::Restart));
    assert_eq!(l.click(s.x + 5, s.y + 5), Some(Power::ShutDown));
    assert_eq!(l.click(0, 0), None);
    set_size(W, H);
}

#[test]
fn the_red_follows_the_chosen_accent() {
    crate::appearance::set_accent(0x3a7bd5);
    let mut l = Login::new(Some("pao"));
    l.wrong(0);
    let px = screen(1280, 800, &l);
    let p = panel();
    let f = field();
    assert_eq!(px[(p.y * 1280 + p.x + p.w / 2) as usize], 0x3a7bd5, "top line");
    assert_eq!(px[((f.y + 1) * 1280 + f.x) as usize], 0x3a7bd5, "wrong field");
    assert!(!px.contains(&crate::appearance::RED), "no red left anywhere, the sun included");
    crate::appearance::set_accent(crate::appearance::RED);
    set_size(W, H);
}
