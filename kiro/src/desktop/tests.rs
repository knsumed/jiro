use super::*;

fn click(d: &mut Desktop, x: i32, y: i32, now: u64) -> Action {
    d.pointer(x, y, false, now);
    let a = d.pointer(x, y, true, now);
    d.pointer(x, y, false, now);
    a
}

fn centre(r: Rect) -> (i32, i32) {
    (r.x + r.w / 2, r.y + r.h / 2)
}

fn two() -> (Desktop, u32, u32) {
    let mut d = Desktop::new();
    let a = d.add(Owner::Jyu, Kind::Jyu, "jyu — jsh", 664, 441).unwrap();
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
    d.pointer(x, y, true, 0);
    d.pointer(x + 50, y + 20, true, 0);
    d.pointer(x + 100, y + 50, true, 0);
    d.pointer(x + 100, y + 50, false, 0);
    assert_eq!(d.get(a).unwrap().frame, before.offset(100, 50));
    let damage = d.take_damage();
    assert!(damage.intersect(before) == before && damage.intersect(before.offset(100, 50)) == before.offset(100, 50));
    // Released: moving no longer drags.
    d.pointer(10, 10, false, 0);
    assert_eq!(d.get(a).unwrap().frame, before.offset(100, 50));
}

#[test]
fn a_dragged_window_keeps_its_title_bar_on_screen() {
    let (mut d, a, _) = two();
    let f = d.get(a).unwrap().frame;
    d.pointer(f.x + 200, f.y + 10, true, 0);
    d.pointer(-5000, -5000, true, 0);
    let f = d.get(a).unwrap().frame;
    assert!(f.right() >= KEEP_VISIBLE, "{f:?}");
    assert_eq!(f.y, 0);
    d.pointer(5000, 5000, true, 0);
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
    let (r, _) = d.task_buttons().find(|(_, w)| w.id == b).unwrap();
    click(&mut d, centre(r).0, centre(r).1, 0);
    assert!(!d.get(b).unwrap().minimized);
    assert_eq!(d.focused(), Some(b));
    // The button of the focused window minimizes it.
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
    assert_eq!(d.pointer(c.x + 3, c.y + 7, true, 0), Action::Click { id: b, x: 3, y: 7 });
    assert_eq!(d.pointer(c.x + 4, c.y + 9, true, 0), Action::DragTo { id: b, x: 4, y: 9 });
    assert_eq!(d.pointer(c.x - 20, c.y + 9, true, 0), Action::None, "outside the content");
    assert_eq!(d.pointer(c.x + 5, c.y + 9, false, 0), Action::None, "released");
    assert_eq!(d.pointer(c.x + 6, c.y + 9, false, 0), Action::None);
    // A press outside does not draw when moved inside.
    d.pointer(5, 5, true, 0);
    assert_eq!(d.pointer(c.x + 6, c.y + 9, true, 0), Action::None);
}

#[test]
fn the_jiro_button_toggles_the_menu() {
    let (mut d, _, _) = two();
    let (x, y) = centre(jiro_button());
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
    let (bx, by) = centre(jiro_button());
    click(&mut d, bx, by, 0);
    let paint = APPS.iter().position(|a| a.0 == Item::Paint).unwrap();
    let (x, y) = centre(app_row(paint));
    assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Paint));
    assert!(!d.menu_open);
    click(&mut d, bx, by, 0);
    let (x, y) = centre(app_row(0));
    assert_eq!(click(&mut d, x, y, 0), Action::None, "files is not there yet");
    assert!(d.menu_open, "a grey row leaves the menu open");
    let (x, y) = centre(place_row(0));
    assert_eq!(click(&mut d, x, y, 0), Action::Open(Item::Home));
    click(&mut d, bx, by, 0);
    let (x, y) = centre(footer_buttons()[1]);
    assert_eq!(click(&mut d, x, y, 0), Action::ShutDown);
    click(&mut d, bx, by, 0);
    let (x, y) = centre(footer_buttons()[0]);
    assert_eq!(click(&mut d, x, y, 0), Action::Restart);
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
    let (bx, by) = centre(jiro_button());
    click(&mut d, bx, by, 0);
    d.take_damage();
    let (x, y) = centre(app_row(1));
    d.pointer(x, y, false, 0);
    assert_eq!(d.hover, Some(Row::App(1)));
    assert_eq!(d.take_damage(), app_row(1));
}

#[test]
fn a_double_click_on_an_icon_opens_it() {
    let (mut d, _, _) = two();
    let jyu = ICONS.iter().position(|i| i.0 == Item::Jyu).unwrap();
    let (x, y) = centre(icon_rect(jyu));
    assert_eq!(click(&mut d, x, y, 1000), Action::None);
    assert_eq!(d.selected_icon, Some(jyu));
    assert_eq!(click(&mut d, x, y, 1300), Action::Open(Item::Jyu));
    // Too slow: two single clicks.
    assert_eq!(click(&mut d, x, y, 5000), Action::None);
    assert_eq!(click(&mut d, x, y, 5600), Action::None);
}

#[test]
fn show_desktop_minimizes_everything() {
    let (mut d, _, _) = two();
    let (x, y) = centre(show_desktop_button());
    click(&mut d, x, y, 0);
    assert_eq!(d.focused(), None);
}

#[test]
fn at_most_eight_windows() {
    let mut d = Desktop::new();
    for i in 0..MAX_WINDOWS as u32 {
        assert!(d.add(Owner::Task(i), Kind::App, "x", 50, 50).is_some());
    }
    assert!(d.add(Owner::Task(99), Kind::App, "x", 50, 50).is_none());
    d.remove(3);
    assert!(d.add(Owner::Task(99), Kind::App, "x", 50, 50).is_some());
}

#[test]
fn the_pointer_stays_on_screen() {
    let mut d = Desktop::new();
    d.pointer(-10, 5000, false, 0);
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
    d.pointer(f.x + 30, f.y + 10, true, 0);
    d.remove(b);
    d.pointer(f.x + 60, f.y + 40, true, 0);
    d.pointer(f.x + 60, f.y + 40, false, 0);
}

#[test]
fn a_window_added_behind_does_not_take_the_keys() {
    let mut d = Desktop::new();
    let a = d.add(Owner::Jyu, Kind::Jyu, "jyu — jsh", 664, 441).unwrap();
    let b = d.add_behind(Owner::Task(7), Kind::App, "sneaky", 200, 100).unwrap();
    assert_eq!(d.focused(), Some(a));
    d.raise(b);
    assert_eq!(d.focused(), Some(b));
}

#[test]
fn a_title_stays_in_its_title_bar() {
    let mut d = Desktop::new();
    let id = d.add(Owner::Task(1), Kind::App, "a long title for a window!", 120, 50).unwrap();
    let w = *d.get(id).unwrap();
    let t = w.title_text();
    assert!(t.x >= w.frame.x && t.right() <= w.buttons()[0].x);
    assert!(w.buttons()[0].x > w.frame.x + 22);
}

#[test]
fn taskbar_buttons_stop_before_the_volume() {
    let mut d = Desktop::new();
    for i in 0..7 {
        d.add(Owner::Task(i), Kind::App, "a long title for a window!", 120, 50).unwrap();
    }
    let v = volume_rect();
    for (r, _) in d.task_buttons() {
        assert!(r.right() <= v.x, "{:?} reaches the volume at {}", r, v.x);
        assert!(r.w > 20);
    }
}

#[test]
fn screens_are_used_whole_within_limits() {
    assert_eq!(fit(1280, 800), Some((1280, 800)));
    assert_eq!(fit(1920, 1080), Some((1920, 1080)));
    assert_eq!(fit(5120, 2880), Some((3840, 2400)));
    assert_eq!(fit(640, 480), None);
}

#[test]
fn the_desktop_follows_the_screen() {
    set_size(1920, 1080);
    let d = Desktop::new();
    assert_eq!(taskbar(), Rect::new(0, 1044, 1920, 36));
    assert_eq!(show_desktop_button().right(), 1920);
    assert!(clock_rect().right() <= 1920 && clock_rect().x > 1600);
    assert_eq!(menu_rect().bottom(), 1044);
    assert_eq!(d.pointer, (960, 540));
    set_size(W, H);
}
