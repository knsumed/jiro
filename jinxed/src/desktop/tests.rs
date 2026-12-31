use super::*;

/// A desktop whose taskbar has every widget (volume and show desktop are
/// off by default).
pub fn full() -> Desktop {
    let mut d = Desktop::new();
    d.set_bar(crate::taskbar::tests::full());
    d
}

// That taskbar's parts.
fn d0() -> Desktop {
    full()
}
fn arcane_button() -> Rect {
    d0().layout().arcane
}
#[allow(dead_code)]
fn taskbar() -> Rect {
    d0().layout().bar
}
#[allow(dead_code)]
fn show_desktop_button() -> Rect {
    d0().layout().show_desktop.unwrap()
}
#[allow(dead_code)]
fn clock_rect() -> Rect {
    d0().clock_rect()
}
#[allow(dead_code)]
fn volume_rect() -> Rect {
    d0().volume_rect()
}
fn menu_rect() -> Rect {
    d0().menu().0
}
fn app_row(i: usize) -> Rect {
    d0().menu().app_row(i)
}
#[allow(dead_code)]
fn place_row(i: usize) -> Rect {
    d0().menu().place_row(i)
}
#[allow(dead_code)]
fn footer() -> Rect {
    d0().menu().footer()
}
fn footer_buttons() -> [Rect; 2] {
    d0().menu().footer_buttons()
}

fn click(d: &mut Desktop, x: i32, y: i32, now: u64) -> Action {
    d.pointer(x, y, false, false, now);
    let a = d.pointer(x, y, true, false, now);
    d.pointer(x, y, false, false, now);
    a
}

fn centre(r: Rect) -> (i32, i32) {
    (r.x + r.w / 2, r.y + r.h / 2)
}

/// The launcher of window `id`.
fn launcher_of(d: &Desktop, id: u32) -> Rect {
    let i = d.slots().as_slice().iter().position(|&s| d.slot_windows(s).any(|w| w.id == id)).unwrap();
    d.layout().launcher(i)
}

fn right_click(d: &mut Desktop, x: i32, y: i32) -> Action {
    d.pointer(x, y, false, false, 0);
    let a = d.pointer(x, y, false, true, 0);
    d.pointer(x, y, false, false, 0);
    a
}

fn two() -> (Desktop, u32, u32) {
    let mut d = full();
    let a = d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 664, 441).unwrap();
    let b = d.add(Owner::Task(4), Kind::Paint, "paint", 320, 240).unwrap();
    d.take_damage();
    (d, a, b)
}

#[test]
fn the_last_opened_window_has_the_keys() {
    let (d, _, b) = two();
    assert_eq!(d.focused(), Some(b));
}

#[test]
fn clicking_the_lower_window_raises_it() {
    let (mut d, a, b) = two();
    let wa = *d.get(a).unwrap();
    let wb = *d.get(b).unwrap();
    // A point of a's title bar that b does not cover.
    let (x, y) = (wa.frame.right() - 80, wa.frame.y + 10);
    assert!(!wb.frame.contains(x, y));
    assert_eq!(click(&mut d, x, y, 0), Action::None);
    assert_eq!(d.focused(), Some(a));
    assert!(!d.take_damage().is_empty());
}

#[test]
fn dragging_the_title_bar_moves_the_window() {
    let (mut d, a, _) = two();
    let before = d.get(a).unwrap().frame;
    let (x, y) = (before.x + 200, before.y + 10);
    d.pointer(x, y, true, false, 0);
    d.pointer(x + 50, y + 20, true, false, 0);
    d.pointer(x + 100, y + 50, true, false, 0);
    d.pointer(x + 100, y + 50, false, false, 0);
    assert_eq!(d.get(a).unwrap().frame, before.offset(100, 50));
    let damage = d.take_damage().all();
    assert!(damage.intersect(before) == before && damage.intersect(before.offset(100, 50)) == before.offset(100, 50));
    // Released: moving no longer drags.
    d.pointer(10, 10, false, false, 0);
    assert_eq!(d.get(a).unwrap().frame, before.offset(100, 50));
}

#[test]
fn a_dragged_window_keeps_its_title_bar_on_screen() {
    let (mut d, a, _) = two();
    let f = d.get(a).unwrap().frame;
    d.pointer(f.x + 200, f.y + 10, true, false, 0);
    d.pointer(-5000, -5000, true, false, 0);
    let f = d.get(a).unwrap().frame;
    assert!(f.right() >= KEEP_VISIBLE, "{f:?}");
    assert_eq!(f.y, 0);
    d.pointer(5000, 5000, true, false, 0);
    let f = d.get(a).unwrap().frame;
    assert!(f.x <= w() - KEEP_VISIBLE);
    assert!(f.y + TITLE_H + 2 <= h() - TASKBAR_H, "the title bar stays above the taskbar: {f:?}");
}

#[test]
fn the_close_button_asks_and_remove_takes_it_away() {
    let (mut d, a, b) = two();
    let (x, y) = centre(d.get(b).unwrap().buttons()[2]);
    assert_eq!(click(&mut d, x, y, 0), Action::Close(b));
    assert!(d.get(b).is_some(), "the owner decides");
    d.remove(b);
    assert!(d.get(b).is_none());
    assert_eq!(d.focused(), Some(a));
    assert_eq!(d.windows().count(), 1);
}

#[test]
fn minimize_and_restore_from_the_taskbar() {
    let (mut d, a, b) = two();
    let (x, y) = centre(d.get(b).unwrap().buttons()[0]);
    click(&mut d, x, y, 0);
    assert!(d.get(b).unwrap().minimized);
    assert_eq!(d.focused(), Some(a));
    let r = launcher_of(&d, b);
    click(&mut d, centre(r).0, centre(r).1, 0);
    assert!(!d.get(b).unwrap().minimized);
    assert_eq!(d.focused(), Some(b));
    // The launcher of the focused window minimizes it.
    click(&mut d, centre(r).0, centre(r).1, 0);
    assert!(d.get(b).unwrap().minimized);
}

#[test]
fn clicks_in_a_minimized_window_fall_through() {
    let (mut d, _, b) = two();
    let c = d.get(b).unwrap().content();
    d.minimize(b);
    assert!(!matches!(click(&mut d, c.x + 1, c.y + 1, 0), Action::Click { id, .. } if id == b));
    assert!(d.get(b).unwrap().minimized);
}

#[test]
fn a_click_in_the_content_is_in_content_coordinates() {
    let (mut d, _, b) = two();
    let c = d.get(b).unwrap().content();
    assert_eq!(click(&mut d, c.x + 3, c.y + 7, 0), Action::Click { id: b, x: 3, y: 7 });
}

#[test]
fn moving_with_the_button_down_keeps_clicking() {
    let (mut d, _, b) = two();
    let c = d.get(b).unwrap().content();
    assert_eq!(d.pointer(c.x + 3, c.y + 7, true, false, 0), Action::Click { id: b, x: 3, y: 7 });
    assert_eq!(d.pointer(c.x + 4, c.y + 9, true, false, 0), Action::DragTo { id: b, x: 4, y: 9 });
    assert_eq!(d.pointer(c.x - 20, c.y + 9, true, false, 0), Action::None, "outside the content");
    assert_eq!(d.pointer(c.x + 5, c.y + 9, false, false, 0), Action::Release { id: b, x: 5, y: 9 });
    assert_eq!(d.pointer(c.x + 6, c.y + 9, false, false, 0), Action::Move { id: b, x: 6, y: 9 });
    // A press outside does not draw when moved inside.
    d.pointer(5, 5, true, false, 0);
    assert_eq!(d.pointer(c.x + 6, c.y + 9, true, false, 0), Action::None);
}

#[test]
fn a_release_outside_the_content_is_still_told() {
    let (mut d, _, b) = two();
    let c = d.get(b).unwrap().content();
    d.pointer(c.x + 3, c.y + 7, true, false, 0);
    assert_eq!(d.pointer(c.x - 20, c.y - 30, false, false, 0), Action::Release { id: b, x: -20, y: -30 });
    // Released once only; outside any content no move is told.
    assert_eq!(d.pointer(c.x - 20, c.y - 30, false, false, 0), Action::None);
}

#[test]
fn moves_go_to_the_content_under_the_pointer() {
    let (mut d, a, b) = two();
    let (ca, cb) = (d.get(a).unwrap().content(), d.get(b).unwrap().content());
    assert_eq!(d.pointer(cb.x + 1, cb.y + 2, false, false, 0), Action::Move { id: b, x: 1, y: 2 });
    // Where b covers a, the move is b's; where only a is, a's.
    let only_a = (ca.x + 1..ca.right()).find(|&x| !d.get(b).unwrap().frame.contains(x, ca.y + 1)).unwrap();
    assert_eq!(d.pointer(only_a, ca.y + 1, false, false, 0), Action::Move { id: a, x: only_a - ca.x, y: 1 });
    // Not over a title bar, nor with the menu open.
    let t = d.get(b).unwrap().title_bar();
    assert_eq!(d.pointer(t.x + 30, t.y + 5, false, false, 0), Action::None);
    let (jx, jy) = centre(arcane_button());
    click(&mut d, jx, jy, 0);
    assert!(d.menu_open);
    assert_eq!(d.pointer(cb.right() - 2, cb.bottom() - 2, false, false, 0), Action::None);
}

#[test]
fn the_wheel_goes_to_the_content_under_the_pointer() {
    let (mut d, a, b) = two();
    let cb = d.get(b).unwrap().content();
    d.pointer(cb.x + 1, cb.y + 1, false, false, 0);
    assert_eq!(d.wheel(2), Action::Wheel { id: b, dz: 2 });
    assert_eq!(d.wheel(0), Action::None);
    // Under the pointer, even when another window has the keys.
    let ca = d.get(a).unwrap().content();
    let only_a = (ca.x + 1..ca.right()).find(|&x| !d.get(b).unwrap().frame.contains(x, ca.y + 1)).unwrap();
    d.pointer(only_a, ca.y + 1, false, false, 0);
    assert_eq!(d.focused(), Some(b));
    assert_eq!(d.wheel(-1), Action::Wheel { id: a, dz: -1 });
    // Not over the taskbar or a title bar.
    let (tx, ty) = centre(taskbar());
    d.pointer(tx, ty, false, false, 0);
    assert_eq!(d.wheel(1), Action::None);
    let t = d.get(b).unwrap().title_bar();
    d.pointer(t.x + 30, t.y + 5, false, false, 0);
    assert_eq!(d.wheel(1), Action::None);
}

#[test]
fn program_windows_are_clamped_to_the_screen() {
    let d = full();
    assert_eq!(d.app_size(1200, 720), Some((1200, 720)), "1280x800 holds 1200x720");
    assert_eq!(d.app_size(320, 240), Some((320, 240)));
    assert_eq!(d.app_size(1201, 720), None);
    assert_eq!(d.app_size(1200, 721), None);
    assert_eq!(d.app_size(119, 100), None);
    assert_eq!(d.app_size(200, 15), None);
    assert_eq!(d.app_size(-5, 100), None);
    set_size(800, 600);
    let d = full();
    let work = d.layout().work;
    let got = d.app_size(1200, 720).unwrap();
    assert_eq!(got, (work.w - 2, work.h - TITLE_H - 3), "the largest that fits");
    assert_eq!(d.app_size(640, 480), Some((640, 480)));
    // A 1200x720 window is placed where all of it shows.
    let mut d = full();
    let id = d.add(Owner::Task(3), Kind::Browser, "zen", got.0, got.1).unwrap();
    let f = d.get(id).unwrap().frame;
    assert!(work.contains(f.x, f.y) && f.right() <= work.right() && f.bottom() <= work.bottom(), "{f:?} in {work:?}");
    set_size(W, H);
}

#[test]
fn zen_is_in_the_menu_and_its_window_has_the_browser_launcher() {
    let i = APPS.iter().position(|a| a.0 == Item::Browser).unwrap();
    assert_eq!((APPS[i].1, APPS[i].2), ("zen", "web browser"));
    let mut d = d0();
    let (jx, jy) = centre(arcane_button());
    click(&mut d, jx, jy, 0);
    let (x, y) = centre(app_row(i));
    assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Browser));
    let id = d.add(Owner::Task(5), Kind::Browser, "zen", 640, 400).unwrap();
    assert!(d.slot_windows(Slot::App(Item::Browser)).any(|w| w.id == id));
}

#[test]
fn event_encodings() {
    use crate::keyboard::Key;
    assert_eq!(event::key(Key::Char('a'), true, false), 1 << 32 | 97);
    assert_eq!(event::key(Key::Escape, true, false), 1 << 32 | 27);
    assert_eq!(event::key(Key::PageUp, true, false), event::SHIFT | 1 << 32 | 0x106);
    assert_eq!(event::key(Key::PageDown, true, false), event::SHIFT | 1 << 32 | 0x107);
    assert_eq!(event::key(Key::Home, true, false), event::SHIFT | 1 << 32 | 0x104);
    assert_eq!(event::key(Key::Left, false, true), event::CTRL | 1 << 32 | 0x102);
    assert_eq!(event::key(Key::F(2), true, true), 1 << 32 | 0xDF02);
    assert_eq!(char::from_u32(0xDF02), None);
    assert_eq!(event::at(event::CLICK, 10, 20), 2 << 32 | 10 << 16 | 20);
    assert_eq!(event::at(event::RELEASE, -1, -2), 6 << 32 | 0xFFFF << 16 | 0xFFFE);
    assert_eq!(event::at(event::MOVE, 1199, 719), 7 << 32 | 1199 << 16 | 719);
    assert_eq!(event::wheel(1), 5 << 32 | 1);
    assert_eq!(event::wheel(-3), 5 << 32 | 0xFFFF_FFFD);
    assert_eq!(event::close(), 3 << 32);
    assert_eq!(event::kind(event::wheel(-3)), event::WHEEL);
    assert_eq!((event::held(false, false), event::held(true, false), event::held(false, true)), (None, Some(13 << 32 | 1), Some(13 << 32 | 2)));
}

#[test]
fn the_arcane_button_toggles_the_menu() {
    let (mut d, _, _) = two();
    let (x, y) = centre(arcane_button());
    click(&mut d, x, y, 0);
    assert!(d.menu_open);
    click(&mut d, x, y, 0);
    assert!(!d.menu_open);
    click(&mut d, x, y, 0);
    assert_eq!(click(&mut d, 900, 300, 0), Action::None, "a click outside only closes it");
    assert!(!d.menu_open);
}

#[test]
fn menu_rows() {
    let (mut d, _, _) = two();
    let (bx, by) = centre(arcane_button());
    click(&mut d, bx, by, 0);
    let paint = APPS.iter().position(|a| a.0 == Item::Paint).unwrap();
    let (x, y) = centre(app_row(paint));
    assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Paint));
    assert!(!d.menu_open);
    click(&mut d, bx, by, 0);
    let edit = APPS.iter().position(|a| a.0 == Item::Edit).unwrap();
    let (x, y) = centre(app_row(edit));
    assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Edit));
    click(&mut d, bx, by, 0);
    let (x, y) = centre(place_row(0));
    assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Home));
    click(&mut d, bx, by, 0);
    let (x, y) = centre(footer_buttons()[1]);
    assert_eq!(click(&mut d, x, y, 0), Action::ShutDown);
    click(&mut d, bx, by, 0);
    let (x, y) = centre(footer_buttons()[0]);
    assert_eq!(click(&mut d, x, y, 0), Action::Restart);
    // Lock: only with an account, whose password opens it again.
    click(&mut d, bx, by, 0);
    let [lock, suspend] = d0().menu().left_buttons();
    assert!(lock.intersect(suspend).is_empty() && lock.intersect(footer_buttons()[0]).is_empty());
    let (x, y) = centre(lock);
    assert_eq!(click(&mut d, x, y, 0), Action::None);
    d.can_lock = true;
    assert_eq!(click(&mut d, x, y, 0), Action::Lock);
    click(&mut d, bx, by, 0);
    let (x, y) = centre(suspend);
    assert_eq!(click(&mut d, x, y, 0), Action::Suspend);
}

#[test]
fn the_footer_fits_in_every_language() {
    let was = lang::current();
    for l in 0..4 {
        lang::set(l);
        let m = d0().menu();
        assert!(m.left_buttons()[1].right() <= m.footer_buttons()[0].x, "language {l}");
        assert!(m.footer_buttons()[1].right() <= m.0.x + MENU_W);
    }
    lang::set(was);
}

#[test]
fn a_window_that_loses_the_focus_is_drawn_again() {
    let mut d = full();
    let a = d.add(Owner::Jyu, Kind::Jyu, "jyu", 400, 300).unwrap();
    d.take_damage();
    let b = d.add(Owner::Task(1), Kind::App, "b", 200, 100).unwrap();
    let title = d.get(a).unwrap().title_bar();
    assert_eq!(d.take_damage().all().intersect(title), title);
    d.minimize(b);
    assert_eq!(d.take_damage().all().intersect(title), title, "and when it gets it back");
    assert_eq!(d.take_damage().all(), Rect::EMPTY);
}

#[test]
fn alt_tab_goes_round_the_windows() {
    let mut d = full();
    d.next_window(1);
    assert_eq!(d.focused(), None, "no window at all");
    let [a, b, c, e] = [0, 1, 2, 3].map(|i| d.add(Owner::Task(i), Kind::App, "w", 200, 100).unwrap());
    // One Tab at a time, Alt let go: the last two.
    d.next_window(1);
    assert_eq!(d.focused(), Some(c));
    d.next_window(1);
    assert_eq!(d.focused(), Some(e));
    // Alt held: every window, the minimized one last, and round.
    d.minimize(b);
    let mut seen = [0; 5];
    for (i, s) in seen.iter_mut().enumerate() {
        d.next_window(i + 1);
        *s = d.focused().unwrap();
    }
    assert_eq!(seen, [c, a, b, e, c]);
    // All minimized: the one that was on top comes back.
    d.minimize_all();
    d.next_window(1);
    assert_eq!(d.focused(), Some(c));
}

#[test]
fn the_menu_fits_above_the_taskbar() {
    let m = menu_rect();
    assert!(m.y > 0);
    assert_eq!(m.bottom(), h() - TASKBAR_H);
    assert!(place_row(PLACES.len() - 1).bottom() <= footer().y);
    assert!(app_row(APPS.len() - 1).bottom() < place_row(0).y);
}

#[test]
fn hovering_a_row_marks_it() {
    let (mut d, _, _) = two();
    let (bx, by) = centre(arcane_button());
    click(&mut d, bx, by, 0);
    d.take_damage();
    let (x, y) = centre(app_row(1));
    d.pointer(x, y, false, false, 0);
    assert_eq!(d.hover, Some(Row::App(1)));
    assert_eq!(d.take_damage().all(), app_row(1));
}

#[test]
fn the_desktop_has_no_icons() {
    let (mut d, _, _) = two();
    // Where the icons were: clicks and double clicks open nothing.
    for t in [1000, 1300] {
        assert_eq!(click(&mut d, 60, 60, t), Action::None);
    }
}

#[test]
fn show_desktop_minimizes_everything() {
    let (mut d, _, _) = two();
    let (x, y) = centre(show_desktop_button());
    click(&mut d, x, y, 0);
    assert_eq!(d.focused(), None);
}

#[test]
fn no_more_windows_than_there_is_room_for() {
    let mut d = full();
    for i in 0..MAX_WINDOWS as u32 {
        assert!(d.add(Owner::Task(i), Kind::App, "x", 50, 50).is_some());
    }
    assert!(d.add(Owner::Task(99), Kind::App, "x", 50, 50).is_none());
    d.remove(3);
    assert!(d.add(Owner::Task(99), Kind::App, "x", 50, 50).is_some());
}

#[test]
fn the_pointer_stays_on_screen() {
    let mut d = full();
    d.pointer(-10, 5000, false, false, 0);
    assert_eq!(d.pointer, (0, h() - 1));
}

#[test]
fn titles_are_cut_at_a_character() {
    assert_eq!(Title::new("abc").as_str(), "abc");
    let long = "ééééééééééééééééééééééééé";
    let t = Title::new(long);
    assert!(t.as_str().len() <= TITLE_MAX);
    assert!(long.starts_with(t.as_str()));
}

#[test]
fn removing_the_dragged_window_stops_the_drag() {
    let (mut d, _, b) = two();
    let f = d.get(b).unwrap().frame;
    d.pointer(f.x + 30, f.y + 10, true, false, 0);
    d.remove(b);
    d.pointer(f.x + 60, f.y + 40, true, false, 0);
    d.pointer(f.x + 60, f.y + 40, false, false, 0);
}

#[test]
fn a_window_added_behind_does_not_take_the_keys() {
    let mut d = full();
    let a = d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 664, 441).unwrap();
    let b = d.add_behind(Owner::Task(7), Kind::App, "sneaky", 200, 100).unwrap();
    assert_eq!(d.focused(), Some(a));
    d.raise(b);
    assert_eq!(d.focused(), Some(b));
}

#[test]
fn a_title_stays_in_its_title_bar() {
    let mut d = full();
    let id = d.add(Owner::Task(1), Kind::App, "a long title for a window!", 120, 50).unwrap();
    let w = *d.get(id).unwrap();
    let t = w.title_text();
    assert!(t.x >= w.frame.x && t.right() <= w.buttons()[0].x);
    assert!(w.buttons()[0].x > w.frame.x + 22);
}

#[test]
fn launchers_stop_before_the_volume() {
    let mut d = full();
    for i in 0..MAX_WINDOWS as u32 {
        d.add(Owner::Task(i), Kind::App, "a window", 120, 50).unwrap();
    }
    assert_eq!(d.slots().as_slice().len(), 6 + MAX_WINDOWS);
    let l = d.layout();
    let v = volume_rect();
    for i in 0..6 + MAX_WINDOWS {
        let r = l.launcher(i);
        assert!(r.is_empty() || r.right() <= v.x, "{:?} reaches the volume at {}", r, v.x);
    }
}

#[test]
fn screens_are_used_whole_within_limits() {
    assert_eq!(fit(1280, 800), Some((1280, 800)));
    assert_eq!(fit(1920, 1080), Some((1920, 1080)));
    assert_eq!(fit(5120, 2880), Some((3840, 2400)));
    assert_eq!(fit(640, 480), None);
    const M: u64 = 1 << 20;
    assert_eq!(fit_in(3840, 2160, 3840, 64 * M, 100 * M), Some((3840, 2160)));
    assert_eq!(fit_in(7680, 4320, 7680, 64 * M, 100 * M), Some((3840, 2184)), "as much as jinxed sees");
    assert_eq!(fit_in(3840, 2160, 3840, 64 * M, 20 * M), Some((1920, 1080)), "little memory");
    assert_eq!(fit_in(1366, 768, 1376, 64 * M, 4 * M), Some((1280, 768)));
    assert_eq!(fit_in(1366, 768, 1376, 64 * M, M), None);
    assert_eq!(fit_in(1366, 768, u32::MAX, 64 * M, 4 * M), None);
}

#[test]
fn the_desktop_follows_the_screen() {
    set_size(1920, 1080);
    let d = full();
    assert_eq!(taskbar(), Rect::new(0, 1044, 1920, 36));
    assert_eq!(show_desktop_button().right(), 1920);
    assert!(clock_rect().right() <= 1920 && clock_rect().x > 1280);
    assert_eq!(menu_rect().bottom(), 1044);
    assert_eq!(d.pointer, (960, 540));
    set_size(W, H);
}

mod taskbar_tests {
    use super::*;
    use crate::taskbar::{EditBox, Edge, Visibility};

    fn launcher(d: &Desktop, s: Slot) -> Rect {
        let i = d.slots().as_slice().iter().position(|&x| x == s).unwrap();
        d.layout().launcher(i)
    }

    #[test]
    fn pinned_launchers_open_their_app() {
        let mut d = full();
        assert_eq!(
            d.slots().as_slice(),
            &[Item::Jyu, Item::Files, Item::Paint, Item::Edit, Item::Browser, Item::Settings].map(Slot::App)
        );
        let (x, y) = centre(launcher(&d, Slot::App(Item::Paint)));
        assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Paint));
        let (x, y) = centre(launcher(&d, Slot::App(Item::Files)));
        assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Files));
        let (x, y) = centre(launcher(&d, Slot::App(Item::Edit)));
        assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Edit));
        // Open, its launcher stands for its window.
        let f = d.add(Owner::Task(9), Kind::Files, "files", 200, 80).unwrap();
        assert_eq!(d.slots().as_slice().len(), 6);
        let (x, y) = centre(launcher(&d, Slot::App(Item::Files)));
        click(&mut d, x, y, 0);
        assert!(d.get(f).unwrap().minimized);
    }

    #[test]
    fn a_running_app_is_shown_or_hidden_by_its_launcher() {
        let (mut d, a, _) = two();
        let (x, y) = centre(launcher(&d, Slot::App(Item::Jyu)));
        assert_eq!(click(&mut d, x, y, 0), Action::None);
        assert_eq!(d.focused(), Some(a), "raised");
        click(&mut d, x, y, 0);
        assert!(d.get(a).unwrap().minimized);
        click(&mut d, x, y, 0);
        assert_eq!(d.focused(), Some(a));
    }

    #[test]
    fn windows_of_other_programs_get_their_own_launchers() {
        let mut d = full();
        let c = d.add(Owner::Task(9), Kind::App, "clock", 200, 80).unwrap();
        let j = d.add(Owner::Jyu, Kind::Jyu, "jyu", 200, 80).unwrap();
        assert_eq!(d.slots().as_slice().len(), 7, "jyu is pinned already");
        assert_eq!(d.slots().as_slice()[6], Slot::Window(c));
        d.bar.unpin(Item::Jyu);
        assert_eq!(d.slots().as_slice()[5..], [Slot::Window(c), Slot::App(Item::Jyu)]);
        d.remove(j);
        assert_eq!(d.slots().as_slice().len(), 6, "an app that is not pinned goes when it closes");
    }

    #[test]
    fn unpin_from_a_launcher() {
        let (mut d, a, _) = two();
        let (x, y) = centre(launcher(&d, Slot::App(Item::Jyu)));
        right_click(&mut d, x, y);
        let p = d.popup.unwrap();
        assert_eq!(p.target, Target::Slot(Slot::App(Item::Jyu)));
        assert_eq!(p.choices(), &[Choice::OpenNew, Choice::Unpin, Choice::Close]);
        assert_eq!(p.sep, Some(2));
        assert_eq!(p.rect.bottom(), d.layout().bar.y, "on the taskbar");
        assert!(p.row(2).y >= p.row(1).bottom() + POPUP_SEP);
        let (px, py) = centre(p.row(1));
        assert_eq!(click(&mut d, px, py, 0), Action::TaskbarChanged);
        assert!(!d.bar.is_pinned(Item::Jyu));
        assert!(d.popup.is_none());
        // Still running: its launcher stays, after the pinned ones.
        assert_eq!(*d.slots().as_slice().last().unwrap(), Slot::App(Item::Jyu));
        let (x, y) = centre(launcher(&d, Slot::App(Item::Jyu)));
        right_click(&mut d, x, y);
        let p = d.popup.unwrap();
        assert_eq!(p.choices(), &[Choice::OpenNew, Choice::Pin, Choice::Close]);
        let (px, py) = centre(p.row(2));
        assert_eq!(click(&mut d, px, py, 0), Action::Close(a));
    }

    #[test]
    fn a_click_outside_closes_a_popup() {
        let mut d = full();
        let (x, y) = centre(launcher(&d, Slot::App(Item::Edit)));
        right_click(&mut d, x, y);
        assert_eq!(d.popup.unwrap().choices(), &[Choice::OpenNew, Choice::Unpin], "nothing to close");
        assert_eq!(click(&mut d, 600, 300, 0), Action::None);
        assert!(d.popup.is_none());
        right_click(&mut d, x, y);
        right_click(&mut d, 600, 300);
        assert!(d.popup.is_none());
    }

    #[test]
    fn pin_from_the_menu() {
        let mut d = full();
        d.bar.unpin(Item::Paint);
        let (bx, by) = centre(arcane_button());
        click(&mut d, bx, by, 0);
        let paint = APPS.iter().position(|a| a.0 == Item::Paint).unwrap();
        let (x, y) = centre(d.menu().app_row(paint));
        right_click(&mut d, x, y);
        let p = d.popup.unwrap();
        assert_eq!(p.target, Target::MenuApp(Item::Paint));
        assert_eq!(p.choices(), &[Choice::Open, Choice::Pin]);
        let (px, py) = centre(p.row(1));
        assert_eq!(click(&mut d, px, py, 0), Action::TaskbarChanged);
        assert!(d.bar.is_pinned(Item::Paint));
        assert!(d.menu_open, "the menu stays");
        right_click(&mut d, x, y);
        let p = d.popup.unwrap();
        let (px, py) = centre(p.row(0));
        assert_eq!(click(&mut d, px, py, 0), Action::Open(Item::Paint));
        assert!(!d.menu_open);
    }

    #[test]
    fn the_taskbar_menu_and_edit_mode() {
        let mut d = full();
        let v = volume_rect();
        right_click(&mut d, v.x - 30, v.y + 10);
        let p = d.popup.unwrap();
        assert_eq!(p.target, Target::Bar);
        assert_eq!(p.choices(), &[Choice::Edit, Choice::ShowDesktop]);
        let (px, py) = centre(p.row(0));
        click(&mut d, px, py, 0);
        assert!(d.editing);
        let e: EditBox = d.edit_box();
        // The taskbar goes to the top: windows move below it.
        let id = d.add(Owner::Jyu, Kind::Jyu, "jyu", 300, 200).unwrap();
        let (x, y) = centre(e.edge(1));
        assert_eq!(click(&mut d, x, y, 0), Action::TaskbarChanged);
        assert_eq!(d.bar.edge, Edge::Top);
        assert!(d.get(id).unwrap().frame.y >= d.layout().bar.bottom());
        assert!(d.editing, "still editing");
        // The slider.
        let e = d.edit_box();
        let t = e.track();
        d.pointer(t.x + t.w / 2, t.y + 5, false, false, 0);
        assert_eq!(d.pointer(t.x + t.w / 2, t.y + 5, true, false, 0), Action::None);
        assert_eq!(d.bar.size, 48);
        d.pointer(t.right() + 40, t.y + 5, true, false, 0);
        assert_eq!(d.bar.size, 64);
        assert_eq!(d.pointer(t.right() + 40, t.y + 5, false, false, 0), Action::TaskbarChanged);
        // Rounded corners.
        let e = d.edit_box();
        let (x, y) = centre(e.corners(1));
        assert_eq!(click(&mut d, x, y, 0), Action::TaskbarChanged);
        assert!(d.bar.rounded);
        let (x, y) = centre(e.done());
        assert_eq!(click(&mut d, x, y, 0), Action::None);
        assert!(!d.editing);
    }

    #[test]
    fn launchers_move_and_go_in_edit_mode() {
        let mut d = full();
        d.set_editing(true);
        let l = d.layout();
        let (x0, y0) = centre(l.launcher(0));
        let (x2, _) = centre(l.launcher(2));
        d.pointer(x0, y0, true, false, 0);
        d.pointer(x2, y0, true, false, 0);
        assert_eq!(d.pointer(x2, y0, false, false, 0), Action::TaskbarChanged);
        assert_eq!(d.bar.pinned()[..3], [Item::Files, Item::Paint, Item::Jyu]);
        assert_eq!(right_click(&mut d, x0, y0), Action::TaskbarChanged);
        assert_eq!(d.bar.pinned()[0], Item::Paint);
        // A click away ends edit mode.
        click(&mut d, 600, 300, 0);
        assert!(!d.editing);
    }

    #[test]
    fn auto_hide() {
        let mut d = full();
        let mut c = d.bar;
        c.visibility = Visibility::AutoHide;
        d.set_bar(c);
        d.take_damage();
        d.pointer(600, 300, false, false, 0);
        assert!(!d.shown());
        let (bx, by) = centre(arcane_button());
        assert_eq!(click(&mut d, bx, by, 0), Action::None);
        assert!(!d.menu_open, "a hidden taskbar is not clicked");
        d.pointer(bx, h() - 1, false, false, 0);
        assert!(d.shown(), "the edge brings it out");
        assert!(!d.take_damage().is_empty());
        click(&mut d, bx, by, 0);
        assert!(d.menu_open);
        d.pointer(600, 300, false, false, 0);
        assert!(d.shown(), "the menu keeps it out");
        click(&mut d, 600, 300, 0);
        assert!(!d.menu_open && !d.shown());
        // Windows may use the whole screen.
        let id = d.add(Owner::Jyu, Kind::Jyu, "jyu", 300, 200).unwrap();
        let f = d.get(id).unwrap().frame;
        d.pointer(f.x + 30, f.y + 10, true, false, 0);
        d.pointer(f.x + 30, h() + 500, true, false, 0);
        d.pointer(f.x + 30, h() + 500, false, false, 0);
        assert_eq!(d.get(id).unwrap().frame.y, h() - TITLE_H - 2);
    }

    #[test]
    fn dodge_windows() {
        let mut d = full();
        let mut c = d.bar;
        c.visibility = Visibility::Dodge;
        d.set_bar(c);
        assert!(d.shown());
        let id = d.add(Owner::Jyu, Kind::Jyu, "jyu", 300, 200).unwrap();
        assert!(d.shown(), "the window is above it");
        let f = d.get(id).unwrap().frame;
        d.pointer(f.x + 30, f.y + 10, true, false, 0);
        d.pointer(f.x + 30, h() - 100, true, false, 0);
        d.pointer(f.x + 30, h() - 100, false, false, 0);
        assert!(!d.shown(), "the window covers it");
        d.minimize(id);
        assert!(d.shown());
    }

    #[test]
    fn every_edge_works() {
        for edge in [Edge::Top, Edge::Left, Edge::Right] {
            let mut d = full();
            let mut c = d.bar;
            c.edge = edge;
            d.set_bar(c);
            let (bx, by) = centre(d.layout().arcane);
            click(&mut d, bx, by, 0);
            assert!(d.menu_open, "{edge:?}");
            let m = d.menu();
            assert!(m.0.intersect(d.layout().bar).is_empty());
            let (x, y) = centre(m.app_row(1));
            assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Jyu), "{edge:?}");
            let id = d.add(Owner::Jyu, Kind::Jyu, "jyu", 300, 200).unwrap();
            let f = d.get(id).unwrap().frame;
            assert!(f.intersect(d.layout().bar).is_empty(), "{edge:?}: {f:?}");
            let (x, y) = centre(d.layout().launcher(0));
            click(&mut d, x, y, 0);
            assert!(d.get(id).unwrap().minimized, "{edge:?}");
        }
    }
}

#[test]
fn a_window_can_be_retitled_and_resized() {
    let mut d = d0();
    let id = d.add(Owner::Task(3), Kind::App, "one", 200, 100).unwrap();
    let at = d.get(id).unwrap().frame;
    d.take_damage();
    d.set_title(id, "two");
    assert_eq!(d.get(id).unwrap().title.as_str(), "two");
    assert!(!d.take_damage().is_empty());
    assert_eq!(d.resize(id, 300, 150), Some((300, 150)));
    let w = d.get(id).unwrap();
    assert_eq!((w.content().w, w.content().h), (300, 150));
    assert_eq!((w.frame.x, w.frame.y), (at.x, at.y));
    // Never past what the screen holds, never under the minimum.
    let (bw, bh) = d.resize(id, 100_000, 100_000).unwrap();
    assert!(bw < super::w() && bh < super::h());
    assert_eq!(d.resize(id, 1, 1), Some((APP_MIN_W, APP_MIN_H)));
    assert_eq!(d.resize(999, 10, 10), None);
}

#[test]
fn an_answer_is_not_for_a_window_that_just_came_up() {
    let mut f = Front::default();
    f.is(Some(1), false, 1000);
    assert!(!f.too_soon(1000), "programs that are not kept apart");
    // The application's window, the question over it, and again after the
    // application covered the question.
    f.is(Some(2), true, 2000);
    f.is(Some(3), true, 5000);
    assert!(f.too_soon(5600) && !f.too_soon(5700));
    f.is(Some(2), true, 6000);
    f.is(Some(3), true, 9000);
    f.is(Some(3), true, 9500);
    assert!(f.too_soon(9600) && !f.too_soon(9700));
    // What was below an application's window.
    f.is(Some(2), true, 10000);
    f.is(Some(1), false, 11000);
    assert!(f.too_soon(11100));
}

#[test]
fn late_windows_come_in_front_once_and_only_from_jyu() {
    let mut f = LateFront::default();
    assert!(!f.allow(7, false), "another window has the keys");
    assert!(f.allow(7, true));
    assert!(!f.allow(7, true), "once: a program cannot keep taking the keys back");
    assert!(!f.allow(0, true), "no program");
    for g in 8..16 {
        assert!(f.allow(g, true));
    }
    assert!(f.allow(7, true), "eight programs later, the oldest turn is forgotten");
    // What was started from the desktop, wherever the keys are: once, and
    // not over what the user went on to do.
    assert!(!f.awaited(0) && !f.awaited(20));
    f.launched(20);
    assert!(!f.awaited(21) && f.awaited(20) && !f.awaited(20));
    f.launched(20);
    f.busy();
    assert!(!f.awaited(20));
}

#[test]
fn a_window_fills_the_screen_and_comes_back() {
    let mut d = d0();
    let id = d.add(Owner::Task(3), Kind::App, "edit", 400, 300).unwrap();
    let before = d.get(id).unwrap().frame;
    let max = |d: &Desktop| centre(d.get(id).unwrap().buttons()[1]);
    let (x, y) = max(&d);
    assert_eq!(click(&mut d, x, y, 1000), Action::None, "it did not say it can");
    d.set_sizable(id);
    let Action::Size { id: got, w: fw, h: fh, full: true } = click(&mut d, x, y, 5000) else { panic!() };
    assert!(got == id && fw > 1200 && fh > 700 && d.asked(id) == Some((fw, fh)));
    assert_eq!(d.get(id).unwrap().frame, before, "until its owner follows");
    assert_eq!(d.resize(id, fw, fh), Some((fw, fh)));
    let f = d.get(id).unwrap().frame;
    assert_eq!((f.x, f.y, f.w), (0, 0, w()));
    assert_eq!(d.asked(id), None);
    // Two clicks on the title: back where it was.
    assert_eq!(click(&mut d, 300, 10, 9000), Action::None);
    assert_eq!(click(&mut d, 300, 10, 9800), Action::None, "too slow");
    assert_eq!(click(&mut d, 300, 10, 10000), Action::Size { id, w: 400, h: 300, full: false });
    d.resize(id, 400, 300);
    assert_eq!(d.get(id).unwrap().frame, before);
    // One that takes a slightly smaller size goes there too, and comes back.
    let (x, y) = max(&d);
    assert_eq!(click(&mut d, x, y, 20000), Action::Size { id, w: fw, h: fh, full: true });
    d.resize(id, fw - 6, fh - 6);
    let f = d.get(id).unwrap().frame;
    assert_eq!((f.x, f.y, f.w), (0, 0, w() - 6));
    let (x, y) = max(&d);
    assert_eq!(click(&mut d, x, y, 30000), Action::Size { id, w: 400, h: 300, full: false });
    d.resize(id, 400, 300);
    assert_eq!(d.get(id).unwrap().frame, before);
}

#[test]
fn listed_programs_are_in_the_menu_and_on_the_taskbar() {
    use crate::launchers::tests::{file, load};
    let names: Vec<_> = (0..10).map(|i| format!("org.app{i}")).collect();
    let files: Vec<_> = names.iter().map(|n| (n.as_str(), file(n, "flat run x"))).collect();
    let files: Vec<_> = files.iter().map(|(n, f)| (*n, f.as_str())).collect();
    let mut d = Desktop::new();
    let alone = d.menu().0;
    load(&files);
    d.listed_changed();
    assert_eq!((alone.w, d.menu().0.w), (MENU_W + LIST_W, MENU_W + 2 * LIST_W), "a column more");
    // arcane's own, then the programs; the second column too.
    let (x, y) = centre(d.layout().arcane);
    for (row, item) in [(0, Item::Store), (3, Item::Calc), (14, listed(14).unwrap())] {
        click(&mut d, x, y, 0);
        let (x, y) = centre(d.menu().listed_row(row));
        assert_eq!(click(&mut d, x, y, 0), Action::Open(item));
        assert!(!d.menu_open);
    }
    // Pinned from its right-click menu, and written down by its name.
    let last = listed(14).unwrap();
    click(&mut d, x, y, 0);
    let (x, y) = centre(d.menu().listed_row(14));
    right_click(&mut d, x, y);
    let (x, y) = centre(d.popup.unwrap().row(1));
    assert_eq!(click(&mut d, x, y, 0), Action::TaskbarChanged);
    let mut out = [0; taskbar::FILE_MAX];
    let n = d.bar.write(&mut out);
    assert!(Config::parse(&out[..n]).is_pinned(last));
    assert!(core::str::from_utf8(&out[..n]).unwrap().contains(" settings org.app9\n"));
    // Its window is its launcher's, until its file is gone.
    let Item::Listed(l) = last else { panic!() };
    let id = d.add(Owner::Task(5), Kind::Listed(l), "x", 200, 200).unwrap();
    assert_eq!(d.slots().as_slice().len(), 7);
    assert_eq!(d.slot_windows(Slot::App(last)).count(), 1);
    load(&files[..9]);
    assert!(d.listed_changed(), "pinned no more");
    assert_eq!(d.slots().as_slice()[6], Slot::Window(id));
    assert!(!d.listed_changed());
}

#[test]
fn what_is_installed_fits_every_screen_and_edge() {
    use crate::launchers::tests::{file, load};
    let names: Vec<_> = (0..36).map(|i| format!("org.app{i}")).collect();
    let files: Vec<_> = names.iter().map(|n| (n.as_str(), file(n, "flat run x"))).collect();
    load(&files.iter().map(|(n, f)| (*n, f.as_str())).collect::<Vec<_>>());
    for (w, h) in [(MIN_W as i32, MIN_H as i32), (W, H)] {
        set_size(w, h);
        for (edge, _) in taskbar::EDGES {
            let mut d = Desktop::new();
            d.bar.edge = edge;
            let m = d.menu();
            assert!(m.0.w > MENU_W && m.0.intersect(d.work()) == m.0, "{w} {edge:?}");
            for i in 0..=36 {
                let r = m.listed_row(i);
                assert!(r.is_empty() || (r.intersect(m.0) == r && r.bottom() <= m.footer().y), "{w} {edge:?} {i}");
            }
        }
    }
    set_size(W, H);
}

#[test]
fn another_screen_size() {
    let mut d = Desktop::new();
    let a = d.add(Owner::Jyu, Kind::Jyu, "a", 700, 500).unwrap();
    let b = d.add(Owner::Jyu, Kind::Jyu, "b", 300, 200).unwrap();
    d.set_sizable(a);
    let Action::Size { w: fw, h: fh, .. } = d.toggle_full(a) else { panic!() };
    d.resize(a, fw, fh);
    d.pointer = (1279, 799);
    set_size(800, 600);
    let asks = d.screen_changed();
    let screen = Rect::new(0, 0, 800, 600);
    assert_eq!(d.pointer, (799, 599));
    for id in [a, b] {
        let f = d.get(id).unwrap().frame;
        assert!(f.x >= 0 && f.y >= 0 && f.intersect(screen).w >= f.w.min(800) - 1, "{f:?}");
    }
    let mut asks = asks.into_iter().flatten();
    let Some(Action::Size { id, w, h, full: true }) = asks.next() else { panic!() };
    assert!(id == a && w < 800 && h < 600 && asks.next().is_none(), "the small one keeps its size");
    // It fills the new screen, and its place before is one there.
    d.resize(a, w, h);
    let Action::Size { w, h, .. } = d.toggle_full(a) else { panic!() };
    assert!(w <= 800 && h < 600);
    set_size(1280, 800);
}

#[test]
fn windows_take_halves_and_quarters() {
    let mut d = d0();
    let id = d.add(Owner::Task(1), Kind::Files, "files", 500, 300).unwrap();
    let before = d.get(id).unwrap().frame;
    let work = d.work();
    let (hw, hh) = (work.w / 2, work.h / 2);
    assert_eq!(d.snap(-1, 0), Action::None, "it cannot be drawn at another size");
    d.set_sizable(id);
    // The owner follows, and it is there.
    fn go(d: &mut Desktop, id: u32, a: Action) -> Rect {
        if let Action::Size { w, h, .. } = a {
            d.resize(id, w, h);
        }
        d.get(id).unwrap().frame
    }
    let left = Rect::new(work.x, work.y, hw, work.h);
    let a = d.snap(-1, 0);
    assert_eq!(go(&mut d, id, a), left);
    let a = d.snap(0, 1);
    assert_eq!(go(&mut d, id, a), Rect::new(work.x, work.y + hh, hw, work.h - hh));
    // The same size elsewhere: it moves without its owner.
    assert_eq!(d.snap(1, 0), Action::None);
    assert_eq!(d.get(id).unwrap().frame, Rect::new(work.x + hw, work.y + hh, work.w - hw, work.h - hh));
    let a = d.snap(0, -1);
    assert_eq!(go(&mut d, id, a), Rect::new(work.x + hw, work.y, work.w - hw, work.h));
    d.snap(0, -1);
    let a = d.snap(0, -1);
    assert_eq!(go(&mut d, id, a), work);
    let a = d.snap(0, 1);
    assert_eq!(go(&mut d, id, a), before);
    assert_eq!(d.snap(0, 1), Action::None);

    // Dragged by the title: the preview, then there; away from an edge none.
    let (tx, ty) = (before.x + 100, before.y + 8);
    d.pointer(tx, ty, true, false, 5000);
    assert_eq!(d.preview(), None);
    d.pointer(2, 400, true, false, 5010);
    assert_eq!(d.preview(), Some(left));
    d.pointer(2, 10, true, false, 5020);
    assert_eq!(d.preview(), Some(Rect::new(work.x, work.y, hw, hh)));
    d.pointer(300, 200, true, false, 5030);
    assert_eq!(d.preview(), None);
    d.pointer(2, 400, true, false, 5040);
    let a = d.pointer(2, 400, false, false, 5050);
    assert_eq!((go(&mut d, id, a), d.preview()), (left, None));
    let a = d.toggle_full(id);
    assert_eq!(go(&mut d, id, a), before, "back to where it was dragged from");
    let a = d.snap(-1, 0);
    go(&mut d, id, a);
    // A click on its title leaves it there; dragged off, it has its size back.
    d.pointer(200, left.y + 8, true, false, 9000);
    d.pointer(203, left.y + 8, true, false, 9010);
    assert_eq!(d.pointer(203, left.y + 8, false, false, 9020), Action::None);
    assert_eq!(d.get(id).unwrap().frame, left);
    d.pointer(200, left.y + 8, true, false, 12000);
    d.pointer(400, 200, true, false, 12010);
    let a = d.pointer(400, 200, false, false, 12020);
    let f = go(&mut d, id, a);
    assert!((f.w, f.h) == (before.w, before.h) && f.x < 400 && f.right() > 400 && f.y == 192, "{f:?}");
}

#[test]
fn several_desktops() {
    let mut d = d0();
    let a = d.add(Owner::Task(1), Kind::Files, "files", 300, 200).unwrap();
    let b = d.add(Owner::Task(2), Kind::Edit, "edit", 300, 200).unwrap();
    d.take_damage();
    d.show_desk(1);
    assert_eq!((d.focused(), d.desks()), (None, [true, false, false, false]));
    assert_eq!(d.take_damage().all(), Rect::new(0, 0, W, H));
    let c = d.get(b).unwrap().content();
    assert_eq!(d.pointer(c.x + 5, c.y + 5, true, false, 0), Action::None, "it is not here");
    d.pointer(c.x + 5, c.y + 5, false, false, 0);
    d.next_window(1);
    assert_eq!(d.focused(), None, "Alt+Tab stays here");
    // One that opens is here; one behind it does not get the keys, though
    // others are over it in the order.
    let e = d.add(Owner::Task(3), Kind::App, "x", 300, 200).unwrap();
    d.show_desk(0);
    assert_eq!(d.focused(), Some(b));
    let behind = d.add_behind(Owner::Task(4), Kind::App, "y", 300, 200).unwrap();
    assert_eq!((d.focused(), d.get(behind).unwrap().desk), (Some(b), 0));
    // The window goes there and the user too; what is raised is gone to.
    d.send_to_desk(1);
    assert_eq!((d.desk, d.focused(), d.desks()), (1, Some(b), [true, true, false, false]));
    d.raise(a);
    assert_eq!((d.desk, d.focused()), (0, Some(a)));
    // The dock takes the one that is here first.
    d.show_desk(1);
    d.remove(b);
    assert_eq!(d.focused(), Some(e));
    let t = d.get(e).unwrap().title_bar();
    d.pointer(t.x + 60, t.y + 5, true, false, 9);
    d.show_desk(2);
    assert_eq!(d.focused(), Some(e), "held by its title, it comes too");
    d.show_desk(DESKS);
    assert_eq!(d.desk, 2);
}

#[test]
fn the_small_desktops_of_the_bar() {
    let mut d = d0();
    let l = d.layout();
    let a = d.add(Owner::Task(1), Kind::Files, "files", 300, 200).unwrap();
    assert!(d.take_damage().all().bottom() > l.desks.y, "a window came");
    d.take_damage();
    let t = d.get(a).unwrap().title_bar();
    d.pointer(t.x + 60, t.y + 5, true, false, 0);
    d.take_damage();
    d.pointer(t.x + 50, t.y + 5, true, false, 1);
    assert!(d.take_damage().all().right() >= l.desks.right(), "it moves there too");
    d.pointer(t.x + 50, t.y + 5, false, false, 2);
    d.take_damage();
    let third = l.desk(2);
    d.pointer(third.x + 5, third.y + 5, true, false, 9);
    assert_eq!((d.desk, d.focused()), (2, None));
    d.pointer(third.x + 5, third.y + 5, false, false, 10);
    assert_eq!(d.pointer(third.x + 5, third.y + 5, false, true, 11), Action::Overview, "the right button: all of them, large");
}

#[test]
fn something_dragged_goes_where_it_is_let_go_of() {
    let mut d = d0();
    let from = d.add(Owner::Task(1), Kind::Files, "files", 300, 200).unwrap();
    let to = d.add(Owner::Task(2), Kind::Edit, "edit", 300, 200).unwrap();
    let (a, b) = (d.get(from).unwrap().content(), d.get(to).unwrap().content());
    assert!(!d.carry(from), "no button is down");
    d.pointer(a.x + 5, a.y + 5, true, false, 0);
    assert!(!d.carry(to), "not in this window");
    assert!(d.carry(from) && d.carries());
    assert_eq!(d.pointer(b.right() - 9, b.bottom() - 9, true, false, 1), Action::Over(Some((to, b.w - 9, b.h - 9))));
    // One that came since then, over the other.
    let new = d.add(Owner::Task(3), Kind::App, "trap", 500, 400).unwrap();
    assert_eq!(d.pointer(b.right() - 10, b.bottom() - 9, true, false, 2), Action::Over(None));
    d.remove(new);
    assert_eq!(d.pointer(b.right() - 9, b.bottom() - 9, false, false, 3), Action::Drop(Some((to, b.w - 9, b.h - 9)), None));
    assert!(!d.carries() && !d.carry(from));
    // On a launcher.
    d.pointer(a.x + 5, a.y + 5, true, false, 4);
    d.carry(from);
    let i = d.slots().as_slice().iter().position(|s| *s == Slot::App(Item::Edit)).unwrap();
    let (x, y) = centre(d.layout().launcher(i));
    d.pointer(x, y, true, false, 5);
    assert_eq!(d.pointer(x, y, false, false, 6), Action::Drop(None, Some(Item::Edit)));
    // Escape: the button that is still down is no click.
    d.pointer(a.x + 5, a.y + 5, true, false, 7);
    d.carry(from);
    d.uncarry();
    assert_eq!(d.pointer(a.x + 9, a.y + 5, true, false, 8), Action::None);
    assert_eq!(d.pointer(a.x + 9, a.y + 5, false, false, 9), Action::Move { id: from, x: 9, y: 5 });
}

#[test]
fn escape_closes_what_is_open() {
    let mut d = Desktop::new();
    d.set_menu(true);
    d.set_popup(Some(Popup::new(Target::Bar, &[Choice::Edit], None)));
    d.dismiss();
    assert!(d.menu_open && d.popup.is_none());
    d.dismiss();
    assert!(!d.menu_open);
}

#[test]
fn the_menu_by_keys() {
    let mut d = full();
    d.toggle_menu();
    let mut go = |keys: &[Key]| {
        keys.iter().for_each(|&k| _ = d.menu_key(k));
        d.hover
    };
    assert_eq!(go(&[]), Some(Row::App(0)));
    assert_eq!(go(&[Key::Up, Key::Down, Key::Down]), Some(Row::App(2)));
    // Beside it, down past the end, and back.
    assert_eq!(go(&[Key::Right]), Some(Row::Listed(2)));
    assert_eq!(go(&[Key::PageDown, Key::Down, Key::Down, Key::Down, Key::Down]), Some(Row::Listed(MORE.len() - 1)));
    assert_eq!(go(&[Key::Left]), Some(Row::App(4)));
    assert_eq!(go(&[Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, Key::Down]), Some(Row::Restart));
    assert_eq!(go(&[Key::Right, Key::Right]), Some(Row::ShutDown));
    assert_eq!(go(&[Key::Left, Key::Left, Key::Left, Key::Up]), Some(Row::Place(1)));
    assert_eq!(d.menu_key(Key::Enter), Action::Open(Item::System));
    assert!(!d.menu_open);
    d.toggle_menu();
    d.toggle_menu();
    assert!(!d.menu_open);
}
