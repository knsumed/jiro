use super::*;
use crate::acpi::devices::Text;
use crate::taskbar::{layout, Config, Edge};

fn half() -> Battery {
    let mut model = Text::default();
    let _ = model.write_str("JX-20 PACK");
    Battery { here: true, amps: true, design: 5200, full: 5000, left: 2500, rate: 1000, mv: 11_430, cycles: 77, discharging: true, charging: false, model }
}

fn said(f: impl FnOnce(&mut String) -> Result) -> String {
    let mut s = String::new();
    f(&mut s).unwrap();
    s
}

#[test]
fn in_words() {
    let b = half();
    let d = |b: Battery| said(|s| describe(&b, s));
    assert_eq!(d(b), "50%, in use, 2 h 30 min left");
    assert_eq!(d(Battery { charging: true, discharging: false, rate: 10_000, ..b }), "50%, charging, full in 15 min");
    assert_eq!(d(Battery { rate: 0, ..b }), "50%, in use");
    assert_eq!(d(Battery { left: 5000, discharging: false, ..b }), "100%, full");
    assert_eq!(d(Battery { left: 4000, discharging: false, ..b }), "80%, not charging");
    assert_eq!(d(Battery { left: u32::MAX, discharging: false, ..b }), "there, but it does not say how full it is");
    assert_eq!(said(|s| amounts(&b, s)), "2500 of 5000 mAh, 5200 when new, 77 cycles");
    assert_eq!(said(|s| amounts(&Battery { amps: false, full: 0, cycles: 0, ..b }, s)), "2500 mWh, 5200 when new");
    assert_eq!(said(|s| amounts(&Battery { left: u32::MAX, ..b }, s)), "5200 mAh when new");
    assert_eq!([said(|s| degrees(524, s)), said(|s| degrees(526, s))], ["52 °C", "53 °C"]);
}

#[test]
fn the_report() {
    let mut s = State { mains: Some(false), temperature: Some(470), lid_open: Some(true), ..State::default() };
    let mut out = String::new();
    assert!(!report(&s, &mut out));
    assert_eq!(out, "battery: none\nmains:   not plugged in\nheat:    47 °C\nlid:     open\n");
    s.batteries[1] = half();
    let mut out = String::new();
    assert!(report(&s, &mut out));
    assert!(out.starts_with("battery: 50%, in use, 2 h 30 min left\n         JX-20 PACK: 2500 of 5000 mAh, 5200 when new, 77 cycles, 11.4 V\nmains:"), "{out}");
}

#[test]
fn the_taskbar_has_it_only_when_it_is_there() {
    let c = Config::new();
    let none = layout(&c, 1280, 800, true, 6);
    assert_eq!((none.battery, shown()), (None, None));
    show(Some(Shown { percent: 85, charging: true }));
    assert_eq!(shown(), Some(Shown { percent: 85, charging: true }));
    let l = layout(&c, 1280, 800, true, 6);
    let b = l.battery.unwrap();
    assert_eq!((b.w, b.right()), (WIDGET_W, l.clock.unwrap().x), "beside the clock");
    let mut c = c;
    (c.edge, c.size) = (Edge::Left, 32);
    let side = layout(&c, 1280, 800, true, 6);
    assert_eq!(side.battery.unwrap().bottom(), side.clock.unwrap().y);
    show(None);
    assert_eq!(layout(&Config::new(), 1280, 800, true, 6), none);
}

/// How many pixels of `colour` are in what `draw` makes.
fn count(s: Shown, vertical: bool, colour: u32) -> usize {
    let (w, h) = if vertical { (31, WIDGET_H_VERTICAL) } else { (WIDGET_W, 35) };
    let mut px = vec![0; ((w + 20) * (h + 20)) as usize];
    let mut c = Canvas::new(&mut px, (w + 20) as usize, (h + 20) as usize);
    let r = Rect::new(10, 10, w, h);
    draw(&mut c, &Assets::load(), r, vertical, s);
    for (i, &p) in px.iter().enumerate() {
        let (x, y) = (i as i32 % (w + 20), i as i32 / (w + 20));
        assert!(p == 0 || r.contains(x, y), "{x} {y} is outside");
    }
    px.iter().filter(|&&p| p == colour).count()
}

#[test]
fn the_icon_fills_as_the_battery_does() {
    let at = |percent, charging| Shown { percent, charging };
    for vertical in [false, true] {
        let few = count(at(20, false), vertical, TEXT);
        assert!(count(at(90, false), vertical, TEXT) > few + 50);
        assert_eq!(count(at(20, false), vertical, accent()), 0);
        // Nearly empty: in the accent; not while it charges.
        assert_eq!(count(at(10, false), vertical, accent()), 7);
        assert_eq!(count(at(0, false), vertical, accent()), 7);
        assert_eq!(count(at(5, true), vertical, accent()), 0);
        count(at(100, true), vertical, TEXT);
        count(at(255, true), vertical, TEXT);
    }
    let mut b = [0; 4];
    assert_eq!([percent(0, true, &mut b).to_owned(), percent(7, false, &mut b).into(), percent(70, true, &mut b).into(), percent(100, true, &mut b).into()], ["0%", "7", "70%", "100%"]);
}
