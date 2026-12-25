//! calc: a calculator. What is typed is worked out while it is typed; Enter
//! keeps it in the list above, where a click brings it back.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p calc --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::t;

use jui::ui::{self, mac};
use jui::{button, key, look, Button, Canvas, Event, Field, Next, Rect, CELL_H};
use num::{Error, Num, ZERO};

mod num;
mod sum;

#[cfg(not(test))]
jrt::entry!(main);

const COLUMNS: i32 = 7;
const ROWS: i32 = 5;
const GAP: i32 = 6;
/// The highest keys, the line typed and the result, and a line of the past.
const KEY_H: i32 = 44;
const FIELD_H: i32 = 28;
const RESULT_H: i32 = 44;
const LINE_H: i32 = 22;
/// How many sums are kept.
const KEPT: usize = 200;

/// What a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    /// Types this.
    Type(&'static str),
    /// Types this, or the other one after "inv".
    Of(&'static str, &'static str),
    Inverse,
    Degrees,
    Clear,
    Back,
    Equals,
}

use Press::*;

const KEYS: [[Press; COLUMNS as usize]; ROWS as usize] = [
    [Inverse, Degrees, Type("!"), Clear, Type("("), Type(")"), Type("÷")],
    [Of("sin", "asin"), Of("cos", "acos"), Of("tan", "atan"), Type("7"), Type("8"), Type("9"), Type("×")],
    [Of("ln", "exp"), Of("log", "10^"), Of("sqrt", "²"), Type("4"), Type("5"), Type("6"), Type("-")],
    [Type("^"), Type("pi"), Type("e"), Type("1"), Type("2"), Type("3"), Type("+")],
    [Type("ans"), Type("%"), Back, Type("0"), Type("."), Equals, Equals],
];

struct Past {
    typed: String,
    result: String,
}

struct Calc {
    w: i32,
    h: i32,
    accent: u32,
    field: Field,
    past: Vec<Past>,
    /// How many of the past are below the window's end of it.
    back: usize,
    /// The last result.
    ans: Num,
    /// What is typed was worked out: the result, or why there is none.
    result: Option<Result<Num, Error>>,
    /// Enter was pressed on what has no result: it says why.
    says: bool,
    degrees: bool,
    inverse: bool,
}

impl Calc {
    fn new(w: i32, h: i32, accent: u32) -> Calc {
        let (field, past) = (Field::new(""), Vec::new());
        Calc { w, h, accent, field, past, back: 0, ans: ZERO, result: None, says: false, degrees: true, inverse: false }
    }

    fn work_out(&mut self) {
        self.result = sum::value(&self.field.text, self.ans, self.degrees);
        self.says = false;
    }

    /// Types `s`; an operation at the start goes on with the last result.
    fn put(&mut self, s: &str) {
        if self.field.text.is_empty() && !self.past.is_empty() && s.starts_with(['+', '-', '×', '÷', '^', '%', '!', '²']) {
            self.field = Field::new("ans");
        }
        for c in s.chars() {
            self.field.key(c as u32);
        }
        self.work_out();
    }

    fn equals(&mut self) {
        match self.result {
            Some(Ok(v)) => {
                if self.past.len() == KEPT {
                    self.past.remove(0);
                }
                self.past.push(Past { typed: core::mem::take(&mut self.field.text), result: v.show(lang::point()) });
                self.ans = v;
                self.field = Field::new("");
                (self.result, self.back) = (None, 0);
            }
            Some(Err(_)) => self.says = true,
            None => {}
        }
    }

    fn press(&mut self, p: Press) {
        match p {
            Type(".") => self.put(lang::point().encode_utf8(&mut [0; 4])),
            Type(s) => self.put(s),
            Of(a, b) => {
                let s = if self.inverse { b } else { a };
                self.put(s);
                if !s.ends_with(['^', '²']) {
                    self.put("(");
                }
                self.inverse = false;
            }
            Inverse => self.inverse = !self.inverse,
            Degrees => {
                self.degrees = !self.degrees;
                self.work_out();
            }
            Clear => {
                // Twice: the past goes too.
                if self.field.text.is_empty() {
                    (self.past, self.ans, self.back) = (Vec::new(), ZERO, 0);
                }
                self.field = Field::new("");
                self.work_out();
            }
            Back => {
                self.field.key(key::BACKSPACE);
                self.work_out();
            }
            Equals => self.equals(),
        }
    }

    fn label(&self, p: Press) -> String {
        String::from(match p {
            Type(".") => return String::from(lang::point()),
            Type("-") => "–",
            Type(s) => s,
            Of(_, "10^") if self.inverse => "10^x",
            Of(_, "²") if self.inverse => "x²",
            Of(a, b) => if self.inverse { b } else { a },
            Inverse => "inv",
            Degrees => if self.degrees { t!("deg") } else { t!("rad") },
            Clear => "C",
            Back => "←",
            Equals => "=",
        })
    }

    fn key_h(&self) -> i32 {
        ((self.h - FIELD_H - RESULT_H - 3 * LINE_H - 20) / ROWS - GAP).clamp(20, KEY_H)
    }

    /// The keys; the last of a row may be two wide.
    fn keys(&self) -> Vec<(Rect, Press)> {
        let (h, all) = (self.key_h(), self.w - 2 * 10 + GAP);
        let top = self.h - 10 + GAP - ROWS * (h + GAP);
        let x = |c: i32| 10 + all * c / COLUMNS;
        let mut keys: Vec<(Rect, Press)> = Vec::new();
        for (row, r) in KEYS.iter().zip(0..) {
            for (&p, c) in row.iter().zip(0..) {
                match keys.last_mut().filter(|k| k.1 == p) {
                    Some(k) => k.0.w = x(c + 1) - GAP - k.0.x,
                    None => keys.push((Rect::new(x(c), top + r * (h + GAP), x(c + 1) - x(c) - GAP, h), p)),
                }
            }
        }
        keys
    }

    fn result_area(&self) -> Rect {
        let keys = self.h - 10 + GAP - ROWS * (self.key_h() + GAP);
        Rect::new(10, keys - RESULT_H - 6, self.w - 20, RESULT_H)
    }

    fn field_area(&self) -> Rect {
        Rect::new(10, self.result_area().y - FIELD_H, self.w - 20, FIELD_H)
    }

    fn past_area(&self) -> Rect {
        Rect::new(0, 4, self.w, self.field_area().y - 10)
    }

    /// The past that shows, the last one lowest.
    fn lines(&self) -> impl Iterator<Item = (usize, Rect)> + '_ {
        let a = self.past_area();
        (0..self.past.len() - self.back).rev().zip(1..).map(move |(i, k)| (i, Rect::new(a.x, a.bottom() - k * LINE_H, a.w, LINE_H))).take_while(move |l| l.1.y >= a.y)
    }

    fn key(&mut self, k: u32) -> Next {
        match k {
            key::ENTER => self.equals(),
            k if k == '=' as u32 => self.equals(),
            key::ESCAPE => {
                self.field = Field::new("");
                self.work_out();
            }
            // The sums before, one after the other.
            key::UP | key::DOWN => {
                let at = self.past.iter().rposition(|p| p.typed == self.field.text);
                let to = match (k, at) {
                    (key::UP, None) => self.past.len().checked_sub(1),
                    (key::UP, Some(i)) => Some(i.saturating_sub(1)),
                    (_, i) => i.map(|i| i + 1),
                };
                if let Some(p) = to.and_then(|i| self.past.get(i)) {
                    self.field = Field::new(&p.typed);
                    self.work_out();
                }
            }
            // The result, when nothing is typed that could be copied.
            COPY if self.field.text.is_empty() => {
                if let Some(p) = self.past.last() {
                    #[cfg(not(test))]
                    jrt::sys::clip_set(&p.result);
                    #[cfg(test)]
                    let _ = p;
                }
            }
            k => match char::from_u32(k).filter(|c| !c.is_control() && (*c as u32) < 0xE000) {
                Some(c) => self.put(sum::nice(c).encode_utf8(&mut [0; 4])),
                None if self.field.key(k) => self.work_out(),
                None => return Next::Same,
            },
        }
        Next::Redraw
    }

    fn click(&mut self, x: i32, y: i32) {
        let field = self.field_area();
        if field.contains(x, y) {
            return self.field.click(x, field);
        }
        if let Some((_, p)) = self.keys().into_iter().find(|k| k.0.contains(x, y)) {
            return self.press(p);
        }
        // Its result goes where the cursor is; on the left half, the sum.
        let line = self.lines().find(|l| l.1.contains(x, y)).map(|l| l.0);
        if let Some(p) = line.map(|i| &self.past[i]) {
            if x < self.w / 2 {
                self.field = Field::new(&p.typed);
                self.work_out();
            } else {
                let s = p.result.clone();
                self.put(&s);
            }
        }
    }
}

/// Ctrl+C.
const COPY: u32 = 3;

fn why(e: Error) -> &'static str {
    match e {
        Error::Typed => t!("this cannot be read"),
        Error::Zero => t!("nothing can be divided by 0"),
        Error::None => t!("it has no value"),
        Error::TooBig => t!("it is too big"),
    }
}

impl jui::App for Calc {
    fn event(&mut self, e: Event) -> Next {
        match e {
            Event::Key(k) => return self.key(k),
            Event::Click { x, y } => self.click(x, y),
            Event::Wheel(n) => {
                let fit = (self.past_area().h / LINE_H) as usize;
                let most = self.past.len().saturating_sub(fit);
                // Up the wheel, back in time.
                self.back = (self.back as i64 - 2 * n as i64).clamp(0, most as i64) as usize;
            }
            _ => return Next::Same,
        }
        Next::Redraw
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h, self.back) = (w, h, 0);
    }

    fn draw(&mut self, c: &mut Canvas) {
        let glass = ui::glass();
        let (text, dim, grey) = if glass { (mac::TEXT, mac::DIM, mac::GREY) } else { (look::TEXT, look::DIM, look::GREY) };
        c.fill(c.bounds(), if glass { ui::CLEAR } else { look::PANEL });
        let right = self.w - 16;
        for (i, r) in self.lines() {
            let p = &self.past[i];
            let result = ui::fit(&format!("= {}", p.result), self.w - 120);
            let x = right - ui::width(&result);
            ui::text(c, x, r.y + 3, &result, dim);
            ui::text(c, 16, r.y + 3, &ui::fit(&p.typed, x - 28), grey);
        }
        self.field.draw(c, self.field_area(), true, self.accent);
        let r = self.result_area();
        match (self.result, self.past.last()) {
            (Some(Err(e)), _) if self.says => {
                let s = why(e);
                ui::words(c, right - ui::width(s), r.y + (r.h - CELL_H) / 2, s, if glass { 0xff8d85 } else { self.accent });
            }
            (Some(Ok(v)), _) => big(c, r, &v.show(lang::point()), dim),
            (None, Some(p)) => big(c, r, &p.result, text),
            (None, None) => big(c, r, "0", text),
            // Not at the end yet, most of the time.
            _ => {}
        }
        for (r, p) in self.keys() {
            let kind = match p {
                Equals => Button::Main,
                Inverse if self.inverse => Button::Main,
                _ => Button::Plain,
            };
            let digit = matches!(p, Type(s) if s.starts_with(|c: char| c.is_ascii_digit() || c == '.'));
            // The digits are a little lighter.
            if digit && glass {
                ui::round(c, r, 7, 0xffffff, 26);
            }
            // As they are typed: no capital on glass either.
            button(c, r, "", kind, self.accent);
            let label = self.label(p);
            ui::text(c, r.x + (r.w - ui::width(&label)) / 2, r.y + (r.h - CELL_H) / 2, &label, text);
        }
    }
}

/// The result, in the biggest letters it fits in.
fn big(c: &mut Canvas, r: Rect, s: &str, colour: u32) {
    let right = r.right() - 6;
    if ui::glass() {
        let w = mac::TITLE.width(s);
        if w <= r.w - 12 {
            ui::letters(c, mac::TITLE, right - w, r.y + (r.h - 32) / 2, s, colour);
            return;
        }
    } else if jui::text_width(s, 2) <= r.w - 12 {
        c.text(right - jui::text_width(s, 2), r.y + (r.h - 2 * CELL_H) / 2, s, colour, 2, false);
        return;
    }
    let s = ui::fit(s, r.w - 12);
    ui::text(c, right - ui::width(&s), r.y + (r.h - CELL_H) / 2, &s, colour);
}

#[cfg_attr(test, allow(dead_code))]
fn main(_: &str) -> i64 {
    jui::run("calc", 460, 500, Calc::new)
}

#[cfg(test)]
mod tests;
