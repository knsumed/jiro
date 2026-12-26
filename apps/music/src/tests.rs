use super::*;
use alloc::boxed::Box;
use jui::App;
use std::collections::BTreeMap;
use std::vec;

/// A folder with music in it, and a card whose time the test moves.
#[derive(Default)]
struct Fake {
    files: BTreeMap<String, Vec<u8>>,
    heard: Vec<[i16; 2]>,
    queue: Vec<[i16; 2]>,
    now: u64,
    then: u64,
    held: bool,
    dice: u64,
    told: Vec<String>,
    silent: bool,
}

impl Os for Fake {
    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        let start = format!("{}/", folder.trim_end_matches('/'));
        let mut names: Vec<String> = self
            .files
            .keys()
            .filter_map(|p| p.strip_prefix(&start))
            .map(|n| n.split_once('/').map_or(String::from(n), |(f, _)| format!("{f}/")))
            .collect();
        names.dedup();
        (!names.is_empty()).then_some(names)
    }
    fn keep(&mut self, text: &str) {
        self.files.insert(KEPT.into(), text.into());
    }
    fn open(&mut self, path: &str) -> Option<Box<dyn jaudio::Source>> {
        Some(Box::new(self.files.get(path)?.clone()))
    }
    fn play(&mut self, frames: &[[i16; 2]], held: bool, anew: bool) -> Option<(usize, usize)> {
        if self.silent {
            return None;
        }
        // What the card played since the last call.
        let gone = if self.held { 0 } else { self.queue.len().min((self.now - self.then) as usize * 48) };
        self.heard.extend(self.queue.drain(..gone));
        (self.then, self.held) = (self.now, held);
        if anew {
            self.queue.clear();
        }
        let n = frames.len().min(QUEUE - self.queue.len());
        self.queue.extend(&frames[..n]);
        Some((n, self.queue.len()))
    }
    fn time_ms(&mut self) -> u64 {
        self.now
    }
    fn random(&mut self) -> u64 {
        self.dice = self.dice.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.dice >> 33
    }
    fn tell(&mut self, title: &str, artist: &str) {
        self.told.push(format!("{title}/{artist}"));
    }
}

/// `ms` of one value at 48 000 Hz.
fn wav(ms: u32, value: i16) -> Vec<u8> {
    let n = 48 * ms * 2;
    let mut b = b"RIFF".to_vec();
    b.extend((36 + n).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    for v in [48_000u32, 96_000, 2 | 16 << 16] {
        b.extend(v.to_le_bytes());
    }
    b.extend(b"data");
    b.extend(n.to_le_bytes());
    b.extend((0..n / 2).flat_map(|_| value.to_le_bytes()));
    b
}

fn files() -> Fake {
    let tagged = include_bytes!("../../../jaudio/tests/fixtures/tagged.mp3").to_vec();
    let list = [("a.wav", wav(1000, 1000)), ("b.WAV", wav(1000, 2000)), ("bad.mp3", vec![7; 500]), ("notes.txt", vec![1]), ("live/c.mp3", tagged)];
    Fake { files: list.map(|(n, b)| (format!("/m/{n}"), b)).into(), ..Fake::default() }
}

fn music(start: &str) -> Music<Fake> {
    Music::new(files(), start, 900, 600, look::JINX)
}

fn ticks(m: &mut Music<Fake>, n: usize) {
    for _ in 0..n {
        m.os.now += 10;
        m.tick();
    }
}

fn paint(m: &mut Music<Fake>) {
    let (w, h) = (m.w, m.h);
    m.draw(&mut Canvas::new(&mut vec![1; (w * h) as usize], w, h));
}

#[test]
fn a_folder_with_what_is_in_it() {
    let mut m = music("/m/");
    ticks(&mut m, 20);
    let all: Vec<_> = m.tracks.iter().map(|t| (t.title.as_str(), t.artist.as_str(), t.ms, t.bad)).collect();
    assert_eq!(all, [("a", "", Some(1000), false), ("b", "", Some(1000), false), ("bad", "", Some(0), true), ("Été à Genève", "The Oscillators", Some(600), false)]);
    assert!(m.now().is_none() && m.os.queue.is_empty());
}

#[test]
fn it_plays_one_after_the_other_and_past_what_is_none() {
    let mut m = music("/m/a.wav");
    ticks(&mut m, 2);
    assert_eq!(m.now(), Some(0));
    ticks(&mut m, 600);
    assert_eq!(m.now(), None, "all of them, once");
    let values: Vec<i16> = m.os.heard.iter().map(|f| f[0]).collect();
    let of = |v| values.iter().filter(|x| **x == v).count();
    assert_eq!((of(1000), of(2000)), (48_000, 48_000));
    assert!(values[values.len() - 20_000..].iter().any(|v| v.abs() > 3000), "the MP3 too");
    assert!(m.message.contains("bad") || m.message.is_empty());
}

#[test]
fn held_moved_and_let_go() {
    let mut m = music("/m/a.wav");
    ticks(&mut m, 40);
    let was = m.place();
    assert!((200..450).contains(&was), "{was}");
    m.event(Event::Media(Media::Play));
    let heard = m.os.heard.len();
    ticks(&mut m, 50);
    assert_eq!((m.os.heard.len(), m.held), (heard, true));
    m.event(Event::Key(' ' as u32));
    // To the middle of the bar.
    let r = m.progress();
    m.event(Event::Click { x: r.x, y: r.y });
    m.event(Event::Drag { x: r.x + r.w / 2, y: 0 });
    assert_eq!(m.place(), 500);
    m.event(Event::Release { x: 0, y: 0 });
    ticks(&mut m, 1);
    assert!((499..520).contains(&m.place()), "{}", m.place());
    m.event(Event::Media(Media::Next));
    assert_eq!(m.now(), Some(1));
    ticks(&mut m, 10);
    m.event(Event::Key('p' as u32));
    assert_eq!(m.now(), Some(0));
    m.event(Event::Media(Media::Stop));
    assert!(m.now().is_none() && m.os.queue.is_empty());
}

#[test]
fn the_volume_is_heard() {
    let mut m = music("/m/a.wav");
    let r = m.loudness();
    m.event(Event::Click { x: r.x + r.w / 2, y: r.y });
    assert_eq!(m.volume, 50);
    m.event(Event::Release { x: 0, y: 0 });
    ticks(&mut m, 60);
    assert_eq!(m.os.heard.last(), Some(&[250, 250]), "a quarter of the height");
}

#[test]
fn volume_shuffle_and_repeat_are_remembered() {
    let mut m = music("/m");
    ticks(&mut m, 1);
    assert!(!m.os.files.contains_key(KEPT), "nothing changed");
    let r = m.loudness();
    m.event(Event::Click { x: r.x + r.w / 2, y: r.y + 1 });
    ticks(&mut m, 1);
    assert!(!m.os.files.contains_key(KEPT), "still held");
    m.event(Event::Release { x: 0, y: 0 });
    m.act(Act::Shuffle);
    m.act(Act::Repeat);
    ticks(&mut m, 1);
    assert_eq!(m.os.files[KEPT], b"volume 50\nshuffle on\nrepeat all\n");
    let mut m = Music::new(m.os, "/m", 900, 600, look::JINX);
    assert_eq!((m.volume, m.shuffle, m.repeat, m.order.len()), (50, true, Repeat::All, 4));
    // A file that someone spoilt.
    m.os.files.insert(KEPT.into(), b"volume 900\nrepeat \xff\nx".to_vec());
    let m = Music::new(m.os, "/m", 900, 600, look::JINX);
    assert_eq!((m.volume, m.shuffle, m.repeat), (100, false, Repeat::Off));
}

#[test]
fn shuffled_each_comes_once_and_repeats_go_on() {
    let mut m = music("/m");
    m.act(Act::Shuffle);
    m.start(1);
    let mut order = m.order.clone();
    assert_eq!((order[0], m.now()), (1, Some(1)));
    order.sort();
    assert_eq!(order, [0, 1, 2, 3]);
    let mut m = music("/m/a.wav");
    m.act(Act::Repeat);
    m.act(Act::Repeat);
    assert_eq!(m.repeat, Repeat::One);
    ticks(&mut m, 350);
    assert_eq!(m.now(), Some(0));
    assert!(m.os.heard.iter().all(|f| f[0] == 1000) && m.os.heard.len() > 100_000);
    m.act(Act::Repeat);
    m.act(Act::Repeat);
    m.at = 3;
    m.follow();
    assert_eq!(m.now(), Some(0), "round to the first");
}

#[test]
fn titles_are_told_if_asked_for_and_covers_are_shown() {
    let mut m = music("/m/live/c.mp3");
    assert!(m.os.told.is_empty());
    let c = m.cover.as_ref().unwrap();
    assert_eq!((c.w, c.h, c.px[0]), (200, 200, 0xff3065c9));
    m.act(Act::Tell);
    m.start(0);
    assert_eq!(m.os.told, ["Été à Genève/The Oscillators"]);
}

#[test]
fn another_folder_and_no_card() {
    let mut m = music("/m");
    m.event(Event::Key('o' as u32));
    m.field = Some(Field::new("/nowhere"));
    m.event(Event::Key(key::ENTER));
    assert_eq!((m.message.as_str(), m.tracks.len()), ("no folder /nowhere", 4));
    m.field = Some(Field::new("/m/live"));
    m.event(Event::Key(key::ENTER));
    assert!(m.field.is_none());
    assert_eq!((m.folder.as_str(), m.tracks.len()), ("/m/live", 1));
    m.os.silent = true;
    m.event(Event::Key(key::ENTER));
    ticks(&mut m, 5);
    assert_eq!((m.message.as_str(), m.now()), ("no sound card found", None));
    let mut m = music("/none");
    for k in [' ' as u32, key::ENTER, key::RIGHT, key::DOWN, 'n' as u32, 's' as u32] {
        m.event(Event::Key(k));
        ticks(&mut m, 2);
    }
    paint(&mut m);
}

#[test]
fn everything_has_its_place_in_each_language_and_look() {
    for glass in [false, true] {
        ui::set_glass(glass);
        for l in 0..4 {
            lang::set(l);
            for (w, h) in [(900, 600), (680, 420), (560, 360), (1278, 735)] {
                let mut m = Music::new(files(), "/m/live/c.mp3", w, h, look::JINX);
                m.repeat = Repeat::One;
                ticks(&mut m, 3);
                paint(&mut m);
                let mut all: Vec<Rect> = m.buttons().iter().map(|b| b.0).collect();
                all.push(Rect::new(m.loudness().x - 22, m.loudness().y, 132, 6));
                for (i, a) in all.iter().enumerate() {
                    assert_eq!(a.intersect(Rect::new(0, 0, w, h)), *a);
                    for b in &all[..i] {
                        assert!(a.intersect(*b).is_empty(), "{a:?} on {b:?} in {l} at {w}");
                    }
                }
                for (r, _, label, _) in m.buttons() {
                    assert!(ui::width(label) + 8 <= r.w, "{label}");
                }
            }
        }
    }
}
