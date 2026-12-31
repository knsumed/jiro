use super::*;

/// The taskbar with every widget, as most tests here were written for.
pub fn full() -> Config {
    let mut c = Config::new();
    c.volume = true;
    c.show_desktop = true;
    c
}

fn text(c: &Config) -> String {
    let mut out = [0u8; FILE_MAX];
    let n = c.write(&mut out);
    String::from_utf8(out[..n].to_vec()).unwrap()
}

#[test]
fn the_default_taskbar() {
    let c = Config::new();
    assert!(c.label && c.clock && !c.volume && !c.show_desktop, "slim: the arcane button, launchers and the clock");
    assert_eq!(c.edge, Edge::Bottom);
    assert_eq!(c.size, 36);
    assert_eq!(c.visibility, Visibility::Always);
    assert!(!c.centred && !c.rounded);
    assert_eq!(c.pinned(), &[Item::Jyu, Item::Files, Item::Paint, Item::Edit, Item::Browser, Item::Settings]);
    assert_eq!(
        text(&c),
        "taskbar 1\nedge bottom\nsize 36\nvisibility always\nlaunchers left\nwidgets label clock\n\
         pinned jyu files paint edit browser settings\ncorners square\n"
    );
    assert_eq!(Config::parse(text(&full()).as_bytes()), full());
}

#[test]
fn written_then_read_back() {
    let mut c = full();
    c.edge = Edge::Left;
    c.size = 48;
    c.visibility = Visibility::AutoHide;
    c.centred = true;
    c.rounded = true;
    c.clock = false;
    c.label = false;
    c.unpin(Item::Files);
    c.move_pinned(0, 2);
    assert_eq!(Config::parse(text(&c).as_bytes()), c);
    for v in [Visibility::Always, Visibility::Dodge] {
        c.visibility = v;
        assert_eq!(Config::parse(text(&c).as_bytes()), c);
    }
}

#[test]
fn a_bad_file_keeps_the_defaults() {
    assert_eq!(Config::parse(b""), Config::new());
    assert_eq!(Config::parse(b"edge top\n"), Config::new(), "no first line");
    assert_eq!(Config::parse(&[0xff, 0xfe, 0x00]), Config::new());
    let c = Config::parse(b"taskbar 1\nedge sideways\nsize 900\nvisibility maybe\nlaunchers up\ncorners soft\nfoo bar\n");
    assert_eq!(c.edge, Edge::Bottom);
    assert_eq!(c.size, MAX_SIZE, "clamped");
    assert_eq!(c.visibility, Visibility::Always);
    assert!(!c.centred && !c.rounded);
    let c = Config::parse(b"taskbar 1\nsize -4\npinned jyu jyu nothing home paint\n");
    assert_eq!(c.size, MIN_SIZE);
    assert_eq!(c.pinned(), &[Item::Jyu, Item::Paint], "apps only, once each");
    let long = [b'a'; 4000];
    assert_eq!(Config::parse(&long), Config::new());
}

#[test]
fn pin_unpin_move() {
    let mut c = full();
    assert!(!c.pin(Item::Jyu), "already there");
    assert!(!c.pin(Item::Home), "not an app");
    assert!(c.unpin(Item::Paint));
    assert!(!c.unpin(Item::Paint));
    assert!(!c.is_pinned(Item::Paint));
    assert!(c.pin(Item::Paint));
    assert_eq!(c.pinned().last(), Some(&Item::Paint));
    c.move_pinned(5, 0);
    assert_eq!(c.pinned()[..2], [Item::Paint, Item::Jyu]);
    c.move_pinned(0, 3);
    assert_eq!(c.pinned()[..4], [Item::Jyu, Item::Files, Item::Edit, Item::Paint]);
    c.move_pinned(0, 99);
    assert_eq!(c.pinned()[0], Item::Jyu, "out of range: nothing");
    for item in APPS.map(|a| a.0) {
        c.unpin(item);
    }
    assert!(c.pinned().is_empty());
    assert!(text(&c).contains("\npinned\n"));
}

#[test]
fn the_bottom_layout_matches_the_mockup() {
    let c = full();
    let l = layout(&c, 1280, 800, true, 7);
    assert_eq!(l.bar, Rect::new(0, 764, 1280, 36));
    assert_eq!(l.line(), Rect::new(0, 764, 1280, 1));
    assert_eq!(l.arcane, Rect::new(0, 765, 88, 35));
    assert_eq!(l.launcher(0), Rect::new(94, 765, 36, 35));
    assert_eq!(l.launcher(1).x, 94 + 38);
    assert_eq!(l.show_desktop, Some(Rect::new(1270, 765, 10, 35)));
    assert_eq!(l.clock, Some(Rect::new(942, 765, 104, 35)));
    assert_eq!(l.volume, Some(Rect::new(898, 765, 44, 35)));
    assert_eq!((l.desk(0), l.desk(3)), (Rect::new(1046, 765, 56, 35), Rect::new(1214, 765, 56, 35)));
    assert_eq!(l.work, Rect::new(0, 0, 1280, 764));
    assert_eq!(l.mark(l.launcher(0), false), Rect::new(94 + 12, 796, 12, 2));
    assert_eq!(l.mark(l.launcher(0), true).w, 20);
    assert_eq!(l.menu(400, 300), Rect::new(0, 464, 400, 300));
}

#[test]
fn widgets_can_go() {
    let mut c = full();
    c.label = false;
    c.volume = false;
    c.clock = false;
    c.show_desktop = false;
    let l = layout(&c, 1280, 800, true, 1);
    assert_eq!(l.arcane.w, ARCANE_W_SHORT);
    assert_eq!(l.launcher(0).x, 50);
    assert_eq!((l.volume, l.clock, l.show_desktop), (None, None, None));
}

#[test]
fn launchers_that_do_not_fit_are_left_out() {
    let l = layout(&full(), 800, 600, true, 30);
    let last = (0..30).rev().find(|&i| !l.launcher(i).is_empty()).unwrap();
    assert!(l.launcher(last).right() <= l.volume.unwrap().x);
    assert!(l.launcher(last + 1).is_empty());
}

#[test]
fn centred_launchers() {
    let mut c = full();
    c.centred = true;
    let l = layout(&c, 1280, 800, true, 3);
    let row = l.launcher(2).right() - l.launcher(0).x;
    assert_eq!(l.launcher(0).x, (1280 - row) / 2);
    // Many launchers start after the button all the same.
    let l = layout(&c, 800, 600, true, 30);
    assert_eq!(l.launcher(0).x, ARCANE_W + FIRST_GAP);
}

#[test]
fn every_edge() {
    let mut c = full();
    c.size = 48;
    for (edge, bar, work) in [
        (Edge::Bottom, Rect::new(0, 752, 1280, 48), Rect::new(0, 0, 1280, 752)),
        (Edge::Top, Rect::new(0, 0, 1280, 48), Rect::new(0, 48, 1280, 752)),
        (Edge::Left, Rect::new(0, 0, 48, 800), Rect::new(48, 0, 1232, 800)),
        (Edge::Right, Rect::new(1232, 0, 48, 800), Rect::new(0, 0, 1232, 800)),
    ] {
        c.edge = edge;
        let l = layout(&c, 1280, 800, true, 3);
        assert_eq!((l.bar, l.work), (bar, work), "{edge:?}");
        assert!(bar.contains(l.line().x, l.line().y));
        let inner = l.inner();
        for r in [l.arcane, l.launcher(0), l.launcher(2), l.volume.unwrap(), l.clock.unwrap(), l.show_desktop.unwrap()] {
            assert_eq!(r.intersect(inner), r, "{edge:?}: {r:?} inside the taskbar");
            assert!(r.intersect(l.line()).is_empty());
        }
        assert!(l.launcher(0).intersect(l.arcane).is_empty());
        let m = l.menu(400, 300);
        assert!(m.intersect(bar).is_empty(), "{edge:?}: the menu is beside the taskbar");
        assert_eq!(m.intersect(Rect::new(0, 0, 1280, 800)), m);
        let e = l.edit_box();
        assert!(e.intersect(bar).is_empty() && e.right() <= 1280 && e.bottom() <= 800, "{edge:?}");
        let mark = l.mark(l.launcher(1), true);
        assert_eq!(mark.intersect(inner), mark);
        if edge.vertical() {
            assert_eq!(l.arcane.h, ARCANE_H_VERTICAL);
            assert_eq!(l.launcher(0).h, LAUNCHER);
            assert_eq!(l.show_desktop.unwrap().bottom(), 800);
        }
    }
}

#[test]
fn hidden_taskbars() {
    let mut c = full();
    c.visibility = Visibility::AutoHide;
    let l = layout(&c, 1280, 800, false, 0);
    assert!(!l.shown);
    assert_eq!(l.visible(), Rect::new(0, 798, 1280, 2));
    assert_eq!(l.work, Rect::new(0, 0, 1280, 800), "windows may use the whole screen");
    assert!(layout(&c, 1280, 800, true, 0).shown);
    c.edge = Edge::Right;
    assert_eq!(layout(&c, 1280, 800, false, 0).visible(), Rect::new(1278, 0, 2, 800));
    c.visibility = Visibility::Always;
    assert!(layout(&c, 1280, 800, false, 0).shown, "always visible");
}

#[test]
fn the_edit_box_controls() {
    let mut c = full();
    let l = layout(&c, 1280, 800, true, 0);
    let e = EditBox(l.edit_box());
    assert_eq!(e.0.bottom(), 764);
    assert_eq!(e.0.w, 600);
    let centre = |r: Rect| (r.x + r.w / 2, r.y + r.h / 2);
    let mut seen = Vec::new();
    let mut rects = Vec::new();
    for i in 0..4 {
        rects.push(e.edge(i));
        rects.push(e.widget(i));
    }
    for i in 0..3 {
        rects.push(e.visibility(i));
    }
    for i in 0..2 {
        rects.push(e.align(i));
        rects.push(e.corners(i));
    }
    rects.extend([e.track(), e.done(), e.more()]);
    for r in &rects {
        assert_eq!(r.intersect(e.0), *r, "{r:?} inside the box");
        let (x, y) = centre(*r);
        let hit = e.control_at(x, y).unwrap();
        assert!(!seen.contains(&hit), "{hit:?} twice");
        seen.push(hit);
    }
    assert_eq!(seen.len(), rects.len());
    assert_eq!(e.control_at(e.0.x + 4, e.0.y + 4), None);
    let (x, y) = centre(e.edge(1));
    assert_eq!(e.control_at(x, y), Some(Control::Edge(Edge::Top)));
    let (x, y) = centre(e.corners(1));
    assert!(c.set(e.control_at(x, y).unwrap()));
    assert!(c.rounded);
    assert!(!c.set(Control::Rounded(true)), "no change");
    assert!(c.set(Control::Clock) && !c.clock);
    let t = e.track();
    assert_eq!(e.size_at(t.x - 50), MIN_SIZE);
    assert_eq!(e.size_at(t.right() + 50), MAX_SIZE);
    assert_eq!(e.size_at(t.x + t.w / 2), 48);
}

#[test]
fn a_file_cut_in_a_character_keeps_its_start() {
    let mut text = b"taskbar 1\nedge top\ncorners rounded\n".to_vec();
    // é cut by the read's end.
    text.extend_from_slice(&[0xc3]);
    let c = Config::parse(&text);
    assert_eq!(c.edge, Edge::Top);
    assert!(c.rounded);
}

#[test]
fn the_browser_keeps_its_name_in_the_file() {
    let c = Config::parse(b"taskbar 1\npinned zen terminal\n");
    assert_eq!(c.pinned(), &[Item::Browser, Item::Jyu]);
    let mut out = [0u8; FILE_MAX];
    let n = c.write(&mut out);
    let text = core::str::from_utf8(&out[..n]).unwrap();
    assert!(text.contains("pinned browser jyu"), "{text}");
    // Pinned from the store too, before it was arcane's own.
    let c = Config::parse(b"taskbar 1\npinned browser app.zen_browser.zen terminal\n");
    assert_eq!(c.pinned(), &[Item::Browser, Item::Jyu]);
}
