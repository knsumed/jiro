use super::*;
use crate::appearance::{RED, JINX};
use crate::desktop::draw::Assets;
use crate::gfx::Canvas;
use crate::keyboard::Key;
use crate::mouse::gestures::TASTE;
use crate::wifi::station::{Near, State, Why};
use crate::wifi::Security;

const DRIVERS: [Driver; 3] = [("display", "GOP framebuffer", true), ("sound", "AC'97", false), ("wi-fi", "", false)];

const fn near(name: &[u8], signal: i8, security: Security, known: bool, used: bool) -> Near {
    match crate::wifi::Name::new(name) {
        Some(name) => Near { name, signal, channel: 6, security, known, used },
        None => panic!(),
    }
}

const NEAR: [Near; 5] = [
    near(b"home", -52, Security::Wpa3, true, true),
    near(b"caf\xC3\xA9 with a name of 32 bytes!!", -60, Security::Wpa2, false, false),
    near(b"station", -70, Security::Open, false, false),
    near(b"office", -88, Security::Other, false, false),
    near(b"parents", wifi::NOT_NEAR, Security::Wpa2, true, false),
];
const AIR: wifi::Air = wifi::Air { lack: None, state: State::Online, with: Some((NEAR[0].name, -52)), protection: "WPA3", near: &NEAR, ..wifi::Air::NONE };

fn facts() -> Facts<'static> {
    Facts {
        screen: (1280, 800),
        display: "GOP framebuffer",
        modes: &[],
        monitor: "",
        hz: 0,
        uefi: true,
        drivers: &DRIVERS,
        sound: Some("AC'97 · intel 82801AA"),
        user: "pao",
        cpu: "QEMU Virtual CPU",
        memory_used: 42 << 20,
        memory_total: 512 << 20,
        disk: "ata0",
        health: "good · 35 °C",
        disk_used: 3 << 20,
        disk_total: 64 << 20,
        uptime_ms: 754_000,
        power: Default::default(),
        suspend: (true, true),
    }
}

struct World {
    look: Look,
    bar: Config,
    pictures: Vec<Name>,
    services: Vec<Service>,
    open: Vec<Open>,
    printers: Vec<Printer>,
    chosen: usize,
    facts: Facts<'static>,
    bluetooth: Option<crate::bt::host::View>,
}

impl World {
    fn new() -> World {
        let svc = |n: &str, running| Service { name: Name::new(n), running, at_boot: running, state: if running { "running" } else { "stopped" } };
        World {
            look: Look::new(),
            bar: Config::new(),
            pictures: vec![Name::new("sea.png"), Name::new("hills.jpg")],
            services: vec![svc("clock", true), svc("logger", false)],
            open: vec![Open { port: 22, to: Name::EMPTY }, Open { port: 8000, to: Name::new("/arcane/linux/usr/bin/python3.12") }],
            printers: Vec::new(),
            chosen: 0,
            facts: facts(),
            bluetooth: None,
        }
    }

    fn view(&self) -> View<'_> {
        View {
            look: &self.look,
            bar: &self.bar,
            region: Region::new(),
            volume: 70,
            muted: false,
            now: DateTime { year: 2026, month: 12, day: 16, hour: 14, minute: 32, second: 0 },
            clock: (true, "set from the network"),
            wall: true,
            open: &self.open,
            n_open: self.open.len(),
            printers: &self.printers,
            chosen: self.chosen,
            asking: false,
            seers: &self.pictures,
            pictures: &self.pictures,
            services: &self.services,
            air: AIR,
            facts: &self.facts,
            sleep: Sleep::DEFAULT,
            touchpad: None,
            bluetooth: self.bluetooth.as_ref(),
            note: None,
        }
    }
}

fn centre(r: Rect) -> (i32, i32) {
    (r.x + r.w / 2, r.y + r.h / 2)
}

fn click(s: &mut Settings, w: &World, r: Rect) -> Effect {
    let (x, y) = centre(r);
    s.click(&w.view(), x, y)
}

#[test]
fn the_list_opens_each_section() {
    let w = World::new();
    let mut s = Settings::new();
    assert_eq!(s.section, Section::Appearance);
    for (i, (sec, _, _)) in SECTIONS.iter().enumerate() {
        assert_eq!(click(&mut s, &w, side_row(i)), Effect::Redraw);
        assert_eq!(s.section, *sec);
    }
    assert!(side_row(SECTIONS.len() - 1).bottom() <= MAIN_H, "all sections fit");
}

#[test]
fn accents_and_wallpapers() {
    let w = World::new();
    let mut s = Settings::new();
    assert_eq!(click(&mut s, &w, accent_swatch(0)), Effect::None, "rose is already the accent");
    let Effect::Look(l) = click(&mut s, &w, accent_swatch(5)) else { panic!() };
    assert_eq!(l.accent, 0x3a7bd5);
    let Effect::Look(l) = click(&mut s, &w, accent_swatch(1)) else { panic!() };
    assert_eq!(l.accent, RED, "arcane's first red is still there");
    assert_eq!(click(&mut s, &w, wall_thumb(0)), Effect::None, "arcane's picture is already the wallpaper");
    // The login's picture.
    assert_eq!(click(&mut s, &w, front_seg(0)), Effect::None);
    let Effect::Look(l) = click(&mut s, &w, front_seg(1)) else { panic!() };
    assert_eq!((l.login, l.wall), (crate::appearance::Front::Wall, Wall::Arcane));
    // The picture tile: the first picture, as none was chosen before.
    assert_eq!(click(&mut s, &w, wall_thumb(1)), Effect::Picture(0));
    assert_eq!(click(&mut s, &w, picture_row(1)), Effect::Picture(1));
    // Without pictures the tile does nothing.
    let mut empty = World::new();
    empty.pictures.clear();
    assert_eq!(click(&mut s, &empty, wall_thumb(1)), Effect::None);
    assert_eq!(click(&mut s, &empty, picture_row(0)), Effect::None);
    // A picture chosen before comes back.
    let mut back = World::new();
    back.look.set_picture("/arcane/home/pictures/sea.png");
    back.look.wall = Wall::Arcane;
    let Effect::Look(l) = click(&mut s, &back, wall_thumb(1)) else { panic!() };
    assert_eq!((l.wall, l.picture()), (Wall::Picture, "/arcane/home/pictures/sea.png"));
}

#[test]
fn the_taskbar_page() {
    let w = World::new();
    let mut s = Settings::new();
    s.open(Section::Taskbar);
    let Effect::Bar(b) = click(&mut s, &w, edge_seg(1)) else { panic!() };
    assert_eq!(b.edge, Edge::Top);
    assert_eq!(click(&mut s, &w, edge_seg(0)), Effect::None, "already at the bottom");
    let Effect::Bar(b) = click(&mut s, &w, visibility_row(1)) else { panic!() };
    assert_eq!(b.visibility, Visibility::AutoHide);
    let Effect::Bar(b) = click(&mut s, &w, align_seg(true)) else { panic!() };
    assert!(b.centred);
    let Effect::Bar(b) = click(&mut s, &w, widget_check(2)) else { panic!() };
    assert!(!b.clock);
    let Effect::Bar(b) = click(&mut s, &w, corners_seg(true)) else { panic!() };
    assert!(b.rounded);
    // The pinned list: down, up, unpin.
    let Effect::Bar(b) = click(&mut s, &w, pin_button(0, 1)) else { panic!() };
    assert_eq!(b.pinned()[..2], [crate::desktop::Item::Files, crate::desktop::Item::Jyu]);
    assert_eq!(click(&mut s, &w, pin_button(0, 0)), Effect::None, "the first goes no higher");
    let last = w.bar.pinned().len() - 1;
    assert_eq!(click(&mut s, &w, pin_button(last, 1)), Effect::None, "the last goes no lower");
    let Effect::Bar(b) = click(&mut s, &w, pin_button(2, 2)) else { panic!() };
    assert_eq!(b.pinned().len(), last);
    assert!(!b.is_pinned(crate::desktop::Item::Paint));
    assert_eq!(click(&mut s, &w, foot_button(RESET_W)), Effect::None, "already the default");
    assert!(pin_table(6).bottom() <= FOOT_Y, "six pinned apps fit");
}

#[test]
fn the_display_page() {
    let mut w = World::new();
    let mut s = Settings::new();
    s.open(Section::Display);
    assert_eq!(click(&mut s, &w, mode_button()), Effect::None, "only the firmware could");
    w.facts.modes = &[(800, 600), (1024, 768), (1280, 800)];
    let arrow = |right: bool| {
        let r = mode_selector();
        Rect::new(if right { r.right() - ARROW_W } else { r.x }, r.y, ARROW_W, r.h)
    };
    assert_eq!(click(&mut s, &w, mode_button()), Effect::None, "it has that one");
    assert_eq!(click(&mut s, &w, arrow(false)), Effect::Redraw);
    assert_eq!(s.mode(&w.facts), (1024, 768));
    assert_eq!(click(&mut s, &w, mode_button()), Effect::Screen(1024, 768));
    assert_eq!(s.mode(&w.facts), (1280, 800), "until jinxed did it");
    click(&mut s, &w, arrow(true));
    assert_eq!(s.mode(&w.facts), (800, 600), "round again");
    // One that is not offered any more.
    w.facts.modes = &[(1280, 800)];
    assert_eq!(s.mode(&w.facts), (1280, 800));
}

#[test]
fn sliders_follow_the_pointer() {
    let w = World::new();
    let mut s = Settings::new();
    s.open(Section::Taskbar);
    let t = size_track();
    let Effect::Bar(b) = s.click(&w.view(), t.right(), t.y + 5) else { panic!() };
    assert_eq!(b.size, MAX_SIZE);
    let Effect::Bar(b) = s.drag(&w.view(), t.x - 50) else { panic!() };
    assert_eq!(b.size, MIN_SIZE, "held past the end");
    s.release();
    assert_eq!(s.drag(&w.view(), t.right()), Effect::None, "let go");

    s.open(Section::Sound);
    let t = volume_track();
    assert_eq!(s.click(&w.view(), t.x + t.w / 2, t.y + 5), Effect::Volume(50));
    assert_eq!(s.drag(&w.view(), t.right() + 9), Effect::Volume(100));
    assert_eq!(click(&mut s, &w, mute_toggle()), Effect::Mute(true));
    assert_eq!(click(&mut s, &w, test_button()), Effect::TestSound);
    // No card: nothing to click.
    let mut quiet = World::new();
    quiet.facts.sound = None;
    assert_eq!(click(&mut s, &quiet, test_button()), Effect::None);
}

#[test]
fn keyboard_time_power_services() {
    let w = World::new();
    let mut s = Settings::new();
    s.open(Section::Keyboard);
    let r = selector(0);
    let Effect::Region(g) = s.click(&w.view(), r.right() - 5, r.y + 5) else { panic!() };
    assert_eq!(g.keyboard, Layout::Uk);
    let Effect::Region(g) = s.click(&w.view(), r.x + 5, r.y + 5) else { panic!() };
    assert_eq!(g.keyboard, Layout::Es, "round");
    assert_eq!(s.click(&w.view(), r.x + r.w / 2, r.y + 5), Effect::None);
    // The touchpad's rows, with one only.
    for (r, t) in [
        (speed_seg(2), Taste { speed: 2, ..TASTE }),
        (touch_toggle(0), Taste { tap: false, ..TASTE }),
        (touch_toggle(1), Taste { natural: false, ..TASTE }),
    ] {
        let (x, y) = centre(r);
        assert_eq!(s.click(&w.view(), x, y), Effect::None);
        assert_eq!(s.click(&View { touchpad: Some(TASTE), ..w.view() }, x, y), Effect::Touchpad(t));
    }
    s.open(Section::DateTime);
    let Effect::Region(g) = s.click(&w.view(), r.x + 5, r.y + 5) else { panic!() };
    assert_eq!(g.zone_name(), ZONES[ZONES.len() - 1].0);
    assert_eq!(click(&mut s, &w, clock_toggle()), Effect::Clock(false));
    s.open(Section::Power);
    assert_eq!(click(&mut s, &w, power_button(0)), Effect::Restart);
    assert_eq!(click(&mut s, &w, power_button(1)), Effect::ShutDown);
    assert_eq!(click(&mut s, &w, power_button(2)), Effect::Suspend);
    let mut to = Vec::new();
    for i in 1..5 {
        let r = selector(i);
        to.push(s.click(&w.view(), r.right() - 5, r.y + 5));
    }
    let d = Sleep::DEFAULT;
    assert_eq!(to, [Sleep { lid: false, ..d }, Sleep { button: true, ..d }, Sleep { battery: 30, ..d }, Sleep { mains: 5, ..d }].map(Effect::Sleep));
    s.open(Section::Services);
    assert_eq!(click(&mut s, &w, service_button(0)), Effect::Stop(Name::new("clock")));
    assert_eq!(click(&mut s, &w, service_button(1)), Effect::Start(Name::new("logger")));
    assert_eq!(click(&mut s, &w, service_button(2)), Effect::None, "no third service");
}

#[test]
fn a_password_half_typed_does_not_stay() {
    let mut s = Settings::new();
    s.open(Section::Account);
    s.password.key(crate::keyboard::Key::Char('x'), 0);
    assert_eq!(s.password.typed(), b"x");
    s.open(Section::About);
    assert!(s.password.is_empty());
}

#[test]
fn names_keep_whole_characters() {
    assert_eq!(Name::new("sea.png").as_str(), "sea.png");
    let long = "é".repeat(NAME_MAX);
    let n = Name::new(&long);
    assert_eq!(n.as_str().len(), NAME_MAX);
    assert!(n.as_str().chars().all(|c| c == 'é'));
}

#[test]
fn the_wifi_page() {
    let w = World::new();
    let mut s = Settings::new();
    s.open(Section::WiFi);
    assert_eq!(click(&mut s, &w, air_toggle()), Effect::Air(false));
    // The one in use is left, or forgotten.
    click(&mut s, &w, near_row(0));
    assert_eq!(click(&mut s, &w, join_button()), Effect::Leave);
    assert_eq!(click(&mut s, &w, forget_button()), Effect::Forget(NEAR[0].name));
    assert!(s.wifi.chosen.is_none());
    // One with a password, then one without.
    click(&mut s, &w, near_row(1));
    assert_eq!(click(&mut s, &w, forget_button()), Effect::None, "not known");
    "password".chars().for_each(|c| assert_eq!(s.wifi.key(Key::Char(c)), Some(Effect::Redraw)));
    assert!(matches!(click(&mut s, &w, join_button()), Effect::Join(n) if n.name == NEAR[1].name && n.secret.get() == b"password"));
    click(&mut s, &w, near_row(2));
    assert!(matches!(click(&mut s, &w, join_button()), Effect::Join(n) if n.name == NEAR[2].name && n.secret.get().is_empty()));
    assert_eq!(click(&mut s, &w, near_row(7)), Effect::None, "no such row");
    // A hidden one; and nothing half typed stays.
    click(&mut s, &w, foot_button(HIDDEN_W));
    assert_eq!(s.wifi.chosen, Some(wifi::Chosen::Hidden));
    s.open(Section::WiFi);
    assert_eq!(s.wifi.chosen, None);
    // Nothing to click without a card.
    let v = View { air: wifi::Air::NONE, ..w.view() };
    let (x, y) = centre(near_row(0));
    assert_eq!(s.click(&v, x, y), Effect::None);
}

#[test]
fn every_page_draws_inside_the_window() {
    let a = Assets::load();
    let w = World::new();
    let mut s = Settings::new();
    let (sw, sh) = (W as usize + 40, H as usize + 40);
    for (sec, _, _) in SECTIONS {
        s.open(sec);
        for _ in 0..crate::account::MAX_PASSWORD {
            s.password.key(crate::keyboard::Key::Char('x'), 0);
        }
        let mut px = vec![0x123456u32; sw * sh];
        let mut c = Canvas::new(&mut px, sw, sh);
        let o = Rect::new(20, 20, W, H);
        c.set_clip(o);
        draw::draw(&mut c, &a, &s, &w.view(), o);
        // Nothing outside the content; something drawn on the page.
        for y in 0..sh {
            for x in 0..sw {
                if !o.contains(x as i32, y as i32) {
                    assert_eq!(px[y * sw + x], 0x123456, "{sec:?} drew at {x},{y}");
                }
            }
        }
        // The title, big and bright, top left of the page.
        let mut lit = 0;
        for y in 0..32 {
            for x in 0..160 {
                let p = px[(o.y + PY + y) as usize * sw + (o.x + PX + x) as usize];
                lit += (p & 0x80_80_80 == 0x80_80_80) as usize;
            }
        }
        assert!(lit > 100, "{sec:?} has its title: {lit}");
    }
}

#[test]
fn the_accent_is_on_the_chosen_section() {
    let a = Assets::load();
    let w = World::new();
    let mut s = Settings::new();
    s.open(SECTIONS[SECTIONS.len() - 1].0);
    let mut px = vec![0u32; (W * H) as usize];
    let mut c = Canvas::new(&mut px, W as usize, H as usize);
    draw::draw(&mut c, &a, &s, &w.view(), Rect::new(0, 0, W, H));
    let row = side_row(SECTIONS.len() - 1);
    assert_eq!(c.get(row.right() - 20, row.y + 15), JINX);
    assert_eq!(c.get(row.x + 2, row.y + 2), crate::desktop::draw::HOVER);
}

#[test]
fn printers_are_chosen_and_typed() {
    let (mut s, mut w) = (Settings::new(), World::new());
    s.open(Section::Printers);
    let on = |s: &mut Settings, w: &World, r: Rect| click(s, w, r);
    assert_eq!(on(&mut s, &w, printer_button(1)), Effect::Printer(Printing::Search));
    assert_eq!(on(&mut s, &w, printer_button(2)), Effect::None);
    assert_eq!(on(&mut s, &w, service_button(0)), Effect::None);
    (w.printers, w.chosen) = (vec![Printer::typed("10.0.2.2").unwrap(); 3], 2);
    assert_eq!(on(&mut s, &w, printer_button(2)), Effect::Printer(Printing::Test));
    assert_eq!(on(&mut s, &w, service_button(1)), Effect::Printer(Printing::Remove(1)));
    assert_eq!(on(&mut s, &w, service_button(2)), Effect::Printer(Printing::Add(2)));
    assert_eq!(on(&mut s, &w, use_button(1)), Effect::Printer(Printing::Use(1)));
    assert_eq!((on(&mut s, &w, use_button(0)), on(&mut s, &w, use_button(2))), (Effect::None, Effect::None));
    assert_eq!(s.address_key(Key::Enter), Effect::None);
    "10.0é.2.\t3".chars().for_each(|c| drop(s.address_key(Key::Char(c))));
    s.address_key(Key::Backspace);
    assert_eq!(s.address.get(), "10.0.2.");
    assert_eq!(s.address_key(Key::Enter), Effect::Printer(Printing::Typed));
}

#[test]
fn a_program_is_kept_from_the_camera() {
    let (mut s, w) = (Settings::new(), World::new());
    s.open(Section::Privacy);
    assert!(!w.pictures.is_empty());
    for i in 0..w.pictures.len() {
        assert_eq!(click(&mut s, &w, service_button(i)), Effect::Blind(i));
    }
    assert_eq!(click(&mut s, &w, service_button(w.pictures.len())), Effect::None);
}

#[test]
fn the_firewall_is_turned_off_and_ports_are_closed() {
    let (mut s, w) = (Settings::new(), World::new());
    s.open(Section::Network);
    assert_eq!(click(&mut s, &w, wall_toggle()), Effect::Wall(false));
    assert_eq!(click(&mut s, &w, open_button(1)), Effect::Forbid(1));
    assert_eq!(click(&mut s, &w, open_button(2)), Effect::None);
}

#[test]
fn every_section_has_its_icon() {
    let icons = include_bytes!("../../assets/settings.icons");
    let (small, large) = (24 * 24 * 4, 48 * 48 * 4);
    assert_eq!(icons.len(), SECTIONS.len() * (small + large));
    // Never more colour than coverage; no two the same.
    assert!(icons.chunks_exact(4).all(|p| p[..3].iter().all(|&v| v <= p[3])));
    let all: Vec<&[u8]> = icons[..SECTIONS.len() * small].chunks(small).collect();
    assert!((1..all.len()).all(|i| !all[..i].contains(&all[i])));
}

#[test]
fn every_page_fits_in_every_language() {
    let a = Assets::load();
    let mut px = vec![0; (W * H) as usize];
    let o = Rect::new(0, 0, W, H);
    let mut page = |w: &World, s: &Settings, change: &dyn Fn(&mut View)| {
        // The list, the page and the status line.
        let within = [Rect::new(0, 0, SIDE_W, MAIN_H), Rect::new(PX, 0, PR - PX, MAIN_H), Rect::new(0, MAIN_H, W, STATUS_H)];
        crate::gfx::tests::texts::fit(&format!("{:?}", s.section), &within, || {
            let mut v = w.view();
            v.region.language = lang::current();
            change(&mut v);
            draw::draw(&mut Canvas::new(&mut px, W as usize, H as usize), &a, s, &v, o);
        });
    };
    let mut w = World::new();
    let mut s = Settings::new();
    for (sec, _, _) in SECTIONS {
        s.open(sec);
        page(&w, &s, &|_| {});
    }
    // What the pages say when things are otherwise.
    const ROWS: [Driver; 10] = [
        ("display", "Bochs display", true),
        ("keyboard", "PS/2 · USB HID", true),
        ("mouse", "USB HID", true),
        ("usb", "xHCI", true),
        ("disk", "NVMe", true),
        ("sound", "HD Audio", false),
        ("network", "e1000", false),
        ("nvidia gpu", "", false),
        ("wi-fi", "", false),
        ("bluetooth", "", false),
    ];
    w.facts = Facts { sound: None, user: "", drivers: &ROWS, uptime_ms: 100 * 3_600_000, disk: "nvme0, partition 2", ..facts() };
    w.pictures.clear();
    for (k, state) in ["broken file", "stopped", "ended", "done", "restarting", "failed", "running"].iter().enumerate() {
        w.services.push(Service { name: Name::new("a"), running: k > 3, at_boot: true, state });
    }
    for item in *World::new().bar.pinned().first_chunk::<6>().unwrap() {
        w.bar.unpin(item);
    }
    for (sec, _, _) in SECTIONS {
        s.open(sec);
        page(&w, &s, &|v| v.muted = true);
    }
    w.open = vec![Open { port: 65535, to: Name::new(&"W".repeat(NAME_MAX)) }; MAX_OPEN];
    s.open(Section::Network);
    page(&w, &s, &|v| (v.wall, v.n_open) = (false, 150));
    assert!(open_row(MAX_OPEN - 1).bottom() < FOOT_Y);
    w.open.clear();
    page(&w, &s, &|_| {});
    s.open(Section::Privacy);
    page(&w, &s, &|v| v.seers = &[Name::EMPTY; 0]);
    page(&w, &s, &|v| v.seers = const { &[Name::EMPTY; MAX_SERVICES] });
    w.printers = vec![Printer::new("ipp://255.255.255.255:65535/ipp/print", &"W".repeat(crate::printers::NAME_MAX)).unwrap(); MAX_SERVICES];
    w.chosen = 3;
    s.open(Section::Printers);
    "9".repeat(ADDRESS + 9).chars().for_each(|c| drop(s.address_key(Key::Char(c))));
    page(&w, &s, &|v| v.asking = true);
    page(&w, &s, &|v| (v.printers, v.chosen) = (&[], 0));
    assert!(printer_button(2).bottom() < FOOT_Y && printer_button(2).right() <= PR);
    w.services.clear();
    s.open(Section::Services);
    page(&w, &s, &|_| {});
    s.open(Section::Display);
    (w.facts.modes, w.facts.hz, w.facts.monitor) = (&[(1280, 800)], 75, "QEMU Monitor");
    page(&w, &s, &|_| {});
    for why in ["not enough memory for that size", "the screen does not take that size"] {
        page(&w, &s, &|v| v.note = Some(why));
    }
    s.open(Section::DateTime);
    for said in ["no answer yet", "no network card", "the answer was too far back: not used", ""] {
        page(&w, &s, &|v| v.clock = (true, said));
    }
    s.open(Section::Keyboard);
    for l in LAYOUTS {
        page(&w, &s, &|v| v.region.keyboard = l.0);
    }
    page(&w, &s, &|v| v.touchpad = Some(TASTE));
    s.open(Section::Appearance);
    for (c, _) in ACCENTS {
        w.look.accent = c;
        page(&w, &s, &|_| {});
    }
    w.look.accent = 0x123456;
    for note in [
        "that name is too long for a wallpaper",
        "not saved: the disk said no",
        "no such picture",
        "the picture file is too big (24 MiB at most)",
        "not enough memory for the picture",
        "the picture could not be read",
        "not a PNG, BMP or JPEG file",
        "the picture file is damaged",
        "the picture is too big",
        "JPEG with one scan per component is not supported yet",
        "arithmetic-coded JPEG is not supported",
    ] {
        page(&w, &s, &|v| v.note = Some(note));
    }
    // Bluetooth: every state of a device, question and note.
    use crate::bt::Class;
    s.open(Section::Bluetooth);
    let who = Name::new("A keyboard of quite a long name, really");
    let states = [Status::Found, Status::Pairing, Status::Paired, Status::Connecting, Status::Connected];
    let mut w = World::new();
    let b = w.bluetooth.insert(host::View { state: host::State::On, searching: false, devices: [None; host::DEVICES], question: None, note: None, plays: None });
    for (i, (d, status)) in b.devices.iter_mut().zip(states.iter().cycle()).enumerate() {
        let class = [Class::Keyboard, Class::Mouse, Class::Input, Class::Audio][i % 4];
        *d = Some(host::Device { id: i as u16, name: who, class, status: *status, percent: (*status == Status::Connected).then_some(100) });
    }
    for q in [Question::Type(999_999), Question::Compare(999_999), Question::NoCode] {
        w.bluetooth.as_mut().unwrap().question = Some((who, q));
        page(&w, &s, &|_| {});
    }
    w.bluetooth.as_mut().unwrap().question = None;
    // The table's rows, but for those that are said otherwise.
    for row in lang::bluetooth::ROWS.iter().filter(|r| r[0].len() > 12 && !r[0].contains(['{', '(']) && !r[0].starts_with([' ', 'u'])) {
        // What is not about a device comes with no name.
        w.bluetooth.as_mut().unwrap().note = Some((if ["adapter", "random"].iter().any(|w| row[0].contains(w)) { Name::EMPTY } else { who }, row[0]));
        page(&w, &s, &|_| {});
        page(&w, &s, &|v| v.note = Some(row[0]));
    }
    for (state, searching) in [(host::State::Off, false), (host::State::Starting, false), (host::State::Dead, false), (host::State::On, true)] {
        w.bluetooth = Some(host::View { state, searching, devices: [None; host::DEVICES], question: None, note: None, plays: None });
        page(&w, &s, &|_| {});
    }
    // The password page's three questions and its notes.
    let w = World::new();
    s.open(Section::Account);
    page(&w, &s, &|_| {});
    for keys in ["a\n", "b\n", "c\n"] {
        for k in keys.chars() {
            let k = if k == '\n' { crate::keyboard::Key::Enter } else { crate::keyboard::Key::Char(k) };
            s.password.key(k, 0);
        }
        page(&w, &s, &|_| {});
    }
    for note in ["wrong password, try again", "changed", "not changed: the disk said no"] {
        s.password.note = note;
        page(&w, &s, &|_| {});
    }
    // Wi-Fi: what is wrong with the card, what it does, and each network.
    s.open(Section::WiFi);
    for (why, what) in [
        ("no Wi-Fi card found", ""),
        ("the Wi-Fi adapter is starting", ""),
        ("a file for the adapter is missing:", " /arcane/system/firmware/htc_9271.fw"),
        ("the Wi-Fi adapter stopped working:", " it did not take its program"),
        ("this Wi-Fi card is not supported yet:", " MediaTek 14c3:7961"),
    ] {
        page(&w, &s, &|v| v.air = wifi::Air { lack: Some((why, what)), ..wifi::Air::NONE });
    }
    for why in [Why::Password, Why::NoAnswer, Why::Refused(1), Why::Fake, Why::Lost, Why::NotFound] {
        page(&w, &s, &|v| v.air = wifi::Air { state: State::Idle, error: Some((NEAR[0].name, why)), near: &[], ..AIR });
    }
    for state in [State::Off, State::Joining, State::Looking] {
        page(&w, &s, &|v| v.air.state = state);
    }
    for i in 0..NEAR.len() {
        s.wifi.choose(Some(wifi::Chosen::Near(NEAR[i])));
        page(&w, &s, &|_| {});
    }
    s.wifi.choose(Some(wifi::Chosen::Hidden));
    for note in ["this kind of protection is not supported", "the network's name first", "a password has 8 to 63 characters"] {
        s.wifi.note = note;
        page(&w, &s, &|_| {});
    }
    crate::gfx::tests::texts::all_fit();
}

#[test]
fn the_language_changes_at_once() {
    let w = World::new();
    let mut s = Settings::new();
    s.open(Section::Keyboard);
    let r = selector(1);
    let Effect::Region(next) = s.click(&w.view(), r.right() - 5, r.y + 5) else { panic!() };
    assert_eq!(next.language_name(), "Français");
    let Effect::Region(before) = s.click(&w.view(), r.x + 5, r.y + 5) else { panic!() };
    assert_eq!(before.language_name(), "Deutsch", "round, past those arcane does not speak");
}

#[test]
fn bluetooth_clicks() {
    use crate::bt::{host, Class};
    let w = World::new();
    let mut s = Settings::new();
    s.open(Section::Bluetooth);
    let d = |id, status| Some(host::Device { id, name: Name::new("K"), class: Class::Keyboard, status, percent: None });
    let mut b = host::View { state: host::State::On, searching: false, devices: [None; host::DEVICES], question: None, note: None, plays: None };
    (b.devices[0], b.devices[1], b.devices[2]) = (d(7, Status::Connected), d(8, Status::Paired), d(9, Status::Found));
    let mut at = |b: &host::View, r: Rect| {
        let mut v = w.view();
        v.bluetooth = Some(b);
        s.click(&v, r.x + 3, r.y + 3)
    };
    use Effect::Bluetooth as Does;
    assert_eq!(at(&b, bluetooth_button(0, 0)), Does(Order::Disconnect(7)));
    assert_eq!(at(&b, bluetooth_button(1, 0)), Does(Order::Connect(8)));
    assert_eq!(at(&b, bluetooth_button(1, 1)), Does(Order::Forget(8)));
    assert_eq!(at(&b, bluetooth_button(2, 0)), Does(Order::Pair(9)));
    assert_eq!(at(&b, bluetooth_button(2, 1)), Effect::None);
    assert_eq!(at(&b, bluetooth_button(3, 0)), Effect::None);
    assert_eq!((at(&b, bluetooth_answer(0)), at(&b, foot_button(SEARCH_W))), (Effect::None, Does(Order::Search)));
    b.question = Some((Name::new("K"), Question::Compare(1)));
    assert_eq!((at(&b, bluetooth_answer(0)), at(&b, bluetooth_answer(1))), (Does(Order::Answer(true)), Does(Order::Answer(false))));
    b.question = Some((Name::new("K"), Question::Type(1)));
    assert_eq!((at(&b, bluetooth_answer(0)), at(&b, bluetooth_answer(1))), (Does(Order::Answer(false)), Effect::None));
    b.state = host::State::Off;
    assert_eq!((at(&b, bluetooth_toggle()), at(&b, bluetooth_button(0, 0))), (Does(Order::On(true)), Effect::None));
}
