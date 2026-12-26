//! What the player does: the list, what plays, and the keys.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use jaudio::{Resampler, Sound};
use jinxed::image;
use jrt::sound::{AT_ONCE, QUEUE, RATE};
use jrt::window::Media;
use jui::{key, look, ui, Button, Canvas, Event, Field, List, Next, Rect};

use crate::Os;

pub const MUSIC: &str = "/arcane/home/music";
/// Folders in folders that are looked in, and the most files and folders
/// taken.
const DEEP: usize = 4;
const FILES_MAX: usize = 5000;
const FOLDERS_MAX: usize = 500;
/// A tick goes on until this many frames are queued: enough for the time a
/// window takes to draw, little enough for the volume to follow the hand.
const FULL: usize = RATE as usize / 4;
/// With less than this left, only the sound is worked on.
const LOW: usize = RATE as usize / 8;
/// How far the arrows go.
const STEP_MS: u64 = 5000;
/// "previous" goes to the start of a title that played this long.
const START_MS: u64 = 3000;
/// The side of the cover's square, and the most memory one may take.
pub const COVER: i32 = 200;
const COVER_BYTES: u64 = 48 << 20;
pub const ROW: i32 = 26;
pub const TOP: i32 = 40;
pub const BAR: i32 = 92;

pub struct Track {
    pub path: String,
    /// Its title, or its name without the ending.
    pub title: String,
    pub artist: String,
    pub album: String,
    /// None until the file was looked at; 0 if it does not say.
    pub ms: Option<u64>,
    /// It is no sound arcane knows.
    pub bad: bool,
}

/// What plays, or is held.
struct Playing {
    track: usize,
    sound: Sound,
    resampler: Resampler,
    /// Made from it, and not taken by jinxed yet.
    made: Vec<[i16; 2]>,
    /// Nothing more comes from the file.
    ended: bool,
}

pub struct Cover {
    pub px: Vec<u32>,
    pub w: usize,
    pub h: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Off,
    All,
    One,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Previous,
    Play,
    Next,
    Shuffle,
    Repeat,
    Tell,
    Folder,
}

/// What the button holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    /// The place in the title, let go at this many ms.
    Place(u64),
    Volume,
}

pub struct Music<O: Os> {
    os: O,
    pub w: i32,
    pub h: i32,
    pub accent: u32,
    pub folder: String,
    pub tracks: Vec<Track>,
    /// The next one to look at for its title and its length.
    looked: usize,
    pub list: List,
    playing: Option<Playing>,
    pub held: bool,
    /// What jinxed has still to play, in frames.
    queued: usize,
    /// The order they play in, and where in it: tracks' numbers, turned
    /// round by `shuffle`.
    order: Vec<usize>,
    at: usize,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Titles are shown when they start.
    tells: bool,
    /// In percent.
    pub volume: i32,
    pub cover: Option<Cover>,
    hand: Option<Held>,
    /// Typing the folder to open.
    pub field: Option<Field>,
    pub message: String,
    /// How many did not open one after the other.
    failed: usize,
    /// What the window shows of the time, to draw it when it changes.
    shown: (u64, i32),
    /// What is in `KEPT`.
    kept: (i32, bool, Repeat),
}

/// The volume, `shuffle` and `repeat`, as they were left.
pub const KEPT: &str = "/arcane/home/.music/settings.txt";
const REPEATS: [(Repeat, &str); 3] = [(Repeat::Off, "off"), (Repeat::All, "all"), (Repeat::One, "one")];

/// Is it a file for this app, by its name?
fn is_sound(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| ["wav", "flac", "mp3", "ogg", "oga"].iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// "3:05", "1:02:09".
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s < 3600 { format!("{}:{:02}", s / 60, s % 60) } else { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) }
}

impl<O: Os> Music<O> {
    /// Opens `start`: a folder, or a file to play at once.
    pub fn new(os: O, start: &str, w: i32, h: i32, accent: u32) -> Music<O> {
        let mut m = Music {
            os,
            w,
            h,
            accent,
            folder: String::new(),
            tracks: Vec::new(),
            looked: 0,
            list: List::new(ROW),
            playing: None,
            held: false,
            queued: 0,
            order: Vec::new(),
            at: 0,
            shuffle: false,
            repeat: Repeat::Off,
            tells: false,
            volume: 100,
            cover: None,
            hand: None,
            field: None,
            message: String::new(),
            failed: 0,
            shown: (0, 0),
            kept: (100, false, Repeat::Off),
        };
        m.recall();
        m.go(start);
        m
    }

    fn recall(&mut self) {
        let mut b = [0; 128];
        let n = self.os.open(KEPT).map_or(0, |mut f| f.read(0, &mut b));
        for (key, value) in String::from_utf8_lossy(&b[..n]).lines().filter_map(|l| l.split_once(' ')) {
            match key {
                "volume" => self.volume = value.parse().map_or(100, |v: i32| v.clamp(0, 100)),
                "shuffle" => self.shuffle = value == "on",
                "repeat" => self.repeat = REPEATS.iter().find(|r| r.1 == value).map_or(Repeat::Off, |r| r.0),
                _ => {}
            }
        }
        self.kept = (self.volume, self.shuffle, self.repeat);
    }

    /// Writes them when one changed, but not while the volume is held.
    fn keep(&mut self) {
        let now = (self.volume, self.shuffle, self.repeat);
        if now != self.kept && self.hand.is_none() {
            self.kept = now;
            let repeat = REPEATS.iter().find(|r| r.0 == now.2).map_or("off", |r| r.1);
            self.os.keep(&format!("volume {}\nshuffle {}\nrepeat {repeat}\n", now.0, if now.1 { "on" } else { "off" }));
        }
    }

    /// Opens a folder, or a file to play at once.
    fn go(&mut self, start: &str) {
        if self.load(start) {
            return;
        }
        let folder = start.rsplit_once('/').map_or("/", |p| p.0);
        // The one asked for, whatever its name ends with.
        if self.load(folder) && !self.tracks.iter().any(|t| t.path == start) {
            self.add(String::from(start));
            self.sort();
        }
        if let Some(i) = self.tracks.iter().position(|t| t.path == start) {
            self.start(i);
        }
    }

    /// Takes the sounds of `folder` and of the folders in it; false if there
    /// is no such folder.
    fn load(&mut self, folder: &str) -> bool {
        let folder = if folder.len() > 1 { folder.trim_end_matches('/') } else { folder };
        let Some(names) = self.os.list(folder) else { return false };
        self.stop();
        self.tracks.clear();
        self.folder = String::from(folder);
        let mut to_look = Vec::from([(String::from(folder), names, DEEP)]);
        let mut folders = 0;
        while let Some((folder, names, deep)) = to_look.pop() {
            for n in names {
                let path = format!("{}/{n}", folder.trim_end_matches('/'));
                if let Some(inside) = path.strip_suffix('/') {
                    if deep > 0 && !n.starts_with('.') && folders < FOLDERS_MAX {
                        folders += 1;
                        if let Some(names) = self.os.list(inside) {
                            to_look.push((String::from(inside), names, deep - 1));
                        }
                    }
                } else if is_sound(&n) && self.tracks.len() < FILES_MAX {
                    self.add(path);
                }
            }
        }
        self.sort();
        true
    }

    fn add(&mut self, path: String) {
        let name = path.rsplit_once('/').map_or(path.as_str(), |p| p.1);
        let title = String::from(name.rsplit_once('.').map_or(name, |n| n.0));
        self.tracks.push(Track { path, title, artist: String::new(), album: String::new(), ms: None, bad: false });
    }

    fn sort(&mut self) {
        self.tracks.sort_by_cached_key(|t| t.path.to_lowercase());
        (self.looked, self.list) = (0, List::new(ROW));
        self.arrange(0);
    }

    /// The order from now on, `first` being where it is.
    fn arrange(&mut self, first: usize) {
        // Shuffled: it is the first, and all the others come after it.
        self.order = (0..self.tracks.len()).collect();
        self.at = first.min(self.order.len().saturating_sub(1));
        if self.shuffle && !self.order.is_empty() {
            self.order.swap(0, self.at);
            self.at = 0;
            for i in (2..self.order.len()).rev() {
                let k = 1 + (self.os.random() % i as u64) as usize;
                self.order.swap(i, k);
            }
        }
    }

    pub fn now(&self) -> Option<usize> {
        self.playing.as_ref().map(|p| p.track)
    }

    fn stop(&mut self) {
        (self.playing, self.cover, self.held) = (None, None, false);
        if self.queued > 0 {
            self.send(&[], true);
        }
    }

    /// `jrt::sound::play`: how many it took.
    fn send(&mut self, frames: &[[i16; 2]], anew: bool) -> usize {
        match self.os.play(frames, self.held, anew) {
            Some((n, queued)) => {
                self.queued = queued;
                n
            }
            None => 0,
        }
    }

    /// Plays track `i` from its start, and those after it in the order.
    fn start(&mut self, i: usize) {
        if self.shuffle {
            self.arrange(i);
        }
        self.at = self.order.iter().position(|t| *t == i).unwrap_or(0);
        self.held = false;
        self.send(&[], true);
        self.open();
    }

    /// Opens the track the order is at: it follows what is queued.
    fn open(&mut self) {
        self.playing = None;
        self.cover = None;
        let Some(&i) = self.order.get(self.at) else { return };
        let area = self.list_area();
        self.list.choose(i, self.tracks.len(), area);
        self.looked_at(i);
        let sound = self.os.open(&self.tracks[i].path).ok_or(jaudio::Error::Damaged).and_then(Sound::open);
        let mut sound = match sound {
            Ok(s) => s,
            Err(e) => {
                let why = match e {
                    jaudio::Error::Unknown => t!("it is no sound arcane knows"),
                    jaudio::Error::Unsupported => t!("arcane does not play sounds of this kind yet"),
                    jaudio::Error::Damaged => t!("it could not be read"),
                };
                self.message = text!("{}: {}", self.tracks[i].title, why);
                self.failed += 1;
                return;
            }
        };
        (self.message, self.failed) = (String::new(), 0);
        if self.os.play(&[], false, false).is_none() {
            self.message = String::from(t!("no sound card found"));
            return;
        }
        self.cover = sound.cover().and_then(|b| cover(&b));
        if self.tells {
            let t = &self.tracks[i];
            self.os.tell(&t.title, &t.artist);
        }
        self.playing = Some(Playing { track: i, resampler: Resampler::new(sound.rate, RATE), sound, made: Vec::new(), ended: false });
    }

    /// Takes the title, the artist and the length of track `i`.
    fn looked_at(&mut self, i: usize) {
        let Some(t) = self.tracks.get_mut(i).filter(|t| t.ms.is_none()) else { return };
        t.ms = Some(0);
        match self.os.open(&t.path).ok_or(jaudio::Error::Damaged).and_then(Sound::open) {
            Ok(s) => {
                t.ms = Some((s.frames as u128 * 1000 / s.rate.max(1) as u128) as u64);
                if !s.tags.title.is_empty() {
                    t.title = s.tags.title;
                }
                (t.artist, t.album) = (s.tags.artist, s.tags.album);
            }
            Err(_) => t.bad = true,
        }
    }

    /// The next one in the order, or the one before; what is queued goes.
    fn skip(&mut self, on: bool) {
        let n = self.order.len();
        if n == 0 {
            return;
        }
        if !on && self.place() > START_MS {
            return self.seek(0);
        }
        self.at = if on { (self.at + 1) % n } else { (self.at + n - 1) % n };
        self.held = false;
        self.send(&[], true);
        self.open();
    }

    /// The one that plays is over: what comes after it.
    fn follow(&mut self) {
        if self.repeat != Repeat::One {
            if self.at + 1 >= self.order.len() {
                if self.repeat == Repeat::Off {
                    // The last of it plays to its end.
                    self.playing = None;
                    self.cover = None;
                    return;
                }
                self.at = 0;
                if self.shuffle {
                    let first = (self.os.random() % self.order.len() as u64) as usize;
                    self.arrange(first);
                }
            } else {
                self.at += 1;
            }
        }
        self.open();
    }

    fn toggle(&mut self) {
        if self.playing.is_none() {
            return self.start(self.list.at);
        }
        self.held = !self.held;
        self.send(&[], false);
    }

    fn seek(&mut self, ms: u64) {
        let Some(p) = &mut self.playing else { return };
        if p.sound.seek((ms as u128 * p.sound.rate as u128 / 1000) as u64).is_err() {
            self.message = String::from(t!("it could not be read"));
            return;
        }
        (p.resampler, p.ended) = (Resampler::new(p.sound.rate, RATE), false);
        p.made.clear();
        self.send(&[], true);
    }

    /// Where it is heard, in ms.
    pub fn place(&self) -> u64 {
        if let Some(Held::Place(ms)) = self.hand {
            return ms;
        }
        let Some(p) = &self.playing else { return 0 };
        let read = p.sound.position() as u128 * 1000 / p.sound.rate.max(1) as u128;
        (read as u64).saturating_sub(((p.made.len() + self.queued) * 1000 / RATE as usize) as u64)
    }

    /// How long the one that plays is, in ms.
    pub fn length(&self) -> u64 {
        self.now().and_then(|i| self.tracks[i].ms).unwrap_or(0)
    }

    /// Keeps jinxed's queue full.
    fn feed(&mut self) {
        while self.queued < FULL {
            let Some(p) = &mut self.playing else { return };
            if p.made.is_empty() {
                if p.ended {
                    self.follow();
                    // Not all files one after the other in one go.
                    return;
                }
                let mut frames = Vec::new();
                p.ended = !matches!(p.sound.next(&mut frames), Ok(true));
                let mut out = Vec::new();
                p.resampler.push(&frames, &mut out);
                if p.ended {
                    p.resampler.end(&mut out);
                }
                // By the ear, half as loud is about a tenth of the power.
                let v = (self.volume as i64).pow(2);
                p.made = out.into_iter().map(|f| f.map(|s| ((s as i64 * v / 10_000 + 128) >> 8).clamp(-32768, 32767) as i16)).collect();
                continue;
            }
            let n = p.made.len().min(AT_ONCE).min(QUEUE - self.queued.min(QUEUE));
            let part: Vec<_> = p.made.drain(..n).collect();
            if self.send(&part, false) < n {
                // No card any more.
                self.playing = None;
                self.message = String::from(t!("no sound card found"));
                return;
            }
        }
    }

    pub fn act(&mut self, a: Act) {
        match a {
            Act::Previous => self.skip(false),
            Act::Next => self.skip(true),
            Act::Play => self.toggle(),
            Act::Shuffle => {
                self.shuffle = !self.shuffle;
                self.arrange(self.now().unwrap_or(self.list.at));
            }
            Act::Repeat => {
                self.repeat = match self.repeat {
                    Repeat::Off => Repeat::All,
                    Repeat::All => Repeat::One,
                    Repeat::One => Repeat::Off,
                }
            }
            Act::Tell => self.tells = !self.tells,
            Act::Folder => {
                self.field = match self.field {
                    Some(_) => None,
                    None => Some(Field::new(&self.folder)),
                }
            }
        }
    }

    pub fn bar(&self) -> Rect {
        Rect::new(0, self.h - BAR, self.w, BAR)
    }

    /// The cover and what plays, on the left; nothing in a small window.
    pub fn side(&self) -> Rect {
        Rect::new(0, TOP, if self.w >= 680 { COVER + 36 } else { 0 }, self.h - BAR - TOP)
    }

    pub fn list_area(&self) -> Rect {
        let x = self.side().right();
        Rect::new(x, TOP + 28, self.w - x, self.h - BAR - TOP - 28)
    }

    pub fn field_area(&self) -> Rect {
        Rect::new(10, 8, self.buttons()[0].0.x - 20, 24)
    }

    /// The bar that shows the place in the title.
    pub fn progress(&self) -> Rect {
        Rect::new(74, self.bar().y + 14, self.w - 148, 6)
    }

    pub fn loudness(&self) -> Rect {
        Rect::new(self.w - 16 - 110, self.bar().y + 60, 110, 6)
    }

    pub fn buttons(&self) -> Vec<(Rect, Act, &'static str, Button)> {
        let kind = |on| if on { Button::Main } else { Button::Plain };
        let wide = |s| ui::width(s) + 22;
        let folder = t!("folder");
        let mut b = Vec::from([(Rect::new(self.w - 10 - wide(folder), 7, wide(folder), 26), Act::Folder, folder, Button::Plain)]);
        let (y, middle) = (self.bar().y + 50, self.w / 2);
        let some = if self.tracks.is_empty() { Button::Off } else { Button::Plain };
        b.push((Rect::new(middle - 66, y, 40, 26), Act::Previous, "", some));
        b.push((Rect::new(middle - 22, y - 5, 44, 36), Act::Play, "", some));
        b.push((Rect::new(middle + 26, y, 40, 26), Act::Next, "", some));
        // As wide for each of its words.
        let again = match self.repeat {
            Repeat::One => t!("repeat one"),
            _ => t!("repeat"),
        };
        let mut x = 14;
        for (act, label, w, on) in [
            (Act::Shuffle, t!("shuffle"), wide(t!("shuffle")), self.shuffle),
            (Act::Repeat, again, wide(t!("repeat one")).max(wide(t!("repeat"))), self.repeat != Repeat::Off),
        ] {
            // Only where there is room for it; the keys do the same.
            if x + w < middle - 74 {
                b.push((Rect::new(x, y, w, 26), act, label, kind(on)));
            }
            x += w + 6;
        }
        let tell = t!("show titles");
        let x = self.loudness().x - 34 - wide(tell);
        if x > middle + 74 {
            b.push((Rect::new(x, y, wide(tell), 26), Act::Tell, tell, kind(self.tells)));
        }
        b
    }

    /// The hand is at `x` on the place or the volume.
    fn pull(&mut self, x: i32) {
        match self.hand {
            Some(Held::Place(_)) => {
                let r = self.progress();
                let part = (x - r.x).clamp(0, r.w) as u64;
                self.hand = Some(Held::Place(self.length() * part / r.w.max(1) as u64));
            }
            Some(Held::Volume) => {
                let r = self.loudness();
                self.volume = (x - r.x).clamp(0, r.w) * 100 / r.w;
            }
            None => {}
        }
    }

    fn click(&mut self, x: i32, y: i32) -> Next {
        let r = self.field_area();
        if let Some(f) = self.field.as_mut().filter(|_| r.contains(x, y)) {
            f.click(x, r);
            return Next::Redraw;
        }
        if let Some((_, a, _, kind)) = self.buttons().into_iter().find(|b| b.0.contains(x, y)) {
            if kind != Button::Off {
                self.act(a);
            }
            return Next::Redraw;
        }
        // Some pixels around the thin bars are theirs.
        let near = |r: Rect| Rect::new(r.x - 6, r.y - 8, r.w + 12, r.h + 16).contains(x, y);
        if self.length() > 0 && near(self.progress()) {
            self.hand = Some(Held::Place(0));
            self.pull(x);
        } else if near(self.loudness()) {
            self.hand = Some(Held::Volume);
            self.pull(x);
        } else {
            let (now, area) = (self.os.time_ms(), self.list_area());
            if let Some((i, true)) = self.list.click(x, y, now, self.tracks.len(), area) {
                self.start(i);
            }
        }
        Next::Redraw
    }

    fn key(&mut self, k: u32) -> Next {
        if let Some(f) = &mut self.field {
            match k {
                key::ESCAPE => self.field = None,
                key::ENTER => {
                    let to = String::from(f.text.trim());
                    if to.starts_with('/') && self.load(&to) {
                        (self.field, self.message) = (None, String::new());
                    } else {
                        self.message = text!("no folder {}", to);
                    }
                }
                _ => drop(f.key(k)),
            }
            return Next::Redraw;
        }
        let area = self.list_area();
        match k {
            key::ENTER if !self.tracks.is_empty() => self.start(self.list.at),
            key::LEFT => self.seek(self.place().saturating_sub(STEP_MS)),
            key::RIGHT => {
                let to = self.place() + STEP_MS;
                if self.length() == 0 || to < self.length() { self.seek(to) } else { self.skip(true) }
            }
            k if self.list.key(k, self.tracks.len(), area) => {}
            k => match char::from_u32(k) {
                Some(' ') => self.toggle(),
                Some('n') => self.skip(true),
                Some('p') => self.skip(false),
                Some('s') => self.act(Act::Shuffle),
                Some('r') => self.act(Act::Repeat),
                Some('t') => self.act(Act::Tell),
                Some('o') => self.act(Act::Folder),
                Some('+' | '=') => self.volume = (self.volume + 5).min(100),
                Some('-') => self.volume = (self.volume - 5).max(0),
                _ => return Next::Same,
            },
        }
        Next::Redraw
    }

    /// What the bar has to show: the second, and the pixel.
    fn moment(&self) -> (u64, i32) {
        let (place, length) = (self.place(), self.length());
        (place / 1000, (place * self.progress().w as u64).checked_div(length).unwrap_or(0) as i32)
    }
}

/// The picture of a file, as small as it shows.
fn cover(b: &[u8]) -> Option<Cover> {
    let i = image::info_filling(b, COVER as u32, COVER as u32).ok()?;
    // shortcut: it is read in one go, so a huge one can stop the sound for a
    // moment as a title starts; past this it is not shown.
    if i.w as u64 * i.h as u64 * 4 + i.scratch as u64 > COVER_BYTES {
        return None;
    }
    let (iw, ih) = (i.w as usize, i.h as usize);
    let mut px = alloc::vec![0; iw * ih];
    let mut scratch = alloc::vec![0; i.scratch];
    image::decode(b, &i, &mut scratch, &mut px).ok()?;
    // All of it in the square.
    let side = COVER as usize;
    let (w, h) = if iw >= ih { (side, (ih * side / iw).max(1)) } else { ((iw * side / ih).max(1), side) };
    let mut small = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            small.push(image::average_over(&px, iw, image::span(x, w, iw, 0), image::span(y, h, ih, 0), look::BLACK) | 0xFF00_0000);
        }
    }
    Some(Cover { px: small, w, h })
}

impl<O: Os> jui::App for Music<O> {
    fn event(&mut self, e: Event) -> Next {
        match e {
            Event::Key(k) => self.key(k),
            Event::Click { x, y } => self.click(x, y),
            Event::Drag { x, .. } if self.hand.is_some() => {
                self.pull(x);
                Next::Redraw
            }
            Event::Release { .. } => match self.hand.take() {
                Some(Held::Place(ms)) => {
                    self.seek(ms);
                    Next::Redraw
                }
                _ => Next::Same,
            },
            Event::Wheel(n) => {
                let area = self.list_area();
                self.list.wheel(n, self.tracks.len(), area);
                Next::Redraw
            }
            Event::Media(m) => {
                match m {
                    Media::Play => self.toggle(),
                    Media::Next => self.skip(true),
                    Media::Previous => self.skip(false),
                    Media::Stop => self.stop(),
                }
                Next::Redraw
            }
            _ => Next::Same,
        }
    }

    fn dropped(&mut self, path: String, _: i32, _: i32) -> Next {
        self.go(&path);
        Next::Redraw
    }

    fn tick(&mut self) -> Next {
        self.keep();
        let had = (self.now(), self.at, self.failed);
        if self.playing.is_some() || self.queued > 0 {
            self.send(&[], false);
        }
        if !self.held {
            self.feed();
        }
        // One that does not open: the next one, until all were tried.
        if self.failed > 0 && self.playing.is_none() {
            if self.failed < self.order.len() && self.at + 1 < self.order.len() {
                self.at += 1;
                self.open();
            } else {
                self.failed = 0;
            }
            return Next::Redraw;
        }
        // The titles and lengths of the others, one at a time.
        if self.looked < self.tracks.len() && (self.playing.is_none() || self.held || self.queued >= LOW) {
            self.looked_at(self.looked);
            self.looked += 1;
            // The list shows some of them at once.
            if self.looked % 8 == 0 || self.looked == self.tracks.len() {
                return Next::Redraw;
            }
        }
        let shown = self.moment();
        if shown != self.shown || had != (self.now(), self.at, self.failed) {
            self.shown = shown;
            return Next::Redraw;
        }
        Next::Same
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
    }

    fn draw(&mut self, c: &mut Canvas) {
        crate::draw::draw(self, c);
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
