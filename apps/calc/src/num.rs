//! Decimal numbers of 72 digits: what is typed is exact, + - and * are as
//! long as they fit, and all else is rounded far behind what shows.

use alloc::string::String;
use core::cmp::Ordering;

/// A digit of ours is nine decimal ones.
const BASE: u64 = 1_000_000_000;
const N: usize = 8;
/// Numbers go from 10^-9999 to 10^9999.
const FAR: i32 = 1111;
/// How many decimal digits show.
pub const SHOWN: usize = 28;

/// 0.d0 d1 d2… times BASE^exp; d0 is not 0, but in the number 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Num {
    minus: bool,
    exp: i32,
    d: [u32; N],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// It cannot be read.
    Typed,
    /// Divided by 0.
    Zero,
    /// The function has no value there.
    None,
    TooBig,
}

type Result<T = Num> = core::result::Result<T, Error>;

pub const ZERO: Num = Num { minus: false, exp: 0, d: [0; N] };

const fn whole(n: u32) -> Num {
    let mut d = [0; N];
    d[0] = n;
    Num { minus: false, exp: if n == 0 { 0 } else { 1 }, d }
}

pub const ONE: Num = whole(1);
pub const TWO: Num = whole(2);
const HALF: Num = Num { minus: false, exp: 0, d: [500_000_000, 0, 0, 0, 0, 0, 0, 0] };
/// 3.14159…, 2.71828… and the logarithm of 10, rounded at the last digit.
pub const PI: Num = Num { minus: false, exp: 1, d: [3, 141592653, 589793238, 462643383, 279502884, 197169399, 375105820, 974944592] };
pub const E: Num = Num { minus: false, exp: 1, d: [2, 718281828, 459045235, 360287471, 352662497, 757247093, 699959574, 966967628] };
const LN10: Num = Num { minus: false, exp: 1, d: [2, 302585092, 994045684, 17991454, 684364207, 601101488, 628772976, 33327901] };

impl Num {
    /// From digits after a point at BASE^exp, more of them than fit.
    fn made(minus: bool, mut exp: i32, digits: &[u32]) -> Result {
        let Some(first) = digits.iter().position(|d| *d != 0) else { return Ok(ZERO) };
        exp -= first as i32;
        let digits = &digits[first..];
        let mut d = [0; N];
        let n = digits.len().min(N);
        d[..n].copy_from_slice(&digits[..n]);
        // A half goes up.
        if digits.get(N).is_some_and(|d| *d as u64 >= BASE / 2) {
            let mut i = N;
            loop {
                if i == 0 {
                    // All of them were 999999999.
                    d = [0; N];
                    d[0] = 1;
                    exp += 1;
                    break;
                }
                i -= 1;
                d[i] += 1;
                if (d[i] as u64) < BASE {
                    break;
                }
                d[i] = 0;
            }
        }
        match exp {
            _ if exp <= -FAR => Ok(ZERO),
            _ if exp >= FAR => Err(Error::TooBig),
            _ => Ok(Num { minus, exp, d }),
        }
    }

    pub fn from(n: i64) -> Num {
        let a = n.unsigned_abs();
        let digits = [(a / BASE / BASE) as u32, (a / BASE % BASE) as u32, (a % BASE) as u32];
        Num::made(n < 0, 3, &digits).unwrap_or(ZERO)
    }

    pub fn is_zero(&self) -> bool {
        self.d[0] == 0
    }

    pub fn neg(self) -> Num {
        Num { minus: !self.minus && !self.is_zero(), ..self }
    }

    pub fn abs(self) -> Num {
        Num { minus: false, ..self }
    }

    /// Which is further from 0.
    fn farther(&self, o: &Num) -> Ordering {
        match (self.is_zero(), o.is_zero()) {
            (false, false) => (self.exp, self.d).cmp(&(o.exp, o.d)),
            (a, b) => b.cmp(&a),
        }
    }

    pub fn less(&self, o: &Num) -> bool {
        match (self.minus, o.minus) {
            (false, false) => self.farther(o).is_lt(),
            (true, true) => self.farther(o).is_gt(),
            (minus, _) => minus,
        }
    }

    pub fn add(self, o: Num) -> Result {
        let (a, b) = if self.farther(&o).is_lt() { (o, self) } else { (self, o) };
        if b.is_zero() {
            return Ok(a);
        }
        let shift = (a.exp - b.exp) as usize;
        if shift > N {
            return Ok(a);
        }
        // a's digits, one before them and all of b's.
        let mut sum = [0i64; 2 * N + 2];
        for i in 0..N {
            sum[1 + i] += a.d[i] as i64;
            sum[1 + i + shift] += if a.minus == b.minus { b.d[i] as i64 } else { -(b.d[i] as i64) };
        }
        let mut digits = [0u32; 2 * N + 2];
        let mut over = 0;
        for i in (0..sum.len()).rev() {
            let v = sum[i] + over;
            over = v.div_euclid(BASE as i64);
            digits[i] = v.rem_euclid(BASE as i64) as u32;
        }
        let r = Num::made(a.minus, a.exp + 1, &digits)?;
        // What is left of numbers that were rounded and should be the same:
        // 1/3 - 0.33… is 0, not 10^-72.
        // shortcut: 1 + 10^-65 - 1 is 0 too, until numbers know if they are
        // exact.
        Ok(if a.minus != b.minus && r.exp < a.exp - (N as i32 - 2) { ZERO } else { r })
    }

    pub fn sub(self, o: Num) -> Result {
        self.add(o.neg())
    }

    pub fn mul(self, o: Num) -> Result {
        let mut digits = [0u32; 2 * N];
        for i in (0..N).rev() {
            let mut over = 0u64;
            for j in (0..N).rev() {
                let v = self.d[i] as u64 * o.d[j] as u64 + digits[i + j + 1] as u64 + over;
                digits[i + j + 1] = (v % BASE) as u32;
                over = v / BASE;
            }
            digits[i] = over as u32;
        }
        Num::made(self.minus != o.minus, self.exp + o.exp, &digits)
    }

    pub fn div(self, o: Num) -> Result {
        if o.is_zero() {
            return Err(Error::Zero);
        }
        // As on paper: what is left, and how many times `o` is in it.
        let mut left = [0u32; N + 1];
        left[1..].copy_from_slice(&self.d);
        let mut digits = [0u32; N + 2];
        for q in &mut digits {
            let times = |k: u64| {
                let (mut r, mut over) = ([0u32; N + 1], 0);
                for i in (0..N).rev() {
                    let v = o.d[i] as u64 * k + over;
                    r[i + 1] = (v % BASE) as u32;
                    over = v / BASE;
                }
                r[0] = over as u32;
                r
            };
            let (mut low, mut high) = (0, BASE);
            while high - low > 1 {
                let k = (low + high) / 2;
                if times(k) <= left { low = k } else { high = k }
            }
            *q = low as u32;
            let mut under = 0;
            for (l, t) in left.iter_mut().zip(times(low)).rev() {
                let v = *l as i64 - t as i64 - under;
                under = (v < 0) as i64;
                *l = (v + under * BASE as i64) as u32;
            }
            // The next digit: nothing is left at the front.
            left.rotate_left(1);
        }
        Num::made(self.minus != o.minus, self.exp - o.exp + 1, &digits)
    }

    /// The whole number next to it, towards 0.
    fn whole_part(self) -> Num {
        let n = self.exp.clamp(0, N as i32) as usize;
        let mut r = self;
        r.d[n..].fill(0);
        if n == 0 { ZERO } else { r }
    }

    /// The nearest whole number; a half goes away from 0.
    fn near(self) -> Result {
        let half = if self.minus { HALF.neg() } else { HALF };
        Ok(self.add(half)?.whole_part())
    }

    /// As an i64, if it is a whole number of up to 18 digits.
    pub fn int(&self) -> Option<i64> {
        if self.is_zero() {
            return Some(0);
        }
        if !(1..=2).contains(&self.exp) || self.d[self.exp as usize..].iter().any(|d| *d != 0) {
            return None;
        }
        let n = self.d[..self.exp as usize].iter().fold(0, |n, d| n * BASE as i64 + *d as i64);
        Some(if self.minus { -n } else { n })
    }

    fn is_whole(&self) -> bool {
        self.whole_part() == *self
    }

    /// 10 to the `n`.
    pub fn ten_to(n: i32) -> Result {
        Num::made(false, n.div_euclid(9) + 1, &[10u32.pow(n.rem_euclid(9) as u32)])
    }

    /// Reads digits, a point, and perhaps an "e" with a power of ten.
    pub fn parse(s: &str) -> Result {
        let (digits, power) = s.split_once('e').unwrap_or((s, "0"));
        let power: i32 = power.parse().ok().filter(|p| (-20_000..=20_000).contains(p)).ok_or(Error::TooBig)?;
        let (before, after) = digits.split_once('.').unwrap_or((digits, ""));
        if before.len() + after.len() == 0 {
            return Err(Error::Typed);
        }
        let all = || before.bytes().chain(after.bytes());
        if !all().all(|b| b.is_ascii_digit()) {
            return Err(Error::Typed);
        }
        // Past what fits, one more digit does the rounding.
        let zeros = all().take_while(|b| *b == b'0').count();
        let mut d = [0u32; N + 1];
        for (i, b) in all().skip(zeros).take(9 * (N + 1)).enumerate() {
            d[i / 9] += (b - b'0') as u32 * 10u32.pow(8 - i as u32 % 9);
        }
        // The point is this far after the first digit in `d`.
        let point = before.len() as i32 - zeros as i32 + power;
        Num::made(false, 0, &d)?.mul(Num::ten_to(point)?)
    }

    /// The first `n` digits, rounded, and where the point goes: after so
    /// many of them.
    fn decimal(&self, n: usize) -> (String, i32) {
        let mut digits: alloc::vec::Vec<u8> = self.d.iter().flat_map(|d| alloc::format!("{d:09}").into_bytes()).collect();
        let mut point = self.exp * 9;
        let zeros = digits.iter().take_while(|b| **b == b'0').count();
        digits.drain(..zeros);
        point -= zeros as i32;
        let up = digits.get(n).is_some_and(|b| *b >= b'5');
        digits.truncate(n);
        if up {
            while digits.last() == Some(&b'9') {
                digits.pop();
            }
            match digits.last_mut() {
                Some(b) => *b += 1,
                None => {
                    digits.push(b'1');
                    point += 1;
                }
            }
        }
        while digits.last() == Some(&b'0') {
            digits.pop();
        }
        (String::from_utf8(digits).unwrap_or_default(), point)
    }

    /// As it shows, `point` between the whole and the rest.
    pub fn show(&self, point: char) -> String {
        if self.is_zero() {
            return String::from("0");
        }
        let (digits, at) = self.decimal(SHOWN);
        let mut s = String::from(if self.minus { "-" } else { "" });
        let zeros = |n: i32| core::iter::repeat_n('0', n.max(0) as usize);
        if !(-6..=SHOWN as i32).contains(&at) {
            s += &digits[..1];
            if digits.len() > 1 {
                s.push(point);
                s += &digits[1..];
            }
            s += &alloc::format!("e{}", at - 1);
        } else if at <= 0 {
            s += "0";
            s.push(point);
            s.extend(zeros(-at));
            s += &digits;
        } else {
            let at = at as usize;
            s += &digits[..at.min(digits.len())];
            s.extend(zeros(at as i32 - digits.len() as i32));
            if digits.len() > at {
                s.push(point);
                s += &digits[at..];
            }
        }
        s
    }

    pub fn sqrt(self) -> Result {
        if self.minus {
            return Err(Error::None);
        }
        if self.is_zero() {
            return Ok(ZERO);
        }
        // Newton's way, from a power of ten near it.
        let mut x = Num::ten_to(self.decimal(1).1.div_euclid(2))?;
        for _ in 0..12 {
            x = x.add(self.div(x)?)?.mul(HALF)?;
        }
        // An exact one stays exact.
        let short = x.rounded()?;
        Ok(if short.mul(short)? == self { short } else { x })
    }

    /// Without the digits that rounding may have changed.
    fn rounded(self) -> Result {
        Num::made(self.minus, self.exp, &self.d[..N - 1])?.add(match self.d[N - 1] as u64 >= BASE / 2 {
            true => Num { minus: self.minus, exp: self.exp - (N as i32 - 2), d: ONE.d },
            false => ZERO,
        })
    }

    /// The sum of terms from `first`, each made of the one before, until
    /// they are too small to count.
    fn series(first: Num, mut next: impl FnMut(Num, i64) -> Result) -> Result {
        let (mut sum, mut term) = (first, first);
        for k in 1..200 {
            term = next(term, k)?;
            if term.is_zero() || term.exp < sum.exp - N as i32 {
                break;
            }
            sum = sum.add(term)?;
        }
        Ok(sum)
    }

    pub fn exp(self) -> Result {
        // 10^k times e^r, with r small.
        let k = self.div(LN10)?.near()?;
        let Some(k) = k.int().filter(|k| k.abs() < 11_000) else {
            return if self.minus { Ok(ZERO) } else { Err(Error::TooBig) };
        };
        let r = self.sub(LN10.mul(Num::from(k))?)?.div(Num::from(64))?;
        let mut y = Num::series(ONE, |t, k| t.mul(r)?.div(Num::from(k)))?;
        for _ in 0..6 {
            y = y.mul(y)?;
        }
        y.mul(Num::ten_to(k as i32)?)
    }

    pub fn ln(self) -> Result {
        if self.minus || self.is_zero() {
            return Err(Error::None);
        }
        // Of m times 10^k, with m from 0.1 to 1, by Halley's way: each turn
        // has three times the digits.
        let k = self.decimal(9 * N).1;
        let m = self.div(Num::ten_to(k)?)?;
        let mut y = ONE.neg();
        for _ in 0..7 {
            let e = y.exp()?;
            y = y.add(m.sub(e)?.div(m.add(e)?)?.mul(TWO)?)?;
        }
        y.add(LN10.mul(Num::from(k as i64))?)
    }

    pub fn log10(self) -> Result {
        if self.minus || self.is_zero() {
            return Err(Error::None);
        }
        let (digits, point) = self.decimal(9 * N);
        // Exact for the powers of ten.
        if digits == "1" { Ok(Num::from(point as i64 - 1)) } else { self.ln()?.div(LN10) }
    }

    pub fn pow(self, to: Num) -> Result {
        if let Some(n) = to.int().filter(|n| n.abs() <= 100_000) {
            if n < 0 {
                return ONE.div(self.pow(to.neg())?);
            }
            let (mut r, mut square, mut n) = (ONE, self, n);
            while n > 0 {
                if n & 1 == 1 {
                    r = r.mul(square)?;
                }
                n >>= 1;
                if n > 0 {
                    square = square.mul(square)?;
                }
            }
            return Ok(r);
        }
        match (self.is_zero(), self.minus) {
            (true, _) if to.minus => Err(Error::Zero),
            (true, _) => Ok(ZERO),
            (_, true) if !to.is_whole() => Err(Error::None),
            // As high as this, whether it is even decides the sign only for
            // -1; anything else is too big, or 0.
            (_, true) => {
                let odd = !to.mul(HALF)?.is_whole();
                let r = self.neg().pow(to)?;
                Ok(if odd { r.neg() } else { r })
            }
            _ => to.mul(self.ln()?)?.exp(),
        }
    }

    pub fn factorial(self) -> Result {
        let n = self.int().filter(|n| *n >= 0).ok_or(if self.is_whole() && !self.minus { Error::TooBig } else { Error::None })?;
        if n > 3300 {
            return Err(Error::TooBig);
        }
        (2..=n).try_fold(ONE, |r, k| r.mul(Num::from(k)))
    }

    /// The sine and the cosine, `quarter` being a quarter of a circle.
    fn turn(self, quarter: Num) -> Result<(Num, Num)> {
        let k = self.div(quarter)?.near()?;
        // Past this, too few digits would be left of where in the circle.
        let k = k.int().ok_or(Error::TooBig)?;
        let r = self.sub(quarter.mul(Num::from(k))?)?.div(quarter)?.mul(PI)?.mul(HALF)?;
        let minus = r.mul(r)?.neg();
        let sin = Num::series(r, |t, k| t.mul(minus)?.div(Num::from(2 * k * (2 * k + 1))))?;
        let cos = Num::series(ONE, |t, k| t.mul(minus)?.div(Num::from(2 * k * (2 * k - 1))))?;
        Ok(match k.rem_euclid(4) {
            0 => (sin, cos),
            1 => (cos, sin.neg()),
            2 => (sin.neg(), cos.neg()),
            _ => (cos.neg(), sin),
        })
    }

    pub fn sin(self, quarter: Num) -> Result {
        Ok(self.turn(quarter)?.0)
    }

    pub fn cos(self, quarter: Num) -> Result {
        Ok(self.turn(quarter)?.1)
    }

    pub fn tan(self, quarter: Num) -> Result {
        let (sin, cos) = self.turn(quarter)?;
        if cos.is_zero() { Err(Error::None) } else { sin.div(cos) }
    }

    pub fn atan(self, quarter: Num) -> Result {
        if ONE.less(&self.abs()) {
            let rest = ONE.div(self)?.atan(quarter)?;
            return if self.minus { quarter.neg() } else { quarter }.sub(rest);
        }
        // Half the angle, three times, for few terms.
        let mut x = self;
        for _ in 0..3 {
            x = x.div(ONE.add(ONE.add(x.mul(x)?)?.sqrt()?)?)?;
        }
        let minus = x.mul(x)?.neg();
        let mut power = x;
        let a = Num::series(x, |_, k| {
            power = power.mul(minus)?;
            power.div(Num::from(2 * k + 1))
        })?;
        a.mul(Num::from(16))?.div(PI)?.mul(quarter)
    }

    pub fn asin(self, quarter: Num) -> Result {
        let rest = ONE.sub(self.mul(self)?)?;
        match self.abs() {
            a if ONE.less(&a) => Err(Error::None),
            ONE => Ok(if self.minus { quarter.neg() } else { quarter }),
            _ => self.div(rest.sqrt()?)?.atan(quarter),
        }
    }

    pub fn acos(self, quarter: Num) -> Result {
        quarter.sub(self.asin(quarter)?)
    }
}
