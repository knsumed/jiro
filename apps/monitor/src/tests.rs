use super::*;
use jui::{look, App};
use std::vec;

struct Fake {
    now: u64,
    text: String,
    ended: Vec<u32>,
}

impl Os for Fake {
    fn machine(&mut self) -> Option<String> {
        (!self.text.is_empty()).then(|| self.text.clone())
    }
    fn stop(&mut self, id: u32) -> bool {
        self.ended.push(id);
        id != 9
    }
    fn time_ms(&mut self) -> u64 {
        self.now
    }
}

const FIRST: &str = "1000\t100\t100\t800\t1073741824\t536870912\t0\t0\t0\t0\t0\n0\tj\t10\t4096\tjsh\n5\ta\t50\t1048576\tfiles\n6\tm\t0\t2097152\tmonitor\n9\tl\t40\t9000000\tfirefox a b";

fn monitor() -> Monitor<Fake> {
    let mut m = Monitor::new(Fake { now: 0, text: FIRST.into(), ended: Vec::new() }, 860, 600, look::JINX);
    // A second later: half of it used, 400 of it by firefox, and a new one.
    m.os.now = 1000;
    m.os.text = "3000\t500\t700\t1800\t1073741824\t268435456\t2048\t0\t0\t4096\t523\n0\tj\t10\t4096\tjsh\n5\ta\t150\t1048576\tfiles\n6\tm\t0\t2097152\tmonitor\n9\tl\t440\t9000000\tfirefox a b\n12\ts\t500\t70\tntp".into();
    assert_eq!(m.tick(), Next::Redraw);
    assert_eq!(m.tick(), Next::Same);
    m
}

fn names(m: &Monitor<Fake>) -> Vec<&str> {
    (0..m.rows.len()).map(|i| m.row(i).name.as_str()).collect()
}

#[test]
fn what_each_used_since_the_last_look() {
    let m = monitor();
    assert_eq!(names(&m), ["ntp", "firefox a b", "files", "jsh", "monitor"]);
    assert_eq!((0..5).map(|i| m.row(i).part).collect::<Vec<_>>(), [250, 200, 50, 0, 0]);
    assert_eq!(m.last.heat, 523);
    assert_eq!(m.looks, [Look { cpu: 500, memory: 805306368, moved: [1024, 0, 0, 2048] }]);
    assert_eq!((percent(505), size(9_000_000), size(5 << 40)), ("50.5 %".into(), "8.6 MiB".into(), "5120 GiB".into()));
}

#[test]
fn sorted_and_looked_for() {
    let mut m = monitor();
    let c = m.columns();
    m.event(Event::Click { x: 20, y: TOP + 5 });
    assert_eq!(names(&m), ["files", "firefox a b", "jsh", "monitor", "ntp"]);
    m.event(Event::Click { x: c[3].2 - 5, y: TOP + 5 });
    assert_eq!(names(&m)[..2], ["firefox a b", "monitor"]);
    m.event(Event::Click { x: c[3].2 - 5, y: TOP + 5 });
    assert_eq!(names(&m)[0], "ntp");
    for k in "FI".chars() {
        m.event(Event::Key(k as u32));
    }
    assert_eq!(names(&m), ["files", "firefox a b"]);
    m.event(Event::Key(key::ESCAPE));
    assert_eq!(m.rows.len(), 5);
}

#[test]
fn it_ends_only_what_the_user_says_yes_to() {
    let mut m = monitor();
    m.event(Event::Key(key::DELETE));
    assert!(m.ask.is_none(), "none is chosen");
    m.event(Event::Key(key::DOWN));
    m.event(Event::Key(key::DOWN));
    assert_eq!(m.the_chosen().unwrap().id, 9);
    // It stays the chosen one when the order changes.
    m.sort_by(Column::Name);
    assert_eq!((m.the_chosen().unwrap().id, m.list.at), (9, 1));
    m.event(Event::Key(key::DELETE));
    m.event(Event::Key('x' as u32));
    m.event(Event::Key(key::ESCAPE));
    assert!(m.ask.is_none() && m.os.ended.is_empty());
    m.event(Event::Key(key::DELETE));
    let (yes, _) = m.answers();
    m.event(Event::Click { x: yes.x + 3, y: yes.y + 3 });
    assert_eq!((m.os.ended.as_slice(), m.message.as_str()), (&[9][..], "firefox a b could not be ended"));
    // Not jsh, nor itself.
    for id in [0, 6] {
        m.chosen = Some(id);
        assert_eq!(m.end_button().1, Button::Off);
        m.event(Event::Key(key::DELETE));
        assert!(m.ask.is_none());
    }
}

#[test]
fn nothing_told_or_nonsense() {
    for text in ["", "1\t2", "x\n1\ta", "1\t1\t1\t1\t1\t1\t1\t1\t1\t1\n7\n-1\ta\t1\t1\tx\n7\t\t1\t1\tx"] {
        let mut m = Monitor::new(Fake { now: 0, text: text.into(), ended: Vec::new() }, 860, 600, look::JINX);
        m.os.now = 5000;
        m.tick();
        assert!(m.all.is_empty(), "{text}");
        for k in [key::DOWN, key::DELETE, key::END, key::ENTER] {
            m.event(Event::Key(k));
        }
        m.draw(&mut Canvas::new(&mut vec![0; 860 * 600], 860, 600));
    }
}

#[test]
fn everything_has_its_place_in_each_language_and_look() {
    for glass in [false, true] {
        ui::set_glass(glass);
        for l in 0..4 {
            lang::set(l);
            for (w, h) in [(860, 600), (560, 380), (1278, 735)] {
                let mut m = monitor();
                m.resize(w, h);
                m.draw(&mut Canvas::new(&mut vec![0; (w * h) as usize], w, h));
                assert!(m.field_area().right() + 20 < m.end_button().0.x, "{l} at {w}");
                let c = m.columns();
                for k in 1..4 {
                    assert!(c[k].2 - ui::width(c[k].1) - 14 > if k == 1 { 90 } else { c[k - 1].2 }, "{} in {l}", c[k].1);
                }
                m.chosen = Some(5);
                m.ask_to_end();
                m.draw(&mut Canvas::new(&mut vec![0; (w * h) as usize], w, h));
                assert!(m.answers().0.x > w / 3);
            }
        }
    }
}
