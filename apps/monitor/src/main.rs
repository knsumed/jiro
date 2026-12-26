//! monitor: the programs that run, what each uses of the processor and the
//! memory, and the last minute of the whole machine.
//!
//! The letters typed look for a program; Delete ends the one chosen, after a
//! question. jinxed tells all this only to arcane's own programs that the
//! user started, and ends one only for the window with the keys.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p monitor --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use jui::{answers, key, ui, Button, Canvas, Event, Field, List, Next, Rect};

mod draw;

#[cfg(not(test))]
jrt::entry!(main);

/// How often it looks, and how many times it shows: a minute.
const EVERY_MS: u64 = 1000;
pub const SHOWN: usize = 60;
const TOP: i32 = 40;
const HEAD: i32 = 26;
const GRAPHS: i32 = 150;
const ROW: i32 = 26;

/// jinxed, as the app sees it (the tests have their own).
pub trait Os {
    /// What `jinxed::watch` writes.
    fn machine(&mut self) -> Option<String>;
    fn stop(&mut self, id: u32) -> bool;
    fn time_ms(&mut self) -> u64;
}

#[cfg_attr(test, allow(dead_code))]
struct Jinxed;

impl Os for Jinxed {
    fn machine(&mut self) -> Option<String> {
        jrt::sys::machine()
    }
    fn stop(&mut self, id: u32) -> bool {
        jrt::sys::stop(id)
    }
    fn time_ms(&mut self) -> u64 {
        jrt::sys::time_ms()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub id: u32,
    /// As `jinxed::watch` has it.
    kind: char,
    ns: u64,
    pub memory: u64,
    pub name: String,
    /// What it used of the processor since the last look, in 1/1000.
    pub part: u32,
}

impl Program {
    pub fn kind(&self) -> &'static str {
        match self.kind {
            'l' => "Linux",
            's' => t!("service"),
            _ => "arcane",
        }
    }

    /// jsh and this window are not ended from here.
    fn can_end(&self) -> bool {
        !matches!(self.kind, 'j' | 'm')
    }
}

/// The numbers of the first line.
#[derive(Clone, Copy, Default)]
struct Totals {
    ms: u64,
    busy: u64,
    idle: u64,
    memory: u64,
    free: u64,
    /// Received and sent, read and written.
    moved: [u64; 4],
    /// In tenths of a degree, 0: not known.
    heat: u64,
}

/// One look at the machine: the processor in 1/1000, the memory in use, and
/// bytes a second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub cpu: u32,
    pub memory: u64,
    pub moved: [u64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Kind,
    Cpu,
    Memory,
}

pub struct Monitor<O: Os> {
    os: O,
    w: i32,
    h: i32,
    accent: u32,
    next: u64,
    last: Totals,
    all: Vec<Program>,
    /// Those that show, in their order: places in `all`.
    rows: Vec<usize>,
    pub looks: Vec<Look>,
    /// The program chosen: it stays, wherever it goes in the list.
    chosen: Option<u32>,
    list: List,
    by: Column,
    /// The smallest, or A, first.
    up: bool,
    search: Field,
    /// The program that is to end, if the user says yes.
    ask: Option<(u32, String)>,
    message: String,
}

fn parse(s: &str) -> Option<(Totals, Vec<Program>)> {
    let mut lines = s.lines();
    let n: Vec<u64> = lines.next()?.split('\t').map_while(|n| n.parse().ok()).collect();
    let &[ms, own, jinxed, idle, memory, free, r, s, dr, dw, heat] = n.as_slice() else { return None };
    let programs = lines.filter_map(|l| {
        let mut f = l.splitn(5, '\t');
        let (id, kind) = (f.next()?.parse().ok()?, f.next()?.chars().next()?);
        Some(Program { id, kind, ns: f.next()?.parse().ok()?, memory: f.next()?.parse().ok()?, name: String::from(f.next()?), part: 0 })
    });
    Some((Totals { ms, busy: own.saturating_add(jinxed), idle, memory, free, moved: [r, s, dr, dw], heat }, programs.collect()))
}

/// `n` bytes in words.
pub fn size(n: u64) -> String {
    let (unit, shift) = match n {
        0..=1023 => return text!("{} B", n),
        // Before it would say 1024.
        1024..=1_048_063 => (t!("KiB"), 10),
        1_048_064..=1_073_217_535 => (t!("MiB"), 20),
        _ => (t!("GiB"), 30),
    };
    let tenths = ((n as u128 * 10 + (1 << (shift - 1))) >> shift) as u64;
    if tenths < 100 { alloc::format!("{}{}{} {unit}", tenths / 10, lang::point(), tenths % 10) } else { alloc::format!("{} {unit}", (tenths + 5) / 10) }
}

/// 1/1000 as percent.
pub fn percent(n: u32) -> String {
    alloc::format!("{}{}{} %", n / 10, lang::point(), n % 10)
}

impl<O: Os> Monitor<O> {
    fn new(os: O, w: i32, h: i32, accent: u32) -> Monitor<O> {
        let mut m = Monitor {
            os,
            w,
            h,
            accent,
            next: 0,
            last: Totals::default(),
            all: Vec::new(),
            rows: Vec::new(),
            looks: Vec::new(),
            chosen: None,
            list: List::new(ROW),
            by: Column::Cpu,
            up: false,
            search: Field::new(""),
            ask: None,
            message: String::new(),
        };
        m.look();
        m
    }

    fn look(&mut self) {
        self.next = self.os.time_ms() + EVERY_MS;
        let Some((now, mut all)) = self.os.machine().as_deref().and_then(parse) else {
            self.message = String::from(t!("arcane does not tell this window what runs"));
            return;
        };
        let was = core::mem::replace(&mut self.last, now);
        let (busy, idle) = (now.busy.saturating_sub(was.busy), now.idle.saturating_sub(was.idle));
        let all_ns = (busy as u128 + idle as u128).max(1);
        let part = |ns: u64| (ns as u128 * 1000 / all_ns).min(1000) as u32;
        // The first time, nothing is known of the last second.
        if was.ms > 0 {
            for p in &mut all {
                // One that is new used all of it since.
                let before = self.all.iter().find(|o| o.id == p.id).map_or(0, |o| o.ns);
                p.part = part(p.ns.saturating_sub(before));
            }
            let ms = now.ms.saturating_sub(was.ms).max(1) as u128;
            let moved = core::array::from_fn(|i| (now.moved[i].saturating_sub(was.moved[i]) as u128 * 1000 / ms) as u64);
            self.looks.push(Look { cpu: part(busy), memory: now.memory.saturating_sub(now.free), moved });
            if self.looks.len() > SHOWN {
                self.looks.remove(0);
            }
        }
        self.all = all;
        self.arrange();
    }

    /// Which programs show, and in which order.
    fn arrange(&mut self) {
        let wanted = self.search.text.trim().to_lowercase();
        let mut rows: Vec<usize> = (0..self.all.len()).filter(|&i| self.all[i].name.to_lowercase().contains(&wanted)).collect();
        let all = &self.all;
        rows.sort_by(|&a, &b| {
            let (a, b) = (&all[a], &all[b]);
            let by_name = || a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id));
            let o = match self.by {
                Column::Name => by_name(),
                Column::Kind => a.kind().cmp(b.kind()),
                Column::Cpu => a.part.cmp(&b.part),
                Column::Memory => a.memory.cmp(&b.memory),
            };
            // Those that are the same stay in the order of their names.
            if self.up { o } else { o.reverse() }.then_with(by_name)
        });
        self.rows = rows;
        let at = self.chosen.and_then(|id| self.rows.iter().position(|&i| self.all[i].id == id));
        if at.is_none() {
            self.chosen = None;
        }
        self.list.at = at.unwrap_or(0);
        let area = self.list_area();
        // The list does not move by itself, but there may be less of it.
        self.list.wheel(0, self.rows.len(), area);
    }

    fn row(&self, i: usize) -> &Program {
        &self.all[self.rows[i]]
    }

    fn the_chosen(&self) -> Option<&Program> {
        self.chosen.and_then(|id| self.all.iter().find(|p| p.id == id))
    }

    fn graphs(&self) -> Rect {
        Rect::new(0, self.h - GRAPHS, self.w, GRAPHS)
    }

    fn list_area(&self) -> Rect {
        Rect::new(0, TOP + HEAD, self.w, self.h - TOP - HEAD - GRAPHS)
    }

    /// The question takes the place of the graphs' top.
    fn strip(&self) -> Rect {
        Rect::new(0, self.graphs().y - 44, self.w, 44)
    }

    fn answers(&self) -> (Rect, Rect) {
        answers(self.strip(), t!("end it"), t!("cancel"))
    }

    fn field_area(&self) -> Rect {
        Rect::new(10, 8, 260.min(self.w / 2 - 20), 24)
    }

    fn end_button(&self) -> (Rect, Button) {
        let w = ui::width(t!("end the program")) + 24;
        let on = self.ask.is_none() && self.the_chosen().is_some_and(Program::can_end);
        (Rect::new(self.w - 10 - w, 7, w, 26), if on { Button::Plain } else { Button::Off })
    }

    /// The right ends of the columns but the first, and what they are.
    fn columns(&self) -> [(Column, &'static str, i32); 4] {
        let edge = self.w - jui::SCROLLBAR - 14;
        [
            (Column::Name, t!("program"), 16),
            (Column::Kind, t!("kind"), edge - 240),
            (Column::Cpu, t!("processor"), edge - 110),
            (Column::Memory, t!("memory"), edge),
        ]
    }

    fn sort_by(&mut self, c: Column) {
        // Words from A on, numbers from the biggest.
        self.up = if self.by == c { !self.up } else { matches!(c, Column::Name | Column::Kind) };
        self.by = c;
        self.arrange();
    }

    fn choose(&mut self, i: usize) {
        self.chosen = self.rows.get(i).map(|&i| self.all[i].id);
    }

    fn ask_to_end(&mut self) {
        if let Some(p) = self.the_chosen().filter(|p| p.can_end()) {
            self.ask = Some((p.id, p.name.clone()));
            self.message.clear();
        }
    }

    fn answer(&mut self, yes: bool) {
        let Some((id, name)) = self.ask.take() else { return };
        if yes {
            self.message = if self.os.stop(id) { text!("{} has ended", name) } else { text!("{} could not be ended", name) };
            self.look();
        }
    }

    fn key(&mut self, k: u32) -> Next {
        if self.ask.is_some() {
            match k {
                key::ENTER => self.answer(true),
                key::ESCAPE => self.answer(false),
                _ => return Next::Same,
            }
            return Next::Redraw;
        }
        let area = self.list_area();
        match k {
            key::DELETE => self.ask_to_end(),
            key::ESCAPE if self.search.text.is_empty() => return Next::Quit,
            key::ESCAPE => {
                self.search = Field::new("");
                self.arrange();
            }
            // The arrow down goes to the first when none is chosen.
            key::DOWN if self.chosen.is_none() => self.choose(self.list.top),
            key::HOME | key::END | key::UP | key::DOWN | key::PAGE_UP | key::PAGE_DOWN => {
                self.list.key(k, self.rows.len(), area);
                self.choose(self.list.at);
            }
            k if self.search.key(k) => self.arrange(),
            _ => return Next::Same,
        }
        Next::Redraw
    }

    fn click(&mut self, x: i32, y: i32) -> Next {
        if self.ask.is_some() {
            let (yes, no) = self.answers();
            if yes.contains(x, y) || no.contains(x, y) {
                self.answer(yes.contains(x, y));
                return Next::Redraw;
            }
            return Next::Same;
        }
        let area = self.list_area();
        if self.end_button().0.contains(x, y) {
            self.ask_to_end();
        } else if self.field_area().contains(x, y) {
            let r = self.field_area();
            self.search.click(x, r);
        } else if (TOP..TOP + HEAD).contains(&y) {
            let c = self.columns();
            // Up to the end of the word of each.
            self.sort_by(c.into_iter().skip(1).find(|c| x <= c.2 && x > c.2 - 110).map_or(Column::Name, |c| c.0));
        } else if let Some((i, _)) = self.list.click(x, y, 0, self.rows.len(), area) {
            self.choose(i);
        }
        Next::Redraw
    }
}

impl<O: Os> jui::App for Monitor<O> {
    fn event(&mut self, e: Event) -> Next {
        match e {
            Event::Key(k) => self.key(k),
            Event::Click { x, y } => self.click(x, y),
            Event::Wheel(n) => {
                let area = self.list_area();
                self.list.wheel(n, self.rows.len(), area);
                Next::Redraw
            }
            _ => Next::Same,
        }
    }

    fn tick(&mut self) -> Next {
        if self.os.time_ms() < self.next {
            return Next::Same;
        }
        self.look();
        Next::Redraw
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
    }

    fn draw(&mut self, c: &mut Canvas) {
        draw::draw(self, c);
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(_: &str) -> i64 {
    jui::run("monitor", 860, 600, |w, h, accent| Monitor::new(Jinxed, w, h, accent))
}

#[cfg(test)]
mod tests;
