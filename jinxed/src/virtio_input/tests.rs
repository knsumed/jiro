use super::*;

fn say(i: &mut Input, events: &[Event]) -> Vec<Out> {
    let mut v = vec![];
    for e in events {
        i.feed(event(&bytes(*e)), &mut |o| v.push(o));
    }
    v
}

#[test]
fn keys_become_scancodes() {
    let mut i = Input::EMPTY;
    let key = |c, v| (EV_KEY, c, v);
    let out = say(&mut i, &[key(30, 1), (0, 0, 0), key(30, 2), key(30, 0), key(103, 1), key(103, 0), key(115, 1), key(88, 1), key(0, 1), key(700, 1), key(0xFFFF, 1)]);
    let want = [0x1E, 0x1E, 0x9E, 0xE0, 0x48, 0xE0, 0xC8, 0xE0, 0x30, 0x58].map(Out::Key);
    assert_eq!(out, want, "a, held, let go; up; volume up; F12; nothing for the rest");
}

#[test]
fn moves_wheels_and_buttons() {
    let mut i = Input::EMPTY;
    let end = (0, 0, 0);
    let out = say(&mut i, &[(EV_REL, 0, 5), (EV_REL, 1, -3), (EV_KEY, 0x110, 1), end, end, (EV_REL, 8, 1), (EV_REL, 6, 2), end, (EV_KEY, 0x113, 1), (EV_KEY, 0x110, 0), end, (EV_REL, 0, i32::MAX), (EV_REL, 0, i32::MAX), (EV_REL, 8, i32::MIN), end]);
    let p = Packet::NOTHING;
    let want = [
        Packet { dx: 5, dy: -3, left: true, ..p },
        Packet { dz: -1, dh: 2, left: true, ..p },
        Packet { back: true, ..p },
        Packet { dx: 0x7FFF, dz: 127, back: true, ..p },
    ];
    assert_eq!(out, want.map(Out::Pointer));
}

#[test]
fn places() {
    let mut i = Input { range: [(0, 0x7FFF), (-100, 100)], ..Input::EMPTY };
    let end = (0, 0, 0);
    let at = |out: Vec<Out>| out.into_iter().map(|o| if let Out::Pointer(p) = o { p.at.unwrap() } else { panic!() }).collect::<Vec<_>>();
    assert_eq!(at(say(&mut i, &[(EV_ABS, 0, 0x7FFF), (EV_ABS, 1, 0), end, (EV_ABS, 0, -5), end, (EV_ABS, 1, i32::MAX), end])), [(0xFFFF, 0x7FFF), (0, 0x7FFF), (0, 0xFFFF)]);
    let mut none = Input { range: [(5, 5), (i32::MIN, i32::MAX)], ..Input::EMPTY };
    assert!(say(&mut none, &[(EV_ABS, 0, 3), end]).is_empty(), "a range of nothing");
    assert_eq!(at(say(&mut none, &[(EV_ABS, 1, i32::MAX), end])), [(0, 0xFFFF)]);
}

#[test]
fn lights_are_events() {
    assert_eq!(lights(CAPS_LOCK | SCROLL_LOCK), [(EV_LED, 0, 0), (EV_LED, 1, 1), (EV_LED, 2, 1), (0, 0, 0)]);
    assert_eq!(bytes((EV_LED, 1, 1)), [0x11, 0, 1, 0, 1, 0, 0, 0]);
}
