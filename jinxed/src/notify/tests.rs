use super::draw::{draw_list, draw_toasts, list, list_at, list_end, toast_at, toasts, toasts_area, Hit};
use super::*;
use crate::desktop::{self, draw::Assets, Desktop};
use crate::gfx::{Canvas, Rect, CELL_H};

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
    // Without end is for what is urgent.
    send(&mut n, 8, "text\thi\nms\t0", 0).unwrap();
    assert_eq!(n.all()[2].ms, LONGEST_MS);
    for bad in ["", "title\t \u{200b}", "nothing", "title\tx\nms\t-1", "title\tx\nms\t99999999999999999999", "title\tx\nreplace\t4294967296", &format!("title\t{}", "x".repeat(5000))] {
        assert_eq!(send(&mut n, 9, bad, 0), Err(Refused::Bad), "{bad:.20}");
    }
    assert_eq!(n.unread, 3);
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
    assert!(!n.has_event(1), "they are in the list, and not over");
    // Another program's are not its own to change.
    assert!(!n.close(2, ids[1]) && n.close(1, ids[1]) && !n.close(1, ids[1]));
    assert_eq!(n.next_event(1), Some((ids[1], CLOSED)));
    // Do not disturb: those in sight go at once; only the urgent one shows,
    // and it stays.
    let seen = send(&mut n, 1, "title\tseen", 5000).unwrap();
    n.tick(5000, false, None);
    assert!(shown(&n).contains(&seen));
    assert!(n.tick(5000, true, None) && shown(&n).is_empty());
    send(&mut n, 1, "title\tquiet", 9000).unwrap();
    let loud = send(&mut n, 1, "title\tloud\nurgent", 9000).unwrap();
    n.tick(9000, true, None);
    assert_eq!(shown(&n), [loud]);
    assert!(!n.tick(u64::MAX, true, None));
    assert_eq!((n.all().len(), n.unread), (7, 7), "without the one taken back");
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
    n.press(plain, BODY);
    n.press(id, 0);
    assert!(!n.has_event(3) && n.all().is_empty(), "over already");
    // One in the list, which showed or not, is as good as on the screen.
    for (quiet, at) in [(false, 20_000), (true, 40_000)] {
        let ids = [(); 4].map(|()| send(&mut n, 3, "title\ta\nbutton\tb\nms\t10", at).unwrap());
        n.tick(at, quiet, None);
        n.tick(at + 10, quiet, None);
        n.tick(at + 20, quiet, None);
        assert_eq!((n.shown().count(), n.all().len(), n.has_event(3)), (0, 4, false));
        n.press(ids[0], 0);
        assert!(n.close(3, ids[1]) && !n.close(3, ids[1]));
        assert_eq!(send(&mut n, 3, &format!("title\tnew\nreplace\t{}", ids[2]), at + 20), Ok(ids[2]));
        assert_eq!((n.all().len(), n.all()[1].title.as_str()), (2, "new"));
        let events: Vec<_> = std::iter::from_fn(|| n.next_event(3)).collect();
        assert_eq!(events, [(ids[0], PRESSED), (ids[0], DISMISSED), (ids[1], CLOSED)]);
        n.clear();
        assert_eq!(std::iter::from_fn(|| n.next_event(3)).count(), 2);
    }
    let passing = send(&mut n, 3, "title\ta\npassing", 80_000).unwrap();
    n.tick(80_000, false, None);
    n.tick(90_000, false, None);
    assert_eq!((n.next_event(3), n.all().len()), (Some((passing, EXPIRED)), 0), "not kept");
    // jinxed's own opens something, from the list too.
    let own = n.own("screenshot saved", "x.bmp", "open", "/arcane/home/x y.bmp", T, 0);
    n.tick(0, false, None);
    n.tick(90_000, false, None);
    assert_eq!((n.shown().count(), n.press(own, BODY).unwrap().as_str()), (0, "/arcane/home/x y.bmp"));
    // A question is told of whatever, until its window goes.
    n.question("open a file", "window 7", T, 90_000);
    n.tick(90_000, true, None);
    n.tick(900_000, true, None);
    assert_eq!(n.shown().next().unwrap().text.as_str(), "open a file");
    assert!(!n.close_own("window 77") && n.close_own("window 7") && n.all().is_empty());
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
    // Not on the screen any more: it comes again, as the newest.
    n.tick(9000, false, None);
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
    assert_eq!((2..60).map(|t| sent(&mut n, t, 8000)).sum::<u32>(), BURST_ALL);
    // jinxed's own always come; the list has an end, and the newest are in it.
    for i in 0..100 {
        n.own(&format!("{i}"), "", "", "", T, 8000);
    }
    assert_eq!((n.all().len(), n.all()[KEPT - 1].title.as_str()), (KEPT, "99"));
    // One that never listens keeps nobody else from hearing.
    let mut n = Notes::new();
    for t in 0..3 * EVENTS_EACH as u32 {
        let id = send(&mut n, 1 + t % 2, "title\tx", t as u64 * 60_000).unwrap();
        n.close(1 + t % 2, id);
    }
    assert_eq!(std::iter::from_fn(|| n.next_event(1)).count(), EVENTS_EACH);
    assert_eq!(std::iter::from_fn(|| n.next_event(2)).count(), EVENTS_EACH);
}

#[test]
fn one_program_does_not_take_the_screen() {
    let mut n = Notes::new();
    let titles = |n: &Notes| n.shown().map(|n| n.title.as_str().to_string()).collect::<Vec<_>>();
    // Three that would stay, and one more each second.
    for i in 0..3 {
        send(&mut n, 1, &format!("title\ta{i}\nms\t0"), 1000).unwrap();
    }
    n.tick(1000, false, None);
    // What is urgent, or jinxed's, does not wait; the rest a little.
    send(&mut n, 2, "title\tfire\nurgent", 1100).unwrap();
    n.own("full", "", "", "", T, 1100);
    send(&mut n, 3, "title\tb", 1100).unwrap();
    n.tick(1100, false, None);
    assert_eq!(titles(&n), ["a2", "fire", "full"]);
    assert_eq!(n.next_due(), Some(1000 + SHOWS_MS));
    n.tick(1000 + SHOWS_MS, false, None);
    assert_eq!(titles(&n), ["fire", "full", "b"]);
    // Nor are they forgotten, however many it sends.
    let mut n = Notes::new();
    let mut lost = 0;
    let fire = send(&mut n, 2, "title\tfire\nurgent", 0).unwrap();
    let full = n.own("full", "", "", "", T, 0);
    for s in 0..200 {
        let _ = send(&mut n, 1, "title\ta\nms\t0\nurgent", s * EVERY_MS);
        lost += send(&mut n, 3, "title\tb", s * EVERY_MS).is_err() as u32;
    }
    assert_eq!((lost, n.all().len()), (0, KEPT));
    assert!(n.all()[0].id == fire && n.all()[1].id == full);
    // Urgent ones of one sender: the first stays, the others make room.
    let mut n = Notes::new();
    for i in 0..5 {
        send(&mut n, 1, &format!("title\t{i}\nurgent"), 1000).unwrap();
    }
    n.tick(1000, false, None);
    n.tick(500_000, false, None);
    assert_eq!(titles(&n), ["0", "1", "2"], "nobody else waits");
    n.own("full", "", "", "", T, 500_000);
    n.tick(500_000, false, None);
    assert!(titles(&n).contains(&"0".into()) && titles(&n).contains(&"full".into()), "{:?}", titles(&n));
}

#[test]
fn the_button_is_whose_it_went_down_on() {
    let mut b = Button::UP;
    assert_eq!([(false, true), (true, true), (true, false), (false, false), (false, false)].map(|(d, on)| b.now(d, on)), [(true, false), (true, true), (true, false), (true, false), (false, false)]);
    // A toast comes under the pointer meanwhile: going up is not for it.
    assert_eq!([(true, false), (true, true), (false, true), (false, true)].map(|(d, on)| b.now(d, on)), [(false, true), (false, false), (false, false), (true, false)]);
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
        // Its buttons are there too.
        let id = send(&mut n, 1, "title\tx\nbutton\tone\nbutton\ttwo", edge.0 as u64 * 10_000).unwrap();
        assert_eq!(list_at(&n, &d, 0, r.right() - 30, r.y + 34 + 8 + 2 * CELL_H + 4 + 15), Some(Hit::Press(id, 1)));
        let mut px = vec![0u32; (desktop::w() * desktop::h()) as usize];
        let mut c = Canvas::new(&mut px, desktop::w() as usize, desktop::h() as usize);
        draw_list(&mut c, &Assets::load(), &n, &d, end, None);
        draw_toasts(&mut c, &Assets::load(), &n, &d, Some(Hit::Close(a)));
        assert_eq!(c.get(r.x + 5, r.y + 5), desktop::draw::PANEL);
    }
}

#[test]
fn a_question_that_slides_takes_no_click() {
    let mut n = Notes::new();
    let above = n.send(3, "x", false, "title\ta", T, 0).unwrap();
    let id = n.own("let it hear?", "/a", "allow", "camera 1", T, 0);
    n.tick(0, false, None);
    n.settle(0);
    assert!(!n.just_came(id, 1000));
    // The program takes its own away, or makes it taller.
    n.send(3, "x", false, &format!("title\tb\nreplace\t{above}"), T, 2000).unwrap();
    assert!(!n.just_came(id, 2000), "it moved nothing");
    n.send(3, "x", false, &format!("title\tb\ntext\tmore\nreplace\t{above}"), T, 2000).unwrap();
    assert!(n.just_came(id, 2000));
    n.settle(2010);
    assert!(n.just_came(id, 3009) && !n.just_came(id, 3010));
    n.close(3, above);
    assert!(n.just_came(id, 9000), "before anything was drawn");
    n.settle(9000);
    assert!(n.just_came(id, 9999) && !n.just_came(id, 10_000));
}

#[test]
fn a_question_takes_no_click_at_once() {
    let mut n = Notes::new();
    let id = n.own("let others in?", "port 80", "allow", "firewall 1", T, 5000);
    n.settle(5000);
    assert!(n.just_came(id, 5999) && !n.just_came(id, 6000), "in the list already");
    n.settle(9000);
    n.tick(9000, false, None);
    n.settle(9000);
    assert!(n.just_came(id, 9999) && !n.just_came(id, 10_000), "it shows now");
    assert!(n.of_own("firewall 1").is_some() && n.of_own("firewall 2").is_none());
    // A program's own words are never one of jinxed's.
    n.send(3, "x", false, "title\ta\nopen\tfirewall 3\nbutton\tallow", T, 9000).unwrap();
    assert!(n.of_own("firewall 3").is_none() && n.all().iter().filter(|n| !n.opens().is_empty()).count() == 1);
}
