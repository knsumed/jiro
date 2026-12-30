use super::*;
use crate::appearance::set_glass;
use crate::gfx::Region;

fn leak(n: usize) -> &'static mut [Color] {
    Box::leak(vec![0; n].into_boxed_slice())
}

pub(crate) fn assets() -> Assets {
    let n = (w() * h()) as usize;
    let icons = ICON_NAMES.map(|name| {
        let file = std::fs::read(format!("../root{ICONS}{name}.icon")).unwrap();
        Icon::read(&file, leak(glass::ICON * glass::ICON)).expect(name)
    });
    let file = std::fs::read(format!("../root{PICTURE}")).unwrap();
    let i = crate::image::info(&file).unwrap();
    let mut full = vec![0; (i.w * i.h) as usize];
    crate::image::decode(&file, &i, &mut vec![0; i.scratch], &mut full).unwrap();
    let px = leak(n);
    crate::image::cover(&full, i.w, i.h, px, w() as u32, h() as u32);
    let mut a = Assets::load();
    a.kit = Some(Kit::new(icons, leak(glass::scratch_len(w(), h())), leak(ROOMS * n)));
    a.backdrop = Some(Backdrop { login: false, accent: 0, smooth: true, px });
    a
}

/// Something for windows to show: jyu a line of text on its glass, which
/// `n` changes, others stripes.
fn content(a: &Assets, n: u32, win: &Window, c: &mut Canvas) {
    let r = win.content();
    if win.clear {
        c.text(r.x + 10, r.y + 10, if n % 2 == 0 { "jsh> ls" } else { "jsh> cat" }, WHITE, &a.font);
        c.fill_alpha(Rect::new(r.x, r.y + 60, 90, r.h - 60), WHITE, 30);
    } else {
        for k in 0..r.h / 20 + 1 {
            c.fill(Rect::new(r.x, r.y + k * 20, r.w, 20).intersect(r), if k % 2 == 0 { 0xf4efe6 } else { 0xe2d6c4 });
        }
    }
}

struct Screen {
    px: Vec<Color>,
    a: Assets,
    n: u32,
}

const STATUS: Status = Status { time: "14:32", date: "2026-12-24", volume: 70, news: false, list: false, control: false };

impl Screen {
    /// What ui.rs does when something changed.
    fn follow(&mut self, d: &mut Desktop) {
        let (damage, cells) = (d.take_damage(), d.take_cells());
        let k = self.a.kit.as_ref().unwrap();
        k.follow(d);
        let grow = |r| d.grow(r, &[], |w| k.keeps(w), |r| k.lays(r));
        let mut grown = Region::EMPTY;
        damage.iter().chain(cells.iter()).for_each(|r| grown.add(grow(r)));
        for r in grown.iter() {
            for part in d.parts(grow(r), grow, |w| k.keeps(w)) {
                let mut c = Canvas::new(&mut self.px, w() as usize, h() as usize);
                c.set_clip(part);
                draw(&mut c, d, &self.a, &STATUS, &mut |w, c| content(&self.a, self.n, w, c));
            }
        }
    }

    /// The same drawn at once, from nothing.
    fn whole(&self, d: &mut Desktop) -> Vec<Color> {
        let mut px = vec![0x123456; (w() * h()) as usize];
        let all = Rect::new(0, 0, w(), h());
        d.damage(all);
        d.take_damage();
        self.a.kit.as_ref().unwrap().follow(d);
        draw(&mut Canvas::new(&mut px, w() as usize, h() as usize), d, &self.a, &STATUS, &mut |w, c| content(&self.a, self.n, w, c));
        px
    }

    fn same(&self, d: &mut Desktop, when: &str) {
        let whole = self.whole(d);
        if let Some(i) = (0..whole.len()).find(|&i| whole[i] != self.px[i]) {
            let (x, y) = (i as i32 % w(), i as i32 / w());
            panic!("{when}: {x},{y} is {:06x}, not {:06x}", self.px[i], whole[i]);
        }
    }
}

fn start() -> (Desktop, Screen) {
    let mut d = Desktop::new();
    let id = d.add(Owner::Jyu, Kind::Jyu, "jyu — jsh", 664, 440).unwrap();
    d.set_sizable(id);
    d.restyle(true);
    let s = Screen { px: vec![0; (w() * h()) as usize], a: assets(), n: 0 };
    (d, s)
}

#[test]
fn what_changed_is_drawn_as_the_whole_would_be() {
    let (mut d, mut s) = start();
    d.damage(Rect::new(0, 0, w(), h()));
    s.follow(&mut d);
    s.same(&mut d, "the start");
    let jyu = d.focused().unwrap();
    let app = d.add(Owner::Task(1), Kind::App, "a program", 320, 240).unwrap();
    // Clear ones, one more than are kept.
    let mut all = vec![jyu, app];
    for k in 0..KEPT as i32 {
        let id = d.add(Owner::Task(2), Kind::App, "clear", 300 + 60 * k, 200).unwrap();
        d.set_clear(id);
        all.push(id);
    }
    let mut seed = 0x2545_F491u32;
    let mut next = |n: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % n as u32) as i32
    };
    for step in 0..400 {
        let what = next(16);
        match what {
            0 => {
                s.n += 1;
                all.iter().filter(|&&id| id != app).for_each(|&id| d.content_changed(id, Rect::new(10, 10, 80, 16)));
            }
            1 => d.content_changed(app, Rect::new(next(200), next(200), 50, 30)),
            2 => {
                let r = d.clock_rect();
                d.damage(r);
            }
            3 => d.raise(all[next(all.len() as i32) as usize]),
            4 => {
                let l = d.layout();
                let r = l.launcher(next(6) as usize);
                d.pointer(r.x + 5, r.y + 5, false, false, step);
            }
            5 => {
                // The rose, or the dock's own menu.
                let l = d.layout();
                let (r, right) = if next(2) == 0 { (l.arcane, false) } else { (l.launcher(2), true) };
                d.pointer(r.x + 9, r.y + 9, !right, right, step);
                d.pointer(r.x + 9, r.y + 9, false, false, step);
            }
            // Over the rows of what is open.
            6..=8 => {
                let r = d.popup.map(|p| p.rect).or(d.menu_open.then(|| d.menu().0)).unwrap_or(d.layout().bar);
                for _ in 0..3 {
                    d.pointer(r.x + next(r.w), r.y + next(r.h), false, false, step);
                }
            }
            // Away, back, another name, a new size, a new one.
            9 => {
                let id = all[next(all.len() as i32) as usize];
                d.minimize(id);
                if next(2) == 0 {
                    s.follow(&mut d);
                    d.raise(id);
                }
            }
            10 => d.set_title(all[next(all.len() as i32) as usize], ["one", "another"][next(2) as usize]),
            11 => {
                let id = all[next(all.len() as i32) as usize];
                d.resize(id, 200 + next(300), 150 + next(200));
            }
            12 => {
                let at = 2 + next(all.len() as i32 - 2) as usize;
                d.remove(all[at]);
                all[at] = if next(2) == 0 { d.add_behind(Owner::Task(2), Kind::App, "new", 280, 200) } else { d.add(Owner::Task(2), Kind::App, "new", 280, 200) }.unwrap();
                d.set_clear(all[at]);
            }
            _ => {
                // A window by its title, anywhere, then off to somewhere.
                let id = all[next(all.len() as i32) as usize];
                let t = d.get(id).unwrap().title_text();
                d.pointer(t.x + t.w / 2, t.y + 9, false, false, step);
                d.pointer(t.x + t.w / 2, t.y + 9, true, false, step);
                s.follow(&mut d);
                d.pointer(next(w()), next(h()), true, false, step);
                d.pointer(next(w()), next(h()), false, false, step);
            }
        }
        s.follow(&mut d);
        if step % 3 == 0 {
            s.same(&mut d, &format!("step {step}, {what}"));
            // `whole` keeps jyu's glass of its own drawing, the same one.
        }
    }
}

#[test]
fn typing_in_jyu_draws_only_the_text() {
    let (mut d, mut s) = start();
    s.follow(&mut d);
    let jyu = d.focused().unwrap();
    d.content_changed(jyu, Rect::new(10, 10, 80, 16));
    let cells = d.take_cells().all();
    assert_eq!((cells.w, cells.h), (80, 16));
    let w = *d.get(jyu).unwrap();
    let k = s.a.kit.as_ref().unwrap();
    k.follow(&mut d);
    assert!(k.keeps(&w));
    assert_eq!(d.grow(cells, &[], |w| k.keeps(w), |r| k.lays(r)), cells);
    assert_eq!(d.grow(cells, &[], |_| false, |_| false), w.frame);
    set_glass(false);
}

#[test]
fn a_change_leaves_the_glass_under_it() {
    let (mut d, mut s) = start();
    let low = d.focused().unwrap();
    let mid = d.add(Owner::Task(1), Kind::App, "a", 320, 240).unwrap();
    let top = d.add(Owner::Task(2), Kind::App, "b", 320, 240).unwrap();
    for id in [mid, top] {
        d.set_clear(id);
    }
    s.follow(&mut d);
    let mut left = |what: &str, act: &mut dyn FnMut(&mut Desktop), want: [bool; 3]| {
        act(&mut d);
        d.take_damage();
        let k = s.a.kit.as_ref().unwrap();
        k.follow(&mut d);
        assert_eq!([low, mid, top].map(|id| k.keeps(d.get(id).unwrap())), want, "{what}");
        s.follow(&mut d);
        d.damage(Rect::new(0, 0, w(), h()));
        s.follow(&mut d);
    };
    left("a menu", &mut |d| d.set_menu(true), [true; 3]);
    left("the lower of two in front", &mut |d| d.raise(mid), [true, false, false]);
    left("dragged", &mut |d| d.resize(mid, 300, 200).map(|_| ()).unwrap(), [true, false, true]);
    left("away", &mut |d| d.minimize(mid), [true, false, false]);
    set_glass(false);
}

/// Alt+Tab there and back: the glass of both is the one drawn before,
/// unless what is under it changed since.
#[test]
fn alt_tab_finds_the_glass_drawn_before() {
    let (mut d, mut s) = start();
    let jyu = d.focused().unwrap();
    let app = d.add(Owner::Task(1), Kind::App, "a", 700, 500).unwrap();
    d.set_clear(app);
    d.damage(Rect::new(0, 0, w(), h()));
    let mut tab = |back: bool, change: &mut dyn FnMut(&mut Desktop, &mut Screen), want: [bool; 2]| {
        d.next_window(back as usize);
        change(&mut d, &mut s);
        d.take_damage();
        let k = s.a.kit.as_ref().unwrap();
        k.follow(&mut d);
        assert_eq!([jyu, app].map(|id| k.keeps(d.get(id).unwrap())), want);
        // Nothing of it is drawn yet.
        d.changed_from(MAX_WINDOWS, Rect::new(0, 0, w(), h()));
        s.follow(&mut d);
        assert_eq!([jyu, app].map(|id| s.a.kit.as_ref().unwrap().keeps(d.get(id).unwrap())), [true; 2]);
        let px = s.px.clone();
        let (mut fresh, whole) = (d.clone(), s.a.kit.replace(assets().kit.unwrap()));
        assert!(px == s.whole(&mut fresh), "not as drawn at once");
        s.a.kit = whole;
    };
    let nothing = &mut |_: &mut Desktop, _: &mut Screen| {};
    tab(false, nothing, [false; 2]);
    tab(true, nothing, [false; 2]);
    for _ in 0..3 {
        tab(true, nothing, [true; 2]);
    }
    // jyu is under the other again, with another line, then another name.
    let mut typed = |d: &mut Desktop, s: &mut Screen| {
        s.n += 1;
        d.content_changed(jyu, Rect::new(10, 10, 80, 16));
    };
    tab(true, &mut typed, [true; 2]);
    tab(true, nothing, [true, false]);
    tab(true, &mut |d, _| d.set_title(app, "b"), [false, true]);
    tab(true, &mut |d, _| d.damage(Rect::new(300, 200, 9, 9)), [false; 2]);
    set_glass(false);
}

/// Sheets that come and go while the dock stays find room each time.
#[test]
fn a_menu_is_kept_each_time_it_opens() {
    let (mut d, mut s) = start();
    let r = d.layout().arcane;
    for i in 0..12 {
        for down in [true, false] {
            d.pointer(r.x + 9, r.y + 9, down, false, i);
        }
        s.follow(&mut d);
        let k = s.a.kit.as_ref().unwrap();
        assert!(k.lays(d.layout().bar) && k.lays(d.menu().0) == d.menu_open, "{i}");
    }
    set_glass(false);
}

#[test]
fn a_menu_under_the_pointer_draws_only_its_rows() {
    let (mut d, mut s) = start();
    s.follow(&mut d);
    let r = d.layout().arcane;
    d.pointer(r.x + 9, r.y + 9, true, false, 1);
    d.pointer(r.x + 9, r.y + 9, false, false, 1);
    s.follow(&mut d);
    let k = s.a.kit.as_ref().unwrap();
    let (menu, bar) = (d.menu(), d.layout().bar);
    assert!(k.lays(menu.0) && k.lays(bar));
    let row = menu.app_row(1);
    d.pointer(row.x + 40, row.y + 5, false, false, 2);
    assert!(d.take_damage().is_empty());
    let changed = d.take_cells().all();
    k.follow(&mut d);
    assert!(k.lays(menu.0));
    let clip = d.grow(changed, &[], |w| k.keeps(w), |r| k.lays(r));
    assert!(clip.h < 80, "{clip:?}");
    // What changes behind it does away with its glass.
    d.content_changed(d.focused().unwrap(), Rect::new(0, 0, 600, 300));
    k.follow(&mut d);
    assert!(!k.lays(menu.0) && k.lays(bar));
    set_glass(false);
}

#[test]
fn windows_keep_their_content_when_the_look_changes() {
    let mut d = Desktop::new();
    let id = d.add(Owner::Task(1), Kind::App, "a program", 320, 240).unwrap();
    let size = |d: &Desktop| (d.get(id).unwrap().content().w, d.get(id).unwrap().content().h);
    assert_eq!(size(&d), (320, 240));
    d.restyle(true);
    assert_eq!(size(&d), (320, 240));
    assert!(d.get(id).unwrap().frame.y >= crate::taskbar::TOP_H);
    let [min, max, close] = d.get(id).unwrap().buttons();
    assert!(close.x < min.x && min.x < max.x);
    d.restyle(false);
    assert_eq!(size(&d), (320, 240));
}

#[test]
fn the_dock_fits_and_answers() {
    set_glass(true);
    for edge in crate::taskbar::EDGES.map(|e| e.0) {
        for (sw, sh) in [(800, 600), (1280, 800), (3840, 2160)] {
            set_size(sw, sh);
            let mut d = Desktop::new();
            let mut c = d.bar;
            c.edge = edge;
            c.size = 64;
            c.volume = true;
            c.show_desktop = true;
            d.set_bar(c);
            for k in 0..MAX_WINDOWS {
                d.add(Owner::Task(k as u32), Kind::App, "x", 200, 100);
            }
            let l = d.layout();
            let screen = Rect::new(0, 0, sw, sh);
            assert_eq!(l.bar.intersect(screen), l.bar, "{edge:?} {sw}x{sh}");
            assert!(l.bar.intersect(l.work).is_empty() && l.top.intersect(l.work).is_empty());
            for i in 0..d.slots().as_slice().len() {
                let r = l.launcher(i);
                assert_eq!(r.intersect(l.bar.inset(8)), r, "launcher {i} {edge:?}");
                let t = l.tip(i, 24);
                assert!(t.intersect(l.bar).is_empty() && t.intersect(screen) == t, "{t:?}");
            }
            let m = d.menu().0;
            assert_eq!(m.intersect(screen), m);
            // A click on the first launcher opens its app.
            let r = l.launcher(0);
            d.pointer(r.x + 3, r.y + 3, false, false, 1);
            assert_eq!(d.pointer(r.x + 3, r.y + 3, true, false, 2), Action::Open(Item::Jyu));
        }
    }
    set_size(W, H);
    set_glass(false);
}

/// `ARCANE_SHOT=file.ppm cargo test --lib a_picture`: to look at.
#[test]
fn a_picture() {
    let Ok(to) = std::env::var("ARCANE_SHOT") else { return };
    let (mut d, s) = start();
    let id = d.add(Owner::Task(1), Kind::App, "a program", 320, 240).unwrap();
    d.set_clear(id);
    let r = d.layout().arcane;
    d.pointer(r.x + 9, r.y + 9, true, false, 1);
    d.pointer(r.x + 60, r.y + 170, false, false, 2);
    let t = std::time::Instant::now();
    let px = s.whole(&mut d);
    println!("all of it: {:?}", t.elapsed());
    let mut out = format!("P6 {} {} 255\n", w(), h()).into_bytes();
    out.extend(px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
    std::fs::write(to, out).unwrap();
}

/// How long drawing takes: `cargo test --release glass_speed -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn glass_speed() {
    let (mut d, mut s) = start();
    let mut time = |what: &str, n: i32, s: &mut Screen, act: &mut dyn FnMut(&mut Desktop, i32)| {
        let mut worst = 0;
        let mut all = 0;
        for i in 0..n {
            act(&mut d, i);
            let t = std::time::Instant::now();
            s.follow(&mut d);
            let us = t.elapsed().as_micros();
            (all, worst) = (all + us, worst.max(us));
        }
        println!("glass: {what}: {} us, {worst} at worst", all / n as u128);
    };
    time("the whole screen", 20, &mut s, &mut |d, _| d.damage(Rect::new(0, 0, w(), h())));
    time("a line typed in jyu", 50, &mut s, &mut |d, _| {
        let id = d.focused().unwrap();
        d.content_changed(id, Rect::new(10, 10, 400, 16));
    });
    let mut at = (0, 0);
    time("a window dragged", 60, &mut s, &mut |d, i| {
        if i == 0 {
            let t = d.get(d.focused().unwrap()).unwrap().title_text();
            at = (t.x + t.w / 2, t.y + 9);
            d.pointer(at.0, at.1, false, false, 0);
        }
        d.pointer(at.0 + i * 3, at.1 + i * 2, true, false, i as u64);
    });
}

#[test]
fn a_preview_under_a_sheet_changes_its_glass() {
    let (mut d, mut s) = start();
    s.follow(&mut d);
    let k = s.a.kit.as_ref().unwrap();
    let bar = d.layout().bar;
    let holds = |d: &Desktop| d.sheet_holds(bar);
    assert!(k.lays(bar) && holds(&d));
    d.preview_changed((0, 0));
    let over = d.part((0, 0)).intersect(bar);
    assert_eq!(holds(&d), over.is_empty());
    let r = Rect::new(w() - 320, 60, 300, 80);
    assert!(!d.sheet_holds(r));
    set_glass(false);
}
