//! Works out what is typed: "2+3×4", "sqrt(2)^2", "200+10%".

use alloc::vec::Vec;

use crate::num::{Error, Num, E, PI, TWO};

type Result<T = Num> = core::result::Result<T, Error>;

/// Parentheses, signs and powers in each other, for the stack.
const DEEP: usize = 60;

#[derive(Clone, Copy)]
enum Token {
    Num(Num),
    Do(char),
    Of(fn(Num, Num) -> Result),
}

fn named(name: &str, last: Num) -> Result<Token> {
    Ok(match name {
        "pi" | "π" => Token::Num(PI),
        "e" => Token::Num(E),
        "ans" => Token::Num(last),
        "x" => Token::Do('*'),
        "sqrt" => Token::Of(|a, _| a.sqrt()),
        "sin" => Token::Of(Num::sin),
        "cos" => Token::Of(Num::cos),
        "tan" => Token::Of(Num::tan),
        "asin" => Token::Of(Num::asin),
        "acos" => Token::Of(Num::acos),
        "atan" => Token::Of(Num::atan),
        "ln" => Token::Of(|a, _| a.ln()),
        "log" => Token::Of(|a, _| a.log10()),
        "exp" => Token::Of(|a, _| a.exp()),
        "abs" => Token::Of(|a, _| Ok(a.abs())),
        _ => return Err(Error::Typed),
    })
}

fn tokens(s: &str, last: Num) -> Result<Vec<Token>> {
    let mut all = Vec::new();
    let mut rest = s.trim_start();
    while let Some(c) = rest.chars().next() {
        let n = if c.is_ascii_digit() || matches!(c, '.' | ',') {
            let mut n = rest.find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ',')).unwrap_or(rest.len());
            // "2e5" and "2e-5" are numbers, "2e" is twice e.
            if let Some(power) = rest[n..].strip_prefix(['e', 'E']) {
                let digits = power.strip_prefix(['-', '+']).unwrap_or(power);
                let k = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
                if k > 0 {
                    n = rest.len() - digits.len() + k;
                }
            }
            all.push(Token::Num(Num::parse(&rest[..n].replace(',', ".").to_lowercase())?));
            n
        } else if c.is_alphabetic() {
            let n = rest.find(|c: char| !c.is_alphabetic()).unwrap_or(rest.len());
            all.push(named(&rest[..n].to_lowercase(), last)?);
            n
        } else {
            all.push(match c {
                '√' => named("sqrt", last)?,
                '×' | '·' => Token::Do('*'),
                '÷' | ':' => Token::Do('/'),
                '–' | '−' => Token::Do('-'),
                '²' => Token::Do('²'),
                '+' | '-' | '*' | '/' | '^' | '(' | ')' | '%' | '!' => Token::Do(c),
                _ => return Err(Error::Typed),
            });
            c.len_utf8()
        };
        rest = rest[n..].trim_start();
    }
    Ok(all)
}

struct Sum {
    all: Vec<Token>,
    at: usize,
    deep: usize,
    /// A quarter of a circle, in the unit in use.
    quarter: Num,
}

impl Sum {
    fn next(&self) -> Option<Token> {
        self.all.get(self.at).copied()
    }

    fn is(&mut self, c: char) -> bool {
        let yes = matches!(self.next(), Some(Token::Do(d)) if d == c);
        self.at += yes as usize;
        yes
    }

    fn sum(&mut self) -> Result {
        let mut a = self.product()?.0;
        loop {
            let minus = if self.is('+') {
                false
            } else if self.is('-') {
                true
            } else {
                return Ok(a);
            };
            let (mut b, percent) = self.product()?;
            // "200+10%" is 220, as on every calculator.
            if percent {
                b = a.mul(b)?;
            }
            a = if minus { a.sub(b)? } else { a.add(b)? };
        }
    }

    /// Its value, and if it was nothing but a number of percent.
    fn product(&mut self) -> Result<(Num, bool)> {
        let from = self.at;
        let mut a = self.signed()?;
        let percent = self.at == from + 2 && matches!(self.all[from + 1], Token::Do('%'));
        loop {
            if self.is('*') {
                a = a.mul(self.signed()?)?;
            } else if self.is('/') {
                a = a.div(self.signed()?)?;
            } else if matches!(self.next(), Some(Token::Num(_) | Token::Of(_) | Token::Do('('))) {
                // "2pi", "3(4+5)"
                a = a.mul(self.power()?)?;
            } else {
                return Ok((a, percent && self.at == from + 2));
            }
        }
    }

    fn deeper(&mut self, f: impl FnOnce(&mut Self) -> Result) -> Result {
        self.deep += 1;
        if self.deep > DEEP {
            return Err(Error::Typed);
        }
        let r = f(self);
        self.deep -= 1;
        r
    }

    fn signed(&mut self) -> Result {
        if self.is('-') {
            return Ok(self.deeper(Self::signed)?.neg());
        }
        if self.is('+') {
            return self.deeper(Self::signed);
        }
        self.power()
    }

    fn power(&mut self) -> Result {
        let a = self.behind()?;
        // 2^3^2 is 2^9.
        if self.is('^') { a.pow(self.deeper(Self::signed)?) } else { Ok(a) }
    }

    fn behind(&mut self) -> Result {
        let mut a = self.one()?;
        loop {
            if self.is('!') {
                a = a.factorial()?;
            } else if self.is('%') {
                a = a.div(Num::from(100))?;
            } else if self.is('²') {
                a = a.pow(TWO)?;
            } else {
                return Ok(a);
            }
        }
    }

    fn one(&mut self) -> Result {
        let t = self.next().ok_or(Error::Typed)?;
        self.at += 1;
        match t {
            Token::Num(n) => Ok(n),
            // "sin 30", "sqrt(2)^2" is 2.
            Token::Of(f) => {
                let a = self.deeper(Self::one)?;
                f(a, self.quarter)
            }
            Token::Do('(') => {
                let a = self.deeper(Self::sum)?;
                // One left open at the end is closed there.
                if self.is(')') || self.next().is_none() { Ok(a) } else { Err(Error::Typed) }
            }
            Token::Do(_) => Err(Error::Typed),
        }
    }
}

/// The value of `s`, "ans" in it being `last`; None if nothing is typed.
pub fn value(s: &str, last: Num, degrees: bool) -> Option<Result> {
    let all = match tokens(s, last) {
        Ok(all) if all.is_empty() => return None,
        Ok(all) => all,
        Err(e) => return Some(Err(e)),
    };
    let quarter = if degrees { Ok(Num::from(90)) } else { PI.div(TWO) };
    Some(quarter.and_then(|quarter| {
        let mut s = Sum { all, at: 0, deep: 0, quarter };
        let v = s.sum()?;
        if s.at == s.all.len() { Ok(v) } else { Err(Error::Typed) }
    }))
}

/// How it is written in the history: with signs, not the keyboard's stars.
pub fn nice(c: char) -> char {
    match c {
        '*' => '×',
        '/' => '÷',
        c => c,
    }
}
