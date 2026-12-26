use super::*;
use crate::desktop;

const NOW: Now = Now {
    volume: 60,
    brightness: Some(40),
    network: Network::On(Some([192, 168, 100, 100])),
    wifi: Some((true, None)),
    bluetooth: Some(true),
    quiet: false,
    battery: Some(Shown { percent: 100, charging: true }),
    output: Some("USB audio"),
    can_lock: true,
    can_suspend: true,
};

fn none() -> Now {
    Now { battery: None, output: None, can_lock: false, can_suspend: false, wifi: None, bluetooth: None, network: Network::NoCard, brightness: None, ..NOW }
}

#[test]
fn every_tile_is_reached_with_the_keys() {
    for now in [NOW, none()] {
        let n = now.count();
        let mut at = None;
        assert_eq!(key(&now, &mut at, Key::Down), Ask::Nothing);
        assert_eq!(at, Some(0));
        let mut seen = vec![0];
        for _ in 1..n {
            key(&now, &mut at, Key::Tab);
            seen.push(at.unwrap());
        }
        assert_eq!(seen, (0..n).collect::<Vec<_>>());
        for k in [Key::Up, Key::Down, Key::Left, Key::Right, Key::Tab, Key::Home, Key::End, Key::Char('x')] {
            for from in now.sliders()..n {
                let mut at = Some(from);
                assert_eq!(key(&now, &mut at, k), Ask::Nothing);
                assert!(at.unwrap() < n, "{k:?} from {from}");
            }
        }
    }
    let press = |now: &Now, at| key(now, &mut Some(at), Key::Enter);
    assert_eq!((press(&NOW, 0), press(&NOW, 9)), (Ask::Press(Id::Volume), Ask::Press(Id::Lock)));
    assert_eq!((press(&none(), 3), press(&none(), 4)), (Ask::Press(Id::Shot), Ask::Nothing));
    // A tile that went while it was chosen.
    assert_eq!(press(&none(), 6), Ask::Nothing);
    assert_eq!(key(&NOW, &mut Some(0), Key::Right), Ask::Volume(65));
    assert_eq!(key(&Now { volume: 3, ..NOW }, &mut Some(0), Key::Left), Ask::Volume(0));
    assert_eq!(key(&NOW, &mut Some(1), Key::Right), Ask::Brightness(45));
    assert_eq!(key(&Now { brightness: Some(5), ..NOW }, &mut Some(1), Key::Left), Ask::Brightness(5), "never dark");
    // Down through both sliders to the tiles, and up again.
    let mut walk = Some(0);
    let seen = [Key::Down, Key::Down, Key::Right, Key::Up, Key::Up].map(|k| (key(&NOW, &mut walk, k), walk).1.unwrap());
    assert_eq!(seen, [1, 2, 3, 1, 0]);
    assert_eq!((key(&NOW, &mut None, Key::Escape), key(&NOW, &mut Some(2), Key::Escape)), (Ask::Close, Ask::Close));
}

#[test]
fn it_is_on_the_screen_and_answers_on_every_edge() {
    for glass in [false, true] {
        crate::appearance::set_glass(glass);
        for edge in crate::taskbar::EDGES {
            let mut d = Desktop::new();
            d.bar.edge = edge.0;
            for now in [NOW, none()] {
                let r = area(&d, &now);
                assert_eq!(r, r.intersect(Rect::new(0, 0, desktop::w(), desktop::h())), "{edge:?}");
                let l = d.layout();
                assert!(r.intersect(if glass { l.top } else { l.bar }).is_empty());
                let mut hits = 0;
                for i in 0..now.count() {
                    let t = tile(r, now.sliders(), i);
                    assert_eq!(t, t.intersect(r.inset(PAD)));
                    assert_eq!(at(&d, &now, t.x + 5, t.y + 5), Some((i, false)));
                    hits += 1;
                }
                assert_eq!(hits, now.count());
                assert_eq!(at(&d, &now, r.x + 2, r.y + 2), None);
                for i in 0..now.sliders() {
                    let t = track(tile(r, now.sliders(), i));
                    assert_eq!(at(&d, &now, t.x, t.y), Some((i, true)));
                    assert_eq!([i32::MIN / 200, t.x, t.x + t.w / 2, desktop::w()].map(|x| slider_at(&d, &now, i, x)), [0, 0, 50, 100]);
                }
            }
        }
    }
    crate::appearance::set_glass(false);
}

/// In every language, in the widest of the two looks' letters.
#[test]
fn the_words_fit() {
    let w = tile(Rect::new(0, 0, W, 0), 1, 1).w - 54 - 6;
    let font = Assets::load().font;
    let networks = [Network::NoCard, Network::NoCable, Network::Waiting, Network::On(None), NOW.network];
    for l in 0..4 {
        lang::set(l);
        for (id, network) in ALL.into_iter().flat_map(|id| networks.map(|n| (id, n))) {
            let mut note = Buf::<32>::new();
            Now { network, ..NOW }.note(id, &mut note).unwrap();
            for s in [name(id), note.as_str()] {
                assert!(font.width(s) <= w, "{s:?}: {} of {w}", font.width(s));
            }
        }
    }
    lang::set(0);
}

#[test]
fn it_draws_inside_its_clip() {
    let d = Desktop::new();
    let mut px = vec![1u32; (desktop::w() * desktop::h()) as usize];
    let mut c = Canvas::new(&mut px, desktop::w() as usize, desktop::h() as usize);
    let r = area(&d, &NOW);
    c.set_clip(r);
    draw(&mut c, &Assets::load(), &d, &NOW, Some(2));
    assert_eq!(c.get(r.x - 1, r.y), 1);
    let t = tile(r, 2, 2);
    assert_eq!((c.get(t.x, t.y), c.get(tile(r, 2, 3).x, t.y)), (HOVER, DARK_LINE));
}
