use super::*;
use crate::appearance::set_glass;

fn leak(n: usize) -> &'static mut [Color] {
    Box::leak(vec![0; n].into_boxed_slice())
}

pub(crate) fn assets() -> Assets {
    let n = (w() * h()) as usize;
    let icons = ICON_NAMES.map(|name| {
        let file = std::fs::read(format!("../root{ICONS}{name}.icon")).unwrap();
        Icon::read(&file, leak(crate::icon::ICON * crate::icon::ICON)).expect(name)
    });
    let file = std::fs::read(format!("../root{PICTURE}")).unwrap();
    let i = crate::image::info(&file).unwrap();
    let mut full = vec![0; (i.w * i.h) as usize];
    crate::image::decode(&file, &i, &mut vec![0; i.scratch], &mut full).unwrap();
    let px = leak(n);
    crate::image::cover(&full, i.w, i.h, px, w() as u32, h() as u32);
    let mut a = Assets::load();
    let sections = std::fs::read(format!("../root{SECTIONS_FILE}")).unwrap().leak();
    assert_eq!(sections.len(), crate::settings::draw::ICONS_LEN);
    a.kit = Some(Kit { icons, sections });
    a.backdrop = Some(Backdrop { login: false, accent: 0, smooth: true, px });
    a
}

/// Something for windows to show: jyu a line of text, which
/// `n` changes, others stripes.
fn content(a: &Assets, n: u32, win: &Window, c: &mut Canvas) {
    let r = win.content();
    if win.kind == Kind::Jyu {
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
        for r in d.take_damage().iter() {
            let mut c = Canvas::new(&mut self.px, w() as usize, h() as usize);
            c.set_clip(r);
            draw(&mut c, d, &self.a, &STATUS, &mut |w, c| content(&self.a, self.n, w, c));
        }
    }

    /// The same drawn at once, from nothing.
    fn whole(&self, d: &mut Desktop) -> Vec<Color> {
        let mut px = vec![0x123456; (w() * h()) as usize];
        let all = Rect::new(0, 0, w(), h());
        d.damage(all);
        d.take_damage();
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
    let id = d.add(Owner::Jyu, Kind::Jyu, "terminal — jsh", 664, 440).unwrap();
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
    let mut all = vec![jyu, app];
    for k in 0..8 {
        let id = d.add(Owner::Task(2), Kind::App, "another", 300 + 60 * k, 200).unwrap();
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
                // The rose, or a launcher's own menu.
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
        }
    }
}

#[test]
fn typing_in_jyu_draws_only_the_text() {
    let (mut d, mut s) = start();
    s.follow(&mut d);
    let jyu = d.focused().unwrap();
    d.take_damage();
    d.content_changed(jyu, Rect::new(10, 10, 80, 16));
    let cells = d.take_damage().all();
    assert_eq!((cells.w, cells.h), (80, 16));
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
    let row = d.menu().app_row(1);
    d.pointer(row.x + 40, row.y + 5, false, false, 2);
    let changed = d.take_damage().all();
    assert!(changed.h < 80, "{changed:?}");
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
    d.restyle(false);
    assert_eq!(size(&d), (320, 240));
}

#[test]
fn the_taskbar_fits_and_answers() {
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
            assert!(l.bar.intersect(l.work).is_empty());
            for i in 0..d.slots().as_slice().len() {
                let r = l.launcher(i);
                assert_eq!(r.intersect(l.bar), r, "launcher {i} {edge:?}");
                if r.is_empty() {
                    continue;
                }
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
    d.add(Owner::Task(1), Kind::App, "a program", 320, 240);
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
