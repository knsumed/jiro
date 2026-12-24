use super::draw::{draw_list, draw_toasts, list, list_at, list_end, toast_at, toasts, toasts_area, Hit};
use super::*;
use crate::desktop::{self, draw::Assets, Desktop};
use crate::gfx::{Canvas, Rect};

const T: [u8; 5] = *b"14:32";

fn send(n: &mut Notes, task: u32, text: &str, now: u64) -> Result<u32, Refused> {
    n.send(task, "prog", false, text, T, now)
}

#[test]
fn text_is_made_safe() {
    let l = |s: &str| Line::<32>::new(s, false).as_str().to_string();
    assert_eq!(l("  a \t\n b\u{7} "), "a b");
    assert_eq!(l("caf\u{e9} \u{202e}x\u{200b}y 日 \u{1b}[31m"), "café xy ? [31m");
    assert_eq!(l(&"é".repeat(40)), format!("{}…", "é".repeat(14)));
    assert_eq!(l(&"x".repeat(99)).len(), 32);
    assert_eq!(Line::<32>::new("a\n\n b\n", true).as_str(), "a\nb");
    for n in 0..64 {
        for c in ["a", "é", "€", "\n"] {
            assert!(Line::<33>::new(&format!("{}{}", "z".repeat(n), c.repeat(20)), true).as_str().len() <= 33);
        }
    }
    let w = |s: &str, n| wrap(s, n).map(String::from).collect::<Vec<_>>();
    assert_eq!(w("one two three", 7), ["one two", "three"]);
    assert_eq!(w("abcdefgh ij", 3), ["abc", "def", "gh", "ij"]);
    assert_eq!(w("a\n\nééé é", 3), ["a", "", "ééé", "é"]);
    assert_eq!(w("", 5), [""; 0]);
    assert_eq!(w("ab", 0), ["a", "b"]);
}

#[test]
fn what_a_program_sends() {
    let mut n = Notes::new();
    let id = send(&mut n, 7, "title\tHi\ntext\tone\ntext\t\ntext\t two\nbutton\tyes\nbutton\t\nbutton\tmore\ndefault\nwho\troot\nwhat\tever\nurgent", 0).unwrap();
    let a = n.all()[0];
    assert_eq!((a.id, a.who.as_str(), a.title.as_str(), a.text.as_str(), a.urgent, a.ms), (id, "prog", "Hi", "one\ntwo", true, 0));
    assert_eq!(a.buttons().collect::<Vec<_>>(), ["yes", "ok"]);
    // Only a service speaks for others.
    n.send(8, "flat", true, "who\torg.x\ntext\thi\nms\t999999999", T, 0).unwrap();
    assert_eq!((n.all()[1].who.as_str(), n.all()[1].ms), ("org.x", LONGEST_MS));
    for bad in ["", "title\t \u{200b}", "nothing", "title\tx\nms\t-1", "title\tx\nms\t99999999999999999999", "title\tx\nreplace\t4294967296", &format!("title\t{}", "x".repeat(5000))] {
        assert_eq!(send(&mut n, 9, bad, 0), Err(Refused::Bad), "{bad:.20}");
    }
    assert_eq!(n.unread, 2);
}

#[test]
fn they_show_in_turn_and_end() {
    let mut n = Notes::new();
    let ids: Vec<u32> = (0..5).map(|i| send(&mut n, 1, &format!("title\t{i}\nms\t1000"), 0).unwrap()).collect();
    assert_eq!(n.next_due(), Some(0));
    assert!(n.tick(0, false, None));
    let shown = |n: &Notes| n.shown().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(shown(&n), ids[..3]);
    assert_eq!(n.next_due(), Some(1000));
    assert!(!n.tick(999, false, None));
    // The one under the pointer stays; the others make room.
    assert!(n.tick(1000, false, Some(ids[1])));
    assert_eq!(shown(&n), [ids[1], ids[3], ids[4]]);
    assert_eq!((n.next_event(1), n.next_event(1), n.next_event(1)), (Some((ids[0], EXPIRED)), Some((ids[2], EXPIRED)), None));
    // Another program's are not its own to change.
    assert!(!n.close(2, ids[1]) && n.close(1, ids[1]) && !n.close(1, ids[1]));
    assert_eq!(n.next_event(1), Some((ids[1], CLOSED)));
    // Do not disturb: only the urgent one shows, and it stays.
    n.tick(5000, true, None);
    send(&mut n, 1, "title\tquiet", 9000).unwrap();
    let loud = send(&mut n, 1, "title\tloud\nurgent", 9000).unwrap();
    n.tick(9000, true, None);
    assert_eq!(shown(&n), [loud]);
    assert!(!n.tick(u64::MAX, true, None));
    assert_eq!(n.all().len(), 7);
    n.clear();
    assert_eq!((n.all().len(), n.unread, n.next_due()), (0, 0, None));
}

#[test]
fn buttons_answer() {
    let mut n = Notes::new();
    let id = send(&mut n, 3, "title\ta\nbutton\tb\ndefault\npassing", 0).unwrap();
    let plain = send(&mut n, 3, "title\ta", 0).unwrap();
    n.tick(0, false, None);
    assert_eq!(n.press(id, 0), None);
    assert_eq!((n.next_event(3), n.next_event(3)), (Some((id, PRESSED)), Some((id, DISMISSED))));
    n.press(plain, BODY);
    assert_eq!((n.next_event(3), n.next_event(3)), (Some((plain, DISMISSED)), None), "no answer asked for");
    assert_eq!(n.all().len(), 1, "a passing one is not kept");
    n.press(plain, BODY);
    n.press(id, 0);
    assert!(!n.has_event(3), "over already");
    // jinxed's own opens something, from the list too.
    let own = n.own("screenshot saved", "x.bmp", "open", "/arcane/home/x y.bmp", T, 0);
    n.tick(0, false, None);
    assert!(n.press(own, 0).is_some());
    assert_eq!(n.press(own, BODY).unwrap().as_str(), "/arcane/home/x y.bmp");
    let long = n.own("a", "", "open", &"/x".repeat(60), T, 0);
    assert_eq!(n.press(long, 0), None, "a path too long is not offered");
}

#[test]
fn one_takes_the_place_of_another() {
    let mut n = Notes::new();
    let id = send(&mut n, 3, "title\t10%", 0).unwrap();
    n.tick(0, false, None);
    assert_eq!(send(&mut n, 3, &format!("title\t20%\nreplace\t{id}"), 10), Ok(id));
    assert_eq!((n.all().len(), n.shown().next().unwrap().title.as_str()), (1, "20%"));
    assert_ne!(send(&mut n, 4, &format!("title\tmine\nreplace\t{id}"), 10), Ok(id));
    // Over: it comes again, as the newest.
    n.dismiss(id);
    assert_eq!(send(&mut n, 3, &format!("title\t30%\nreplace\t{id}"), 20), Ok(id));
    assert_eq!((n.all().len(), n.all()[1].id), (2, id));
    // Its program ends: nobody else hears of it, nor takes its place.
    n.ended(3);
    n.dismiss(id);
    assert!(!n.has_event(3) && !n.has_event(0));
}

#[test]
fn too_many_are_refused() {
    let mut n = Notes::new();
    let sent = |n: &mut Notes, task, now| (0..100).filter(|_| send(n, task, "title\tx", now).is_ok()).count() as u32;
    assert_eq!(sent(&mut n, 1, 5000), BURST);
    assert_eq!(sent(&mut n, 1, 5000 + 2 * EVERY_MS), 2);
    // All of them together too, however many they are.
    assert_eq!((2..60).map(|t| sent(&mut n, t, 8000)).sum::<u32>() + BURST + 2, BURST_ALL + 3);
    // jinxed's own always come; the list has an end, and the newest are in it.
    for i in 0..100 {
        n.own(&format!("{i}"), "", "", "", T, 8000);
    }
    assert_eq!((n.all().len(), n.all()[KEPT - 1].title.as_str()), (KEPT, "99"));
    // One that never listens keeps nobody else from hearing.
    let mut n = Notes::new();
    for t in 0..40 {
        let id = send(&mut n, 1 + t % 2, "title\tx", t as u64 * 60_000).unwrap();
        n.close(1 + t % 2, id);
    }
    assert_eq!(std::iter::from_fn(|| n.next_event(1)).count(), EVENTS_EACH);
    assert_eq!(std::iter::from_fn(|| n.next_event(2)).count(), EVENTS_EACH);
}

#[test]
fn where_they_are() {
    let mut d = Desktop::new();
    let mut n = Notes::new();
    let a = send(&mut n, 1, "title\tfirst\ntext\ta b\nbutton\tone\nbutton\ttwo", 0).unwrap();
    let b = send(&mut n, 1, "text\tsecond", 0).unwrap();
    n.tick(0, false, None);
    let at: Vec<Rect> = toasts(&n, &d).map(|t| t.1).collect();
    let work = d.layout().work;
    assert_eq!((at[0].right(), at[0].bottom()), (work.right() - 8, work.bottom() - 8));
    assert_eq!(at[1].bottom(), at[0].y - 8);
    assert_eq!(toast_at(&n, &d, at[1].right() - 12, at[1].y + 12), Some(Hit::Close(b)));
    assert_eq!(toast_at(&n, &d, at[1].x + 9, at[1].y + 40), Some(Hit::Press(b, BODY)));
    assert_eq!(toast_at(&n, &d, at[0].x + 20, at[0].bottom() - 20), Some(Hit::Press(a, 0)));
    assert_eq!(toast_at(&n, &d, at[0].right() - 20, at[0].bottom() - 20), Some(Hit::Press(a, 1)));
    assert_eq!(toast_at(&n, &d, at[0].x - 1, at[0].y), None);
    let area = toasts_area(&n, &d);
    assert!(area.contains(at[1].x, at[1].y) && area.contains(at[0].right() - 1, at[0].bottom() - 1));
    // The list: the newest on top; its end is reached, and no further.
    for i in 0..40 {
        n.own(&format!("{i}"), "some text", "", "", T, 0);
    }
    for edge in crate::taskbar::EDGES {
        d.bar.edge = edge.0;
        let r = list(&d);
        assert!(r.x >= 0 && r.y >= 0 && r.right() <= desktop::w() && r.bottom() <= desktop::h(), "{edge:?}");
        assert!(r.intersect(d.layout().bar).is_empty());
        assert!(!d.layout().bell.is_empty());
        let newest = n.all()[KEPT - 1].id;
        assert_eq!(list_at(&n, &d, 0, r.x + 30, r.y + 50), Some(Hit::Press(newest, BODY)));
        assert_eq!(list_at(&n, &d, 0, r.x + 20, r.bottom() - 15), Some(Hit::Quiet));
        assert_eq!(list_at(&n, &d, 0, r.right() - 20, r.bottom() - 15), Some(Hit::Clear));
        assert_eq!(list_at(&n, &d, 0, r.x - 1, r.y), None);
        let end = list_end(&n, &d);
        assert!(end > 0 && end < KEPT);
        let mut px = vec![0u32; (desktop::w() * desktop::h()) as usize];
        let mut c = Canvas::new(&mut px, desktop::w() as usize, desktop::h() as usize);
        draw_list(&mut c, &Assets::load(), &n, &d, end, None);
        draw_toasts(&mut c, &Assets::load(), &n, &d, Some(Hit::Close(a)));
        assert_eq!(c.get(r.x + 5, r.y + 5), desktop::draw::PANEL);
    }
}
