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

fn screen(w: i32, h: i32, l: &Login) -> Vec<u32> {
    set_size(w, h);
    let mut px = vec![0x123456; (w * h) as usize];
    let a = Assets::load();
    let mut c = Canvas::new(&mut px, w as usize, h as usize);
    draw(&mut c, &a, l);
    px
}

#[test]
fn the_panel_is_where_the_mockup_puts_it() {
    for (w, h) in [(1280, 800), (1920, 1080), (1440, 900), (800, 600)] {
        let l = Login::new(Some("pao"));
        let px = screen(w, h, &l);
        let at = |x: i32, y: i32| px[(y * w + x) as usize];
        let p = panel();
        assert_eq!(p.right(), w - 100 * w / 1440, "on the right at {w}x{h}");
        assert_eq!(p.y + p.h / 2, h / 2, "in the middle");
        assert!(p.x > 0 && p.bottom() < h);
        assert_eq!(at(p.x + 5, p.y + 5), PANEL);
        assert_eq!(at(p.x, p.y + 100), LINE, "thin border");
        let u = user_field();
        assert_eq!(at(u.right() - 2, u.y + 2), FIELD);
        let f = field();
        assert_eq!(at(f.x, f.y + 1), FOCUS, "the field has the keys");
        let b = log_in();
        assert_eq!(at(b.x + 2, b.y + 2), BUTTON);
        assert!(!px.contains(&0x123456), "every pixel drawn at {w}x{h}");
        assert!(note().bottom() <= h && (w < 1280 || note().right() < p.x));
    }
    set_size(W, H);
}

#[test]
fn the_picture_is_dithered_in_two_colours() {
    let l = Login::new(Some("pao"));
    let px = screen(1280, 800, &l);
    let p = panel();
    let left: Vec<u32> = (0..800).flat_map(|y| (0..p.x - 10).map(move |x| (x, y))).map(|(x, y)| px[y as usize * 1280 + x as usize]).collect();
    for colour in [BG, accent(), SAND] {
        let n = left.iter().filter(|&&c| c == colour).count();
        assert!(n > 5000, "{colour:06x}: {n} pixels");
    }
    // The falling glyphs: in the head's colour, somewhere.
    assert!(left.contains(&0xefe6cf));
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
    assert_eq!(px[(row * 1280 + f.right() - 1) as usize], FOCUS, "the border is still there");
    set_size(W, H);
}

#[test]
fn wrong_turns_the_field_to_the_accent_and_says_so() {
    let mut l = Login::new(Some("pao"));
    l.wrong(0);
    let px = screen(1280, 800, &l);
    let f = field();
    assert_eq!(px[((f.y + 1) * 1280 + f.x) as usize], accent());
    let p = panel();
    let message = (p.y + 268..p.y + 284).flat_map(|y| (p.x..p.right()).map(move |x| (y * 1280 + x) as usize));
    assert!(message.into_iter().any(|i| px[i] == accent()), "the message");
    set_size(W, H);
}

#[test]
fn a_note_shows_until_a_key() {
    let mut l = Login::new(Some("pao"));
    let plain = screen(1280, 800, &l);
    l.say("this machine cannot turn itself off");
    assert!(plain != screen(1280, 800, &l), "the note");
    l.key(Key::Backspace, 0);
    assert!(plain == screen(1280, 800, &l), "gone");
    set_size(W, H);
}

#[test]
fn the_buttons_answer_clicks() {
    set_size(1280, 800);
    let mut l = Login::new(Some("pao"));
    let [r, s] = buttons();
    assert_eq!(l.click(r.x + 5, r.y + 5), Some(Click::Restart));
    assert_eq!(l.click(s.x + 5, s.y + 5), Some(Click::ShutDown));
    let b = log_in();
    assert_eq!(l.click(b.x + 5, b.y + 5), Some(Click::LogIn));
    let t = session();
    assert_eq!(l.click(t.x + 5, t.y + 5), Some(Click::Session));
    assert_eq!(l.click(0, 0), None);
    assert!(!l.text_session(), "the desktop first");
    l.toggle_session();
    assert!(l.text_session());
    l.toggle_session();
    assert!(!l.text_session());
    set_size(W, H);
}

#[test]
fn the_colour_follows_the_chosen_accent() {
    crate::appearance::set_accent(0x3a7bd5);
    let mut l = Login::new(Some("pao"));
    l.wrong(0);
    let px = screen(1280, 800, &l);
    let f = field();
    assert_eq!(px[((f.y + 1) * 1280 + f.x) as usize], 0x3a7bd5, "wrong field");
    assert!(px.contains(&0x3a7bd5));
    assert!(!px.contains(&crate::appearance::JINX), "no rose left anywhere, the picture included");
    crate::appearance::set_accent(crate::appearance::JINX);
    set_size(W, H);
}

#[test]
fn the_wallpaper_can_be_the_login_picture() {
    crate::appearance::set_front(Front::Wall);
    crate::appearance::set_wall(crate::appearance::Wall::Picture);
    set_size(1280, 800);
    let mut a = Assets::load();
    a.picture = Some(vec![0x274a61; 1280 * 800].leak());
    let mut px = vec![0; 1280 * 800];
    draw(&mut Canvas::new(&mut px, 1280, 800), &a, &Login::new(Some("pao")));
    assert_eq!(px[400 * 1280 + 200], 0x274a61);
    crate::appearance::set_wall(crate::appearance::Wall::Arcane);
    crate::appearance::set_front(Front::Arcane);
    set_size(W, H);
}

#[test]
fn it_fits_in_every_language() {
    let a = Assets::load();
    let mut px = vec![0; (w() * h()) as usize];
    let mut show = |l: &Login| {
        crate::gfx::tests::texts::fit("the login", &[panel().inset(8), note()], || {
            front_of(&mut Canvas::new(&mut px, w() as usize, h() as usize), &a, l)
        });
    };
    let mut l = Login::new(Some("pao"));
    show(&l);
    l.toggle_session();
    l.wrong(0);
    show(&l);
    l.wrong = false;
    l.say("this machine cannot turn itself off");
    show(&l);
    show(&Login::new(None));
    crate::gfx::tests::texts::all_fit();
}
