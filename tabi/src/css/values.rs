//! Property values: colours, lengths (with `calc()`, `min()`, `max()`,
//! `clamp()`), keywords, and the table of properties tabi understands.
//! Shorthands are expanded here into longhands ([`Prop`]) so the cascade
//! only ever deals with one slot per longhand.

use alloc::string::String;
use alloc::vec::Vec;

use super::tokenizer::{block_end, Tok, Token};
use crate::style::{Align, Display, ListStyle, WhiteSpace};

/// The viewport tabi lays pages out for, in CSS pixels.
pub const VIEWPORT_WIDTH: i32 = 1024;
pub const VIEWPORT_HEIGHT: i32 = 768;

// ---------------------------------------------------------------- numbers

/// Rounds half away from zero; saturates, NaN gives 0.
pub(crate) fn round(x: f32) -> i32 {
    if x >= 0.0 { (x + 0.5) as i32 } else { (x - 0.5) as i32 }
}

fn floorf(x: f64) -> f64 {
    let t = x as i64 as f64;
    if t > x { t - 1.0 } else { t }
}

// ---------------------------------------------------------------- components

/// One top-level component value: a token, or a function / block with
/// the tokens inside it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Comp<'a> {
    pub tok: &'a Tok,
    /// The tokens between the brackets (empty for plain tokens).
    pub args: &'a [Tok],
}

impl<'a> Comp<'a> {
    pub fn ident(&self) -> Option<&'a str> {
        match &self.tok.t {
            Token::Ident(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn is_ident(&self, k: &str) -> bool {
        self.ident().is_some_and(|s| s.eq_ignore_ascii_case(k))
    }

    pub fn function(&self) -> Option<&'a str> {
        match &self.tok.t {
            Token::Function(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn is_delim(&self, c: char) -> bool {
        self.tok.t == Token::Delim(c)
    }
}

/// The top-level component values of `toks`, whitespace dropped.
pub(crate) fn components(toks: &[Tok]) -> Vec<Comp<'_>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        match t.t {
            Token::Ws => i += 1,
            Token::Function(_) | Token::LParen | Token::LBracket | Token::LBrace => {
                let e = block_end(toks, i);
                out.push(Comp { tok: t, args: &toks[i + 1..e.min(toks.len())] });
                i = e + 1;
            }
            _ => {
                out.push(Comp { tok: t, args: &[] });
                i += 1;
            }
        }
    }
    out
}

/// Splits components at top-level commas.
pub(crate) fn split_commas<'a, 'b>(comps: &'b [Comp<'a>]) -> Vec<&'b [Comp<'a>]> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in comps.iter().enumerate() {
        if c.tok.t == Token::Comma {
            out.push(&comps[start..i]);
            start = i + 1;
        }
    }
    out.push(&comps[start..]);
    out
}

// ---------------------------------------------------------------- colours

/// A specified colour: 0xRRGGBB with alpha, or `currentColor`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Col {
    Rgba(u32, u8),
    Current,
}

/// The 148 named colours of CSS Color 4, sorted for binary search.
pub(crate) const NAMED_COLORS: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("black", 0x000000),
    ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("cyan", 0x00ffff),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xa9a9a9),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xadff2f),
    ("grey", 0x808080),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("navy", 0x000080),
    ("oldlace", 0xfdf5e6),
    ("olive", 0x808000),
    ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c),
    ("teal", 0x008080),
    ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

/// System colours (CSS Color 4), for a light page.
const SYSTEM_COLORS: &[(&str, u32)] = &[
    ("accentcolor", 0x0060df),
    ("accentcolortext", 0xffffff),
    ("activetext", 0xff0000),
    ("buttonborder", 0x767676),
    ("buttonface", 0xefefef),
    ("buttontext", 0x000000),
    ("canvas", 0xffffff),
    ("canvastext", 0x000000),
    ("field", 0xffffff),
    ("fieldtext", 0x000000),
    ("graytext", 0x808080),
    ("highlight", 0x3390ff),
    ("highlighttext", 0xffffff),
    ("linktext", 0x0000ee),
    ("mark", 0xffff00),
    ("marktext", 0x000000),
    ("visitedtext", 0x551a8b),
    ("window", 0xffffff),
    ("windowtext", 0x000000),
];

pub(crate) fn named_color(name: &str) -> Option<u32> {
    let mut buf = [0u8; 24];
    if name.len() > buf.len() {
        return None;
    }
    for (i, b) in name.bytes().enumerate() {
        buf[i] = b.to_ascii_lowercase();
    }
    let lower = core::str::from_utf8(&buf[..name.len()]).ok()?;
    if let Ok(i) = NAMED_COLORS.binary_search_by(|(n, _)| (*n).cmp(lower)) {
        return Some(NAMED_COLORS[i].1);
    }
    SYSTEM_COLORS.iter().find(|(n, _)| *n == lower).map(|(_, c)| *c)
}

fn hex_color(h: &str) -> Option<Col> {
    let d: Vec<u32> = h.bytes().map(|c| (c as char).to_digit(16)).collect::<Option<Vec<u32>>>()?;
    let (rgb, a) = match d.len() {
        3 | 4 => {
            let r = d[0] * 17;
            let g = d[1] * 17;
            let b = d[2] * 17;
            let a = if d.len() == 4 { d[3] * 17 } else { 255 };
            ((r << 16) | (g << 8) | b, a)
        }
        6 | 8 => {
            let v = |i: usize| d[i] * 16 + d[i + 1];
            let a = if d.len() == 8 { v(6) } else { 255 };
            ((v(0) << 16) | (v(2) << 8) | v(4), a)
        }
        _ => return None,
    };
    Some(Col::Rgba(rgb, a as u8))
}

fn clamp255(x: f64) -> u32 {
    if x.is_nan() || x <= 0.0 {
        0
    } else if x >= 255.0 {
        255
    } else {
        (x + 0.5) as u32
    }
}

/// The numeric arguments of a colour function: values, and the alpha.
fn color_args(args: &[Tok]) -> Option<(Vec<&Token>, Option<&Token>)> {
    let comps = components(args);
    let mut vals = Vec::new();
    let mut alpha = None;
    let mut after_slash = false;
    for c in &comps {
        match &c.tok.t {
            Token::Comma => {}
            Token::Delim('/') => after_slash = true,
            Token::Number(..) | Token::Percent(_) | Token::Dim(..) | Token::Ident(_) => {
                if after_slash {
                    if alpha.is_some() {
                        return None;
                    }
                    alpha = Some(&c.tok.t);
                } else {
                    vals.push(&c.tok.t);
                }
            }
            _ => return None,
        }
    }
    if vals.len() == 4 && alpha.is_none() {
        alpha = vals.pop();
    }
    if vals.len() != 3 {
        return None;
    }
    Some((vals, alpha))
}

fn alpha_of(t: Option<&Token>) -> Option<u8> {
    Some(match t {
        None => 255,
        Some(Token::Number(v, _)) => clamp255(v * 255.0) as u8,
        Some(Token::Percent(v)) => clamp255(v * 2.55) as u8,
        Some(Token::Ident(s)) if s.eq_ignore_ascii_case("none") => 0,
        _ => return None,
    })
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> u32 {
    let h = h - 360.0 * floorf(h / 360.0);
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let f = |n: f64| {
        let k = n + h / 30.0;
        let k = k - 12.0 * floorf(k / 12.0);
        let a = s * if l < 0.5 { l } else { 1.0 - l };
        let m = (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        clamp255((l - a * m) * 255.0)
    };
    (f(0.0) << 16) | (f(8.0) << 8) | f(4.0)
}

/// A colour from one component value.
pub(crate) fn parse_color(c: &Comp) -> Option<Col> {
    match &c.tok.t {
        Token::Ident(s) => {
            if s.eq_ignore_ascii_case("transparent") {
                Some(Col::Rgba(0, 0))
            } else if s.eq_ignore_ascii_case("currentcolor") {
                Some(Col::Current)
            } else {
                named_color(s).map(|v| Col::Rgba(v, 255))
            }
        }
        Token::Hash(h, _) => hex_color(h),
        Token::Function(f) => {
            let f = f.to_ascii_lowercase();
            match f.as_str() {
                "rgb" | "rgba" => {
                    let (vals, a) = color_args(c.args)?;
                    let mut rgb = 0;
                    for v in vals {
                        let x = match v {
                            Token::Number(n, _) => clamp255(*n),
                            Token::Percent(p) => clamp255(p * 2.55),
                            Token::Ident(s) if s.eq_ignore_ascii_case("none") => 0,
                            _ => return None,
                        };
                        rgb = (rgb << 8) | x;
                    }
                    Some(Col::Rgba(rgb, alpha_of(a)?))
                }
                "hsl" | "hsla" => {
                    let (vals, a) = color_args(c.args)?;
                    let h = match vals[0] {
                        Token::Number(n, _) => *n,
                        Token::Dim(n, u) => match u.to_ascii_lowercase().as_str() {
                            "deg" => *n,
                            "rad" => n * 57.29577951308232,
                            "grad" => n * 0.9,
                            "turn" => n * 360.0,
                            _ => return None,
                        },
                        Token::Ident(s) if s.eq_ignore_ascii_case("none") => 0.0,
                        _ => return None,
                    };
                    let pc = |t: &Token| match t {
                        Token::Percent(p) => Some(p / 100.0),
                        Token::Number(n, _) => Some(n / 100.0),
                        Token::Ident(s) if s.eq_ignore_ascii_case("none") => Some(0.0),
                        _ => None,
                    };
                    let rgb = hsl_to_rgb(h, pc(vals[1])?, pc(vals[2])?);
                    Some(Col::Rgba(rgb, alpha_of(a)?))
                }
                // light-dark(light, dark): tabi pages are light.
                "light-dark" => {
                    let comps = components(c.args);
                    let parts = split_commas(&comps);
                    if parts.len() != 2 || parts[0].len() != 1 {
                        return None;
                    }
                    parse_color(&parts[0][0])
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The first colour stop of a gradient: tabi paints a gradient flat.
fn gradient_color(c: &Comp) -> Option<Col> {
    let f = c.function()?.to_ascii_lowercase();
    if !f.contains("gradient") {
        return None;
    }
    components(c.args).iter().find_map(parse_color)
}

// ---------------------------------------------------------------- lengths

/// A length as a sum: px + em·font-size + rem·root-font-size + pct %.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) struct Lin {
    pub px: f32,
    pub em: f32,
    pub rem: f32,
    pub pct: f32,
}

impl Lin {
    pub const ZERO: Lin = Lin { px: 0.0, em: 0.0, rem: 0.0, pct: 0.0 };

    fn px(v: f32) -> Lin {
        Lin { px: v, ..Lin::ZERO }
    }

    fn add(self, o: Lin, sign: f32) -> Lin {
        Lin { px: self.px + sign * o.px, em: self.em + sign * o.em, rem: self.rem + sign * o.rem, pct: self.pct + sign * o.pct }
    }

    fn scale(self, k: f32) -> Lin {
        Lin { px: self.px * k, em: self.em * k, rem: self.rem * k, pct: self.pct * k }
    }

    fn has_abs(&self) -> bool {
        self.px != 0.0 || self.em != 0.0 || self.rem != 0.0
    }

    /// Pixels once the font sizes are known (the percentage left out).
    pub fn abs_px(&self, em: f32, rem: f32) -> f32 {
        self.px + self.em * em + self.rem * rem
    }

    fn negative(&self) -> bool {
        self.px < 0.0 || self.em < 0.0 || self.rem < 0.0 || self.pct < 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum COp {
    Lin(Lin),
    Num(f32),
    Add,
    Sub,
    Mul,
    Div,
    Min(u16),
    Max(u16),
    Clamp,
}

/// A `calc()` / `min()` / `max()` / `clamp()` kept in postfix form until
/// the font sizes are known.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Calc {
    ops: Vec<COp>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Len {
    Auto,
    Lin(Lin),
    Calc(alloc::boxed::Box<Calc>),
}

impl Len {
    /// The value once em and rem are known.
    pub fn resolve(&self, em: f32, rem: f32) -> Option<Lin> {
        match self {
            Len::Auto => None,
            Len::Lin(l) => Some(*l),
            Len::Calc(c) => match eval(&c.ops, Some((em, rem))) {
                Ev::Len(l) => Some(l),
                _ => None,
            },
        }
    }
}

/// Converts a number with a unit to a length.
pub(crate) fn unit_lin(v: f32, unit: &str) -> Option<Lin> {
    let mut buf = [0u8; 8];
    if unit.len() > buf.len() {
        return None;
    }
    for (i, b) in unit.bytes().enumerate() {
        buf[i] = b.to_ascii_lowercase();
    }
    let u = core::str::from_utf8(&buf[..unit.len()]).ok()?;
    let vw = VIEWPORT_WIDTH as f32 / 100.0;
    let vh = VIEWPORT_HEIGHT as f32 / 100.0;
    Some(match u {
        "px" => Lin::px(v),
        "em" => Lin { em: v, ..Lin::ZERO },
        "rem" => Lin { rem: v, ..Lin::ZERO },
        // arcane's font is 8x16: an "x" and a "0" are both half an em wide.
        "ex" | "ch" => Lin { em: v * 0.5, ..Lin::ZERO },
        "cap" | "ic" => Lin { em: v, ..Lin::ZERO },
        "lh" => Lin { em: v * 1.2, ..Lin::ZERO },
        "rlh" => Lin { rem: v * 1.2, ..Lin::ZERO },
        "pt" => Lin::px(v * 4.0 / 3.0),
        "pc" => Lin::px(v * 16.0),
        "in" => Lin::px(v * 96.0),
        "cm" => Lin::px(v * 96.0 / 2.54),
        "mm" => Lin::px(v * 96.0 / 25.4),
        "q" => Lin::px(v * 96.0 / 101.6),
        "vw" | "svw" | "lvw" | "dvw" | "vi" | "svi" | "lvi" | "dvi" | "cqw" | "cqi" => Lin::px(v * vw),
        "vh" | "svh" | "lvh" | "dvh" | "vb" | "svb" | "lvb" | "dvb" | "cqh" | "cqb" => Lin::px(v * vh),
        "vmin" | "svmin" | "lvmin" | "dvmin" | "cqmin" => Lin::px(v * vh),
        "vmax" | "svmax" | "lvmax" | "dvmax" | "cqmax" => Lin::px(v * vw),
        _ => return None,
    })
}

enum Ev {
    Num(f32),
    Len(Lin),
    NeedFonts,
    Bad,
}

const CALC_MAX_OPS: usize = 256;
const CALC_MAX_DEPTH: u32 = 16;

#[derive(Clone, Copy)]
enum Item {
    N(f32),
    L(Lin),
}

/// Evaluates postfix `ops`. Without `fonts` (em, rem), a min/max between
/// lengths of different units cannot be decided: `NeedFonts`.
fn eval(ops: &[COp], fonts: Option<(f32, f32)>) -> Ev {
    let mut st: Vec<Item> = Vec::new();
    for op in ops {
        match *op {
            COp::Lin(l) => st.push(Item::L(l)),
            COp::Num(n) => st.push(Item::N(n)),
            COp::Add | COp::Sub | COp::Mul | COp::Div => {
                let (Some(b), Some(a)) = (st.pop(), st.pop()) else { return Ev::Bad };
                let sign = if matches!(op, COp::Sub) { -1.0 } else { 1.0 };
                let r = match (*op, a, b) {
                    (COp::Add | COp::Sub, Item::N(x), Item::N(y)) => Item::N(x + sign * y),
                    (COp::Add | COp::Sub, Item::L(x), Item::L(y)) => Item::L(x.add(y, sign)),
                    (COp::Mul, Item::N(x), Item::N(y)) => Item::N(x * y),
                    (COp::Mul, Item::L(x), Item::N(y)) | (COp::Mul, Item::N(y), Item::L(x)) => Item::L(x.scale(y)),
                    (COp::Div, Item::N(x), Item::N(y)) if y != 0.0 => Item::N(x / y),
                    (COp::Div, Item::L(x), Item::N(y)) if y != 0.0 => Item::L(x.scale(1.0 / y)),
                    _ => return Ev::Bad,
                };
                st.push(r);
            }
            COp::Min(_) | COp::Max(_) | COp::Clamp => {
                let n = match *op {
                    COp::Min(n) | COp::Max(n) => n as usize,
                    _ => 3,
                };
                if n == 0 || st.len() < n {
                    return Ev::Bad;
                }
                let args = st.split_off(st.len() - n);
                let pick = |a: f32, b: f32, max: bool| if max { if b > a { b } else { a } } else if b < a { b } else { a };
                let r = if args.iter().all(|x| matches!(x, Item::N(_))) {
                    let v: Vec<f32> = args.iter().map(|x| if let Item::N(v) = x { *v } else { 0.0 }).collect();
                    Item::N(match op {
                        COp::Clamp => pick(v[0], pick(v[1], v[2], false), true),
                        COp::Max(_) => v.iter().copied().fold(v[0], |a, b| pick(a, b, true)),
                        _ => v.iter().copied().fold(v[0], |a, b| pick(a, b, false)),
                    })
                } else if args.iter().all(|x| matches!(x, Item::L(_))) {
                    let ls: Vec<Lin> = args.iter().map(|x| if let Item::L(l) = x { *l } else { Lin::ZERO }).collect();
                    let any_pct = ls.iter().any(|l| l.pct != 0.0);
                    let any_abs = ls.iter().any(|l| l.has_abs());
                    if any_pct && any_abs {
                        return Ev::Bad;
                    }
                    // Comparable now when every value is in one single unit.
                    let only_px = ls.iter().all(|l| l.em == 0.0 && l.rem == 0.0);
                    let only_em = ls.iter().all(|l| l.px == 0.0 && l.rem == 0.0);
                    let only_rem = ls.iter().all(|l| l.px == 0.0 && l.em == 0.0);
                    let key: Vec<f32> = if any_pct {
                        ls.iter().map(|l| l.pct).collect()
                    } else if only_px {
                        ls.iter().map(|l| l.px).collect()
                    } else if only_em {
                        ls.iter().map(|l| l.em).collect()
                    } else if only_rem {
                        ls.iter().map(|l| l.rem).collect()
                    } else if let Some((em, rem)) = fonts {
                        ls.iter().map(|l| l.abs_px(em, rem)).collect()
                    } else {
                        return Ev::NeedFonts;
                    };
                    let best = |max: bool, idx: &[usize]| {
                        let mut b = idx[0];
                        for &i in idx {
                            if (max && key[i] > key[b]) || (!max && key[i] < key[b]) {
                                b = i;
                            }
                        }
                        b
                    };
                    let i = match op {
                        COp::Clamp => {
                            let m = best(false, &[1, 2]);
                            best(true, &[0, m])
                        }
                        COp::Max(_) => best(true, &(0..ls.len()).collect::<Vec<_>>()),
                        _ => best(false, &(0..ls.len()).collect::<Vec<_>>()),
                    };
                    Item::L(ls[i])
                } else {
                    return Ev::Bad;
                };
                st.push(r);
            }
        }
    }
    match (st.len(), st.pop()) {
        (1, Some(Item::N(n))) => Ev::Num(n),
        (1, Some(Item::L(l))) => Ev::Len(l),
        _ => Ev::Bad,
    }
}

struct CalcParser<'a> {
    toks: &'a [Tok],
    i: usize,
    ops: Vec<COp>,
}

impl<'a> CalcParser<'a> {
    fn ws(&mut self) {
        while self.i < self.toks.len() && self.toks[self.i].t == Token::Ws {
            self.i += 1;
        }
    }

    fn sum(&mut self, depth: u32) -> Option<()> {
        self.product(depth)?;
        loop {
            self.ws();
            let op = match self.toks.get(self.i).map(|t| &t.t) {
                Some(Token::Delim('+')) => COp::Add,
                Some(Token::Delim('-')) => COp::Sub,
                _ => return Some(()),
            };
            self.i += 1;
            self.product(depth)?;
            self.ops.push(op);
        }
    }

    fn product(&mut self, depth: u32) -> Option<()> {
        self.value(depth)?;
        loop {
            self.ws();
            let op = match self.toks.get(self.i).map(|t| &t.t) {
                Some(Token::Delim('*')) => COp::Mul,
                Some(Token::Delim('/')) => COp::Div,
                _ => return Some(()),
            };
            self.i += 1;
            self.value(depth)?;
            self.ops.push(op);
        }
    }

    fn value(&mut self, depth: u32) -> Option<()> {
        if self.ops.len() > CALC_MAX_OPS {
            return None;
        }
        self.ws();
        let t = self.toks.get(self.i)?;
        match &t.t {
            Token::Number(n, _) => {
                self.ops.push(COp::Num(*n as f32));
                self.i += 1;
            }
            Token::Percent(p) => {
                self.ops.push(COp::Lin(Lin { pct: *p as f32, ..Lin::ZERO }));
                self.i += 1;
            }
            Token::Dim(v, u) => {
                self.ops.push(COp::Lin(unit_lin(*v as f32, u)?));
                self.i += 1;
            }
            Token::Ident(s) => {
                let v = match s.to_ascii_lowercase().as_str() {
                    "pi" => core::f32::consts::PI,
                    "e" => core::f32::consts::E,
                    _ => return None,
                };
                self.ops.push(COp::Num(v));
                self.i += 1;
            }
            Token::LParen | Token::Function(_) => {
                // An unclosed block ends with the value.
                let e = block_end(self.toks, self.i);
                let inner = &self.toks[self.i + 1..e.min(self.toks.len())];
                let name = match &t.t {
                    Token::Function(f) => f.to_ascii_lowercase(),
                    _ => String::from("calc"),
                };
                self.i = e + 1;
                calc_function(&name, inner, &mut self.ops, depth + 1)?;
            }
            _ => return None,
        }
        Some(())
    }
}

fn calc_function(name: &str, args: &[Tok], ops: &mut Vec<COp>, depth: u32) -> Option<()> {
    if depth > CALC_MAX_DEPTH || ops.len() > CALC_MAX_OPS {
        return None;
    }
    let name = name.strip_prefix("-webkit-").or_else(|| name.strip_prefix("-moz-")).unwrap_or(name);
    // Split at top-level commas.
    let mut parts: Vec<&[Tok]> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < args.len() {
        match args[i].t {
            Token::Comma => {
                parts.push(&args[start..i]);
                start = i + 1;
            }
            Token::Function(_) | Token::LParen | Token::LBracket | Token::LBrace => i = block_end(args, i),
            _ => {}
        }
        i += 1;
    }
    parts.push(&args[start.min(args.len())..]);
    let want = match name {
        "calc" => Some(1),
        "clamp" => Some(3),
        "min" | "max" => None,
        _ => return None,
    };
    if let Some(n) = want {
        if parts.len() != n {
            return None;
        }
    }
    if parts.len() > 64 {
        return None;
    }
    for p in &parts {
        let mut cp = CalcParser { toks: p, i: 0, ops: core::mem::take(ops) };
        let r = cp.sum(depth);
        cp.ws();
        let done = cp.i >= p.len();
        *ops = cp.ops;
        r?;
        if !done {
            return None;
        }
    }
    match name {
        "min" => ops.push(COp::Min(parts.len() as u16)),
        "max" => ops.push(COp::Max(parts.len() as u16)),
        "clamp" => ops.push(COp::Clamp),
        _ => {}
    }
    Some(())
}

fn is_math_function(f: &str) -> bool {
    let f = f.to_ascii_lowercase();
    matches!(f.as_str(), "calc" | "-webkit-calc" | "-moz-calc" | "min" | "max" | "clamp")
}

/// Length rules for one property.
#[derive(Clone, Copy)]
struct LenRules {
    auto: bool,
    pct: bool,
    negative: bool,
}

const MARGIN: LenRules = LenRules { auto: true, pct: true, negative: true };
const PADDING: LenRules = LenRules { auto: false, pct: true, negative: false };
const SIZE: LenRules = LenRules { auto: true, pct: true, negative: false };
const BORDER: LenRules = LenRules { auto: false, pct: false, negative: false };
const OFFSET: LenRules = LenRules { auto: true, pct: true, negative: true };

fn parse_len(c: &Comp, r: LenRules) -> Option<Len> {
    let lin = match &c.tok.t {
        Token::Dim(v, u) => unit_lin(*v as f32, u)?,
        Token::Number(v, _) if *v == 0.0 => Lin::ZERO,
        Token::Percent(p) if r.pct => Lin { pct: *p as f32, ..Lin::ZERO },
        Token::Ident(s) if r.auto && s.eq_ignore_ascii_case("auto") => return Some(Len::Auto),
        Token::Function(f) if is_math_function(f) => {
            let mut ops = Vec::new();
            calc_function(&f.to_ascii_lowercase(), c.args, &mut ops, 0)?;
            match eval(&ops, None) {
                Ev::Len(l) => l,
                Ev::NeedFonts => match eval(&ops, Some((16.0, 16.0))) {
                    Ev::Len(l) => {
                        if l.pct != 0.0 && (!r.pct || l.has_abs()) {
                            return None;
                        }
                        return Some(Len::Calc(alloc::boxed::Box::new(Calc { ops })));
                    }
                    _ => return None,
                },
                Ev::Num(0.0) => Lin::ZERO,
                _ => return None,
            }
        }
        _ => return None,
    };
    if lin.pct != 0.0 && !r.pct {
        return None;
    }
    // A length mixing a percentage and an absolute part cannot be stored
    // in a `style::Length`: such a declaration is dropped (the earlier one
    // stays), as if unsupported.
    if lin.pct != 0.0 && lin.has_abs() {
        return None;
    }
    if !r.negative && lin.negative() {
        // calc() results are clamped instead (CSS Values 4).
        if matches!(c.tok.t, Token::Function(_)) {
            return Some(Len::Lin(Lin::ZERO));
        }
        return None;
    }
    Some(Len::Lin(lin))
}

// ---------------------------------------------------------------- properties

/// The longhands tabi computes. The last four only feed the "hidden off
/// screen" rule (position:absolute far to the left, or clipped to nothing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Prop {
    Display,
    Color,
    Background,
    FontSize,
    FontWeight,
    FontStyle,
    TextDecoration,
    TextAlign,
    WhiteSpace,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    BorderTopWidth,
    BorderRightWidth,
    BorderBottomWidth,
    BorderLeftWidth,
    BorderTopStyle,
    BorderRightStyle,
    BorderBottomStyle,
    BorderLeftStyle,
    BorderTopColor,
    BorderRightColor,
    BorderBottomColor,
    BorderLeftColor,
    Width,
    MaxWidth,
    MinWidth,
    Height,
    ListStyleType,
    Visibility,
    Position,
    Left,
    Top,
    Clip,
}

pub(crate) const NPROPS: usize = Prop::Clip as usize + 1;

const ALL_PROPS: [Prop; NPROPS] = {
    use Prop::*;
    [
        Display, Color, Background, FontSize, FontWeight, FontStyle, TextDecoration, TextAlign, WhiteSpace, MarginTop,
        MarginRight, MarginBottom, MarginLeft, PaddingTop, PaddingRight, PaddingBottom, PaddingLeft, BorderTopWidth,
        BorderRightWidth, BorderBottomWidth, BorderLeftWidth, BorderTopStyle, BorderRightStyle, BorderBottomStyle,
        BorderLeftStyle, BorderTopColor, BorderRightColor, BorderBottomColor, BorderLeftColor, Width, MaxWidth, MinWidth,
        Height, ListStyleType, Visibility, Position, Left, Top, Clip,
    ]
};

impl Prop {
    fn side(base: Prop, side: usize) -> Prop {
        ALL_PROPS[base as usize + side]
    }
}

/// `font-size` before the parent's size is known.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FontSize {
    /// em and % relative to the parent's font size.
    Len(Len),
    Smaller,
    Larger,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Val {
    Inherit,
    Initial,
    Unset,
    Display(Display),
    Color(Col),
    Len(Len),
    FontSize(FontSize),
    /// bold, italic, border style visible, visibility hidden, clipped.
    Bool(bool),
    /// underline, line-through.
    Deco(bool, bool),
    Align(Align),
    Ws(WhiteSpace),
    List(ListStyle),
    /// 0 static, 1 relative, 2 absolute, 3 fixed, 4 sticky.
    Pos(u8),
}

/// One declaration, ready for the cascade.
#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub(crate) kind: DeclKind,
    /// Declared with `!important`.
    pub important: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DeclKind {
    Long(Prop, Val),
    /// A value holding `var()`: the property name (long or short) and the
    /// raw text, parsed once the custom properties are known.
    Pending(String, String),
    /// A custom property `--name` and its raw value.
    Custom(String, String),
}

/// The property names tabi knows, with the longhands each one sets.
fn longhands(name: &str) -> Option<&'static [Prop]> {
    use Prop::*;
    const MARGINS: [Prop; 4] = [MarginTop, MarginRight, MarginBottom, MarginLeft];
    const PADDINGS: [Prop; 4] = [PaddingTop, PaddingRight, PaddingBottom, PaddingLeft];
    const BWIDTHS: [Prop; 4] = [BorderTopWidth, BorderRightWidth, BorderBottomWidth, BorderLeftWidth];
    const BSTYLES: [Prop; 4] = [BorderTopStyle, BorderRightStyle, BorderBottomStyle, BorderLeftStyle];
    const BCOLORS: [Prop; 4] = [BorderTopColor, BorderRightColor, BorderBottomColor, BorderLeftColor];
    const BORDER_ALL: [Prop; 12] = [
        BorderTopWidth, BorderRightWidth, BorderBottomWidth, BorderLeftWidth, BorderTopStyle, BorderRightStyle,
        BorderBottomStyle, BorderLeftStyle, BorderTopColor, BorderRightColor, BorderBottomColor, BorderLeftColor,
    ];
    const BT: [Prop; 3] = [BorderTopWidth, BorderTopStyle, BorderTopColor];
    const BR: [Prop; 3] = [BorderRightWidth, BorderRightStyle, BorderRightColor];
    const BB: [Prop; 3] = [BorderBottomWidth, BorderBottomStyle, BorderBottomColor];
    const BL: [Prop; 3] = [BorderLeftWidth, BorderLeftStyle, BorderLeftColor];
    const BLOCK: [Prop; 6] = [BorderTopWidth, BorderTopStyle, BorderTopColor, BorderBottomWidth, BorderBottomStyle, BorderBottomColor];
    const INLINE: [Prop; 6] = [BorderLeftWidth, BorderLeftStyle, BorderLeftColor, BorderRightWidth, BorderRightStyle, BorderRightColor];
    Some(match name {
        "display" => &[Display],
        "color" => &[Color],
        "background-color" | "background" | "background-image" => &[Background],
        "font-size" => &[FontSize],
        "font-weight" => &[FontWeight],
        "font-style" => &[FontStyle],
        "font" => &[FontStyle, FontWeight, FontSize],
        "text-decoration" | "text-decoration-line" => &[TextDecoration],
        "text-align" => &[TextAlign],
        "white-space" => &[WhiteSpace],
        "margin" => &MARGINS,
        "margin-top" | "margin-block-start" => &[MarginTop],
        "margin-right" | "margin-inline-end" => &[MarginRight],
        "margin-bottom" | "margin-block-end" => &[MarginBottom],
        "margin-left" | "margin-inline-start" => &[MarginLeft],
        "margin-block" => &[MarginTop, MarginBottom],
        "margin-inline" => &[MarginLeft, MarginRight],
        "padding" => &PADDINGS,
        "padding-top" | "padding-block-start" => &[PaddingTop],
        "padding-right" | "padding-inline-end" => &[PaddingRight],
        "padding-bottom" | "padding-block-end" => &[PaddingBottom],
        "padding-left" | "padding-inline-start" => &[PaddingLeft],
        "padding-block" => &[PaddingTop, PaddingBottom],
        "padding-inline" => &[PaddingLeft, PaddingRight],
        "border" => &BORDER_ALL,
        "border-width" => &BWIDTHS,
        "border-style" => &BSTYLES,
        "border-color" => &BCOLORS,
        "border-top" | "border-block-start" => &BT,
        "border-right" | "border-inline-end" => &BR,
        "border-bottom" | "border-block-end" => &BB,
        "border-left" | "border-inline-start" => &BL,
        "border-block" => &BLOCK,
        "border-inline" => &INLINE,
        "border-top-width" => &[BorderTopWidth],
        "border-right-width" => &[BorderRightWidth],
        "border-bottom-width" => &[BorderBottomWidth],
        "border-left-width" => &[BorderLeftWidth],
        "border-top-style" => &[BorderTopStyle],
        "border-right-style" => &[BorderRightStyle],
        "border-bottom-style" => &[BorderBottomStyle],
        "border-left-style" => &[BorderLeftStyle],
        "border-top-color" => &[BorderTopColor],
        "border-right-color" => &[BorderRightColor],
        "border-bottom-color" => &[BorderBottomColor],
        "border-left-color" => &[BorderLeftColor],
        "width" | "inline-size" => &[Width],
        "max-width" | "max-inline-size" => &[MaxWidth],
        "min-width" | "min-inline-size" => &[MinWidth],
        "height" | "block-size" => &[Height],
        "list-style" | "list-style-type" => &[ListStyleType],
        "visibility" => &[Visibility],
        "position" => &[Position],
        "left" => &[Left],
        "top" => &[Top],
        "inset" => &[Top, Left],
        "clip" | "clip-path" => &[Clip],
        "all" => &ALL_PROPS,
        _ => return None,
    })
}

fn has_var(toks: &[Tok]) -> bool {
    toks.iter().any(|t| match &t.t {
        Token::Function(f) => f.eq_ignore_ascii_case("var") || f.eq_ignore_ascii_case("env"),
        _ => false,
    })
}

/// Parses `name: value` (value tokens without `!important`) into
/// declarations appended to `out`. Unknown properties and invalid values
/// add nothing. `name` must be lowercase except for custom properties.
pub(crate) fn parse_property(name: &str, toks: &[Tok], src: &str, important: bool, out: &mut Vec<Declaration>) {
    // Trim whitespace.
    let mut a = 0;
    let mut b = toks.len();
    while a < b && toks[a].t == Token::Ws {
        a += 1;
    }
    while b > a && toks[b - 1].t == Token::Ws {
        b -= 1;
    }
    let toks = &toks[a..b];
    let raw = |toks: &[Tok]| -> String {
        match (toks.first(), toks.last()) {
            (Some(f), Some(l)) => String::from(src.get(f.start..l.end).unwrap_or("")),
            _ => String::new(),
        }
    };
    if name.starts_with("--") {
        if raw(toks).len() <= MAX_CUSTOM_LEN {
            out.push(Declaration { kind: DeclKind::Custom(String::from(name), raw(toks)), important });
        }
        return;
    }
    let Some(longs) = longhands(name) else { return };
    if toks.is_empty() {
        return;
    }
    if has_var(toks) {
        out.push(Declaration { kind: DeclKind::Pending(String::from(name), raw(toks)), important });
        return;
    }
    let comps = components(toks);
    if comps.len() == 1 {
        if let Some(k) = comps[0].ident() {
            let kw = match k.to_ascii_lowercase().as_str() {
                "inherit" => Some(Val::Inherit),
                "initial" => Some(Val::Initial),
                "unset" | "revert" | "revert-layer" => Some(Val::Unset),
                _ => None,
            };
            if let Some(kw) = kw {
                for &p in longs {
                    out.push(Declaration { kind: DeclKind::Long(p, kw.clone()), important });
                }
                return;
            }
        }
    }
    let mut vals: Vec<(Prop, Val)> = Vec::new();
    if parse_value(name, &comps, &mut vals).is_some() {
        for (p, v) in vals {
            out.push(Declaration { kind: DeclKind::Long(p, v), important });
        }
    }
}

/// Custom property values longer than this are dropped.
pub(crate) const MAX_CUSTOM_LEN: usize = 16 * 1024;

fn one<'a, 'b>(comps: &'b [Comp<'a>]) -> Option<&'b Comp<'a>> {
    if comps.len() == 1 { Some(&comps[0]) } else { None }
}

fn keyword(c: &Comp) -> Option<String> {
    c.ident().map(|s| s.to_ascii_lowercase())
}

/// 1 to 4 values for top, right, bottom, left.
fn four<T: Clone>(v: &[T]) -> Option<[T; 4]> {
    Some(match v.len() {
        1 => [v[0].clone(), v[0].clone(), v[0].clone(), v[0].clone()],
        2 => [v[0].clone(), v[1].clone(), v[0].clone(), v[1].clone()],
        3 => [v[0].clone(), v[1].clone(), v[2].clone(), v[1].clone()],
        4 => [v[0].clone(), v[1].clone(), v[2].clone(), v[3].clone()],
        _ => return None,
    })
}

fn display_value(comps: &[Comp]) -> Option<Display> {
    let words: Vec<String> = comps.iter().map(keyword).collect::<Option<Vec<_>>>()?;
    let has = |w: &str| words.iter().any(|x| x == w);
    if words.is_empty() || words.len() > 3 {
        return None;
    }
    if words.len() == 1 {
        return Some(match words[0].as_str() {
            "none" => Display::None,
            "contents" => Display::Inline,
            "block" | "flow-root" | "flex" | "grid" | "-webkit-box" | "-webkit-flex" | "-ms-flexbox" | "-ms-grid"
            | "table-caption" | "table-row-group" | "table-header-group" | "table-footer-group" | "ruby-base-container"
            | "math" => Display::Block,
            "inline" | "ruby" | "ruby-base" | "ruby-text" | "ruby-text-container" | "flow" => Display::Inline,
            "inline-block" | "inline-flex" | "inline-grid" | "-webkit-inline-box" | "-webkit-inline-flex"
            | "-ms-inline-flexbox" | "-ms-inline-grid" | "inline-flow-root" => Display::InlineBlock,
            "list-item" => Display::ListItem,
            "table" | "inline-table" => Display::Table,
            "table-row" => Display::TableRow,
            "table-cell" => Display::TableCell,
            "table-column" | "table-column-group" => Display::None,
            _ => return None,
        });
    }
    // Two- and three-value syntax: outer, inner, list-item.
    for w in &words {
        if !matches!(w.as_str(), "block" | "inline" | "run-in" | "flow" | "flow-root" | "flex" | "grid" | "table" | "ruby" | "list-item") {
            return None;
        }
    }
    if has("list-item") {
        return Some(Display::ListItem);
    }
    if has("table") {
        return Some(Display::Table);
    }
    if has("inline") {
        return Some(if has("flow") || has("ruby") || words.len() == 1 { Display::Inline } else { Display::InlineBlock });
    }
    Some(Display::Block)
}

/// font-size keywords, in pixels (CSS Fonts 4, medium = 16 px).
fn font_size_keyword(k: &str) -> Option<f32> {
    Some(match k {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        _ => return None,
    })
}

fn font_size_value(c: &Comp) -> Option<FontSize> {
    if let Some(k) = keyword(c) {
        if let Some(px) = font_size_keyword(&k) {
            return Some(FontSize::Len(Len::Lin(Lin::px(px))));
        }
        return match k.as_str() {
            "smaller" => Some(FontSize::Smaller),
            "larger" => Some(FontSize::Larger),
            "math" => Some(FontSize::Len(Len::Lin(Lin { em: 1.0, ..Lin::ZERO }))),
            _ => None,
        };
    }
    // Percentages of the parent's size are ems.
    let l = match parse_len(c, LenRules { auto: false, pct: true, negative: false })? {
        Len::Lin(l) => Len::Lin(Lin { em: l.em + l.pct / 100.0, pct: 0.0, ..l }),
        other => other,
    };
    Some(FontSize::Len(l))
}

fn weight_value(c: &Comp) -> Option<bool> {
    match &c.tok.t {
        Token::Number(n, _) if *n >= 1.0 && *n <= 1000.0 => Some(*n >= 600.0),
        Token::Ident(_) => match keyword(c)?.as_str() {
            "normal" | "lighter" => Some(false),
            "bold" | "bolder" => Some(true),
            _ => None,
        },
        _ => None,
    }
}

fn style_value(comps: &[Comp]) -> Option<bool> {
    match keyword(comps.first()?)?.as_str() {
        "normal" if comps.len() == 1 => Some(false),
        "italic" if comps.len() == 1 => Some(true),
        // oblique may carry an angle.
        "oblique" if comps.len() <= 2 => Some(true),
        _ => None,
    }
}

fn border_style_value(c: &Comp) -> Option<bool> {
    match keyword(c)?.as_str() {
        "none" | "hidden" => Some(false),
        "dotted" | "dashed" | "solid" | "double" | "groove" | "ridge" | "inset" | "outset" => Some(true),
        _ => None,
    }
}

fn border_width_value(c: &Comp) -> Option<Len> {
    if let Some(k) = keyword(c) {
        let px = match k.as_str() {
            "thin" => 1.0,
            "medium" => 3.0,
            "thick" => 5.0,
            _ => return None,
        };
        return Some(Len::Lin(Lin::px(px)));
    }
    parse_len(c, BORDER)
}

/// `border` and its side forms: width, style and colour in any order.
fn border_parts(comps: &[Comp]) -> Option<(Len, bool, Col)> {
    if comps.is_empty() || comps.len() > 3 {
        return None;
    }
    let (mut w, mut s, mut c) = (None, None, None);
    for comp in comps {
        if s.is_none() {
            if let Some(v) = border_style_value(comp) {
                s = Some(v);
                continue;
            }
        }
        if w.is_none() {
            if let Some(v) = border_width_value(comp) {
                w = Some(v);
                continue;
            }
        }
        if c.is_none() {
            if let Some(v) = parse_color(comp) {
                c = Some(v);
                continue;
            }
        }
        return None;
    }
    Some((w.unwrap_or(Len::Lin(Lin::px(3.0))), s.unwrap_or(false), c.unwrap_or(Col::Current)))
}

fn list_type(k: &str) -> Option<ListStyle> {
    Some(match k {
        "none" => ListStyle::None,
        "disc" | "disclosure-open" | "disclosure-closed" => ListStyle::Disc,
        "circle" => ListStyle::Circle,
        "square" => ListStyle::Square,
        "inherit" | "initial" | "unset" | "inside" | "outside" => return None,
        // Every counter style tabi does not draw falls back to decimal,
        // as an unknown counter style does in CSS.
        _ => ListStyle::Decimal,
    })
}

fn text_align_value(k: &str) -> Option<Val> {
    Some(Val::Align(match k {
        "left" | "start" | "justify" | "justify-all" | "-webkit-left" | "-moz-left" => Align::Left,
        "right" | "end" | "-webkit-right" | "-moz-right" => Align::Right,
        "center" | "-webkit-center" | "-moz-center" => Align::Center,
        "match-parent" => return Some(Val::Inherit),
        _ => return None,
    }))
}

/// text-decoration: the line keywords count; style, colour and thickness
/// (also allowed in the shorthand) are not drawn by tabi.
fn decoration_value(comps: &[Comp]) -> Option<Val> {
    let (mut u, mut s) = (false, false);
    if comps.is_empty() {
        return None;
    }
    for c in comps {
        match keyword(c).as_deref() {
            Some("underline") => u = true,
            Some("line-through") => s = true,
            _ => {}
        }
    }
    Some(Val::Deco(u, s))
}

fn clip_value(name: &str, c: &Comp) -> Option<bool> {
    if c.is_ident("auto") || c.is_ident("none") {
        return Some(false);
    }
    let f = c.function()?.to_ascii_lowercase();
    let args = components(c.args);
    if name == "clip" && f == "rect" {
        // rect(1px, 1px, 1px, 1px) and rect(0 0 0 0): a box of at most 1 px.
        let mut lens = Vec::new();
        for a in &args {
            if a.tok.t == Token::Comma {
                continue;
            }
            if a.is_ident("auto") {
                return Some(false);
            }
            match parse_len(a, OFFSET)? {
                Len::Lin(l) => lens.push(l.abs_px(16.0, 16.0)),
                _ => return Some(false),
            }
        }
        if lens.len() != 4 {
            return None;
        }
        let h = lens[2] - lens[0];
        let w = lens[1] - lens[3];
        return Some(h <= 1.0 || w <= 1.0);
    }
    if name == "clip-path" && f == "inset" {
        if let Some(a) = args.first() {
            if let Token::Percent(p) = a.tok.t {
                return Some(p >= 50.0);
            }
        }
    }
    Some(false)
}

/// Parses a known property's value into longhands. `None`: invalid.
fn parse_value(name: &str, comps: &[Comp], out: &mut Vec<(Prop, Val)>) -> Option<()> {
    use Prop::*;
    let side = |base: Prop, i: usize| Prop::side(base, i);
    match name {
        "display" => out.push((Display, Val::Display(display_value(comps)?))),
        "color" => out.push((Color, Val::Color(parse_color(one(comps)?)?))),
        "background-color" => out.push((Background, Val::Color(parse_color(one(comps)?)?))),
        "background" => {
            let layers = split_commas(comps);
            let last = layers.last()?;
            let mut col = Col::Rgba(0, 0);
            for c in last.iter() {
                if let Some(v) = parse_color(c).or_else(|| gradient_color(c)) {
                    col = v;
                }
            }
            out.push((Background, Val::Color(col)));
        }
        "background-image" => {
            // A gradient is painted as its first colour; images are not
            // drawn, so they leave the background colour alone.
            let c = comps.iter().find_map(gradient_color)?;
            out.push((Background, Val::Color(c)));
        }
        "font-size" => out.push((FontSize, Val::FontSize(font_size_value(one(comps)?)?))),
        "font-weight" => out.push((FontWeight, Val::Bool(weight_value(one(comps)?)?))),
        "font-style" => out.push((FontStyle, Val::Bool(style_value(comps)?))),
        "font" => {
            if comps.len() == 1 {
                // System fonts.
                let k = keyword(&comps[0])?;
                if !matches!(k.as_str(), "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar") {
                    return None;
                }
                out.push((FontStyle, Val::Bool(false)));
                out.push((FontWeight, Val::Bool(false)));
                out.push((FontSize, Val::FontSize(self::FontSize::Len(Len::Lin(Lin::px(13.0))))));
                return Some(());
            }
            let (mut italic, mut bold, mut size) = (false, false, None);
            let mut i = 0;
            while i < comps.len() {
                let c = &comps[i];
                if let Some(k) = keyword(c) {
                    match k.as_str() {
                        "normal" | "small-caps" | "ultra-condensed" | "extra-condensed" | "condensed" | "semi-condensed"
                        | "semi-expanded" | "expanded" | "extra-expanded" | "ultra-expanded" => {
                            i += 1;
                            continue;
                        }
                        "italic" | "oblique" => {
                            italic = true;
                            i += 1;
                            continue;
                        }
                        "bold" | "bolder" => {
                            bold = true;
                            i += 1;
                            continue;
                        }
                        "lighter" => {
                            i += 1;
                            continue;
                        }
                        _ => {}
                    }
                }
                if let Token::Number(n, _) = c.tok.t {
                    if (1.0..=1000.0).contains(&n) {
                        bold = n >= 600.0;
                        i += 1;
                        continue;
                    }
                }
                size = Some(font_size_value(c)?);
                i += 1;
                if i < comps.len() && comps[i].is_delim('/') {
                    i += 2; // line height
                }
                break;
            }
            let size = size?;
            if i >= comps.len() {
                return None; // a family is required
            }
            out.push((FontStyle, Val::Bool(italic)));
            out.push((FontWeight, Val::Bool(bold)));
            out.push((FontSize, Val::FontSize(size)));
        }
        "text-decoration" | "text-decoration-line" => out.push((TextDecoration, decoration_value(comps)?)),
        "text-align" => out.push((TextAlign, text_align_value(&keyword(one(comps)?)?)?)),
        "white-space" => {
            let k = keyword(one(comps)?)?;
            let w = match k.as_str() {
                "normal" | "pre-line" => crate::style::WhiteSpace::Normal,
                "pre" | "pre-wrap" | "break-spaces" => crate::style::WhiteSpace::Pre,
                "nowrap" => crate::style::WhiteSpace::NoWrap,
                _ => return None,
            };
            out.push((WhiteSpace, Val::Ws(w)));
        }
        "margin" | "padding" => {
            let (base, rules) = if name == "margin" { (MarginTop, MARGIN) } else { (PaddingTop, PADDING) };
            let v: Vec<Len> = comps.iter().map(|c| parse_len(c, rules)).collect::<Option<Vec<_>>>()?;
            let v = four(&v)?;
            for (i, l) in v.into_iter().enumerate() {
                out.push((side(base, i), Val::Len(l)));
            }
        }
        "margin-block" | "margin-inline" | "padding-block" | "padding-inline" => {
            let rules = if name.starts_with("margin") { MARGIN } else { PADDING };
            let v: Vec<Len> = comps.iter().map(|c| parse_len(c, rules)).collect::<Option<Vec<_>>>()?;
            if v.is_empty() || v.len() > 2 {
                return None;
            }
            let longs = longhands(name)?;
            out.push((longs[0], Val::Len(v[0].clone())));
            out.push((longs[1], Val::Len(v[v.len() - 1].clone())));
        }
        _ if name.starts_with("margin-") || name.starts_with("padding-") => {
            let rules = if name.starts_with("margin") { MARGIN } else { PADDING };
            let p = longhands(name)?[0];
            out.push((p, Val::Len(parse_len(one(comps)?, rules)?)));
        }
        "border-width" => {
            let v: Vec<Len> = comps.iter().map(border_width_value).collect::<Option<Vec<_>>>()?;
            for (i, l) in four(&v)?.into_iter().enumerate() {
                out.push((side(BorderTopWidth, i), Val::Len(l)));
            }
        }
        "border-style" => {
            let v: Vec<bool> = comps.iter().map(border_style_value).collect::<Option<Vec<_>>>()?;
            for (i, s) in four(&v)?.into_iter().enumerate() {
                out.push((side(BorderTopStyle, i), Val::Bool(s)));
            }
        }
        "border-color" => {
            let v: Vec<Col> = comps.iter().map(parse_color).collect::<Option<Vec<_>>>()?;
            for (i, c) in four(&v)?.into_iter().enumerate() {
                out.push((side(BorderTopColor, i), Val::Color(c)));
            }
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" | "border-block" | "border-inline"
        | "border-block-start" | "border-block-end" | "border-inline-start" | "border-inline-end" => {
            let (w, s, c) = border_parts(comps)?;
            let longs = longhands(name)?;
            for &p in longs {
                let v = match p as u8 {
                    x if (BorderTopWidth as u8..=BorderLeftWidth as u8).contains(&x) => Val::Len(w.clone()),
                    x if (BorderTopStyle as u8..=BorderLeftStyle as u8).contains(&x) => Val::Bool(s),
                    _ => Val::Color(c),
                };
                out.push((p, v));
            }
        }
        _ if name.starts_with("border-") && name.ends_with("-width") => {
            out.push((longhands(name)?[0], Val::Len(border_width_value(one(comps)?)?)));
        }
        _ if name.starts_with("border-") && name.ends_with("-style") => {
            out.push((longhands(name)?[0], Val::Bool(border_style_value(one(comps)?)?)));
        }
        _ if name.starts_with("border-") && name.ends_with("-color") => {
            out.push((longhands(name)?[0], Val::Color(parse_color(one(comps)?)?)));
        }
        "width" | "height" | "min-width" | "max-width" | "inline-size" | "block-size" | "min-inline-size"
        | "max-inline-size" => {
            let c = one(comps)?;
            let l = match keyword(c).as_deref() {
                Some("none") if name.starts_with("max") => Len::Auto,
                Some("auto") if !name.starts_with("max") => Len::Auto,
                Some("min-content" | "max-content" | "fit-content" | "stretch" | "-webkit-fill-available"
                | "-moz-available" | "-webkit-min-content" | "-webkit-max-content" | "-moz-fit-content"
                | "-webkit-fit-content") => Len::Auto,
                Some(_) => return None,
                None if c.function().is_some_and(|f| f.eq_ignore_ascii_case("fit-content")) => Len::Auto,
                None => parse_len(c, LenRules { auto: false, ..SIZE })?,
            };
            out.push((longhands(name)?[0], Val::Len(l)));
        }
        "list-style-type" => {
            let c = one(comps)?;
            let t = match &c.tok.t {
                Token::Str(_) => ListStyle::Disc,
                _ => list_type(&keyword(c)?)?,
            };
            out.push((ListStyleType, Val::List(t)));
        }
        "list-style" => {
            let mut t = None;
            let mut nones = 0;
            for c in comps {
                match keyword(c).as_deref() {
                    Some("inside" | "outside") => {}
                    Some("none") => nones += 1,
                    Some(k) => t = Some(list_type(k)?),
                    None => match &c.tok.t {
                        Token::Url(_) | Token::Function(_) => {}
                        Token::Str(_) => t = Some(ListStyle::Disc),
                        _ => return None,
                    },
                }
            }
            let t = match t {
                Some(t) => t,
                None if nones > 0 => ListStyle::None,
                None => ListStyle::Disc,
            };
            out.push((ListStyleType, Val::List(t)));
        }
        "visibility" => {
            let h = match keyword(one(comps)?)?.as_str() {
                "visible" => false,
                "hidden" | "collapse" => true,
                _ => return None,
            };
            out.push((Visibility, Val::Bool(h)));
        }
        "position" => {
            let p = match keyword(one(comps)?)?.as_str() {
                "static" => 0,
                "relative" => 1,
                "absolute" => 2,
                "fixed" => 3,
                "sticky" | "-webkit-sticky" => 4,
                _ => return None,
            };
            out.push((Position, Val::Pos(p)));
        }
        "left" | "top" => out.push((longhands(name)?[0], Val::Len(parse_len(one(comps)?, OFFSET)?))),
        "inset" => {
            let v: Vec<Len> = comps.iter().map(|c| parse_len(c, OFFSET)).collect::<Option<Vec<_>>>()?;
            let v = four(&v)?;
            out.push((Top, Val::Len(v[0].clone())));
            out.push((Left, Val::Len(v[3].clone())));
        }
        "clip" | "clip-path" => {
            let c = comps.first()?;
            out.push((Clip, Val::Bool(clip_value(name, c)?)));
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::tokenizer::tokenize;

    fn color(s: &str) -> Option<Col> {
        let t = tokenize(s);
        let c = components(&t);
        if c.len() != 1 {
            return None;
        }
        parse_color(&c[0])
    }

    #[test]
    fn named_colours_are_sorted_and_complete() {
        assert_eq!(NAMED_COLORS.len(), 148);
        for w in NAMED_COLORS.windows(2) {
            assert!(w[0].0 < w[1].0, "{} {}", w[0].0, w[1].0);
        }
        assert_eq!(named_color("RebeccaPurple"), Some(0x663399));
        assert_eq!(named_color("nosuchcolour"), None);
    }

    #[test]
    fn colour_forms() {
        assert_eq!(color("red"), Some(Col::Rgba(0xff0000, 255)));
        assert_eq!(color("#abc"), Some(Col::Rgba(0xaabbcc, 255)));
        assert_eq!(color("#abcd"), Some(Col::Rgba(0xaabbcc, 0xdd)));
        assert_eq!(color("#123456"), Some(Col::Rgba(0x123456, 255)));
        assert_eq!(color("#12345680"), Some(Col::Rgba(0x123456, 0x80)));
        assert_eq!(color("#12345"), None);
        assert_eq!(color("#ggg"), None);
        assert_eq!(color("rgb(255, 0, 10)"), Some(Col::Rgba(0xff000a, 255)));
        assert_eq!(color("rgba(0,0,0,.5)"), Some(Col::Rgba(0, 128)));
        assert_eq!(color("rgb(100% 0% 0% / 25%)"), Some(Col::Rgba(0xff0000, 64)));
        assert_eq!(color("rgb(300 -5 0)"), Some(Col::Rgba(0xff0000, 255)));
        assert_eq!(color("hsl(120, 100%, 50%)"), Some(Col::Rgba(0x00ff00, 255)));
        assert_eq!(color("hsl(0deg 0% 100%)"), Some(Col::Rgba(0xffffff, 255)));
        assert_eq!(color("hsla(240, 100%, 50%, 0)"), Some(Col::Rgba(0x0000ff, 0)));
        assert_eq!(color("transparent"), Some(Col::Rgba(0, 0)));
        assert_eq!(color("currentColor"), Some(Col::Current));
        assert_eq!(color("light-dark(white, black)"), Some(Col::Rgba(0xffffff, 255)));
        assert_eq!(color("rgb(1,2)"), None);
        assert_eq!(color("oklch(0.5 0.1 20)"), None);
    }

    fn len(s: &str, r: LenRules) -> Option<Len> {
        let t = tokenize(s);
        let c = components(&t);
        parse_len(&c[0], r)
    }

    #[test]
    fn lengths_and_units() {
        assert_eq!(len("12px", MARGIN), Some(Len::Lin(Lin::px(12.0))));
        assert_eq!(len("1in", MARGIN), Some(Len::Lin(Lin::px(96.0))));
        assert_eq!(len("12pt", MARGIN), Some(Len::Lin(Lin::px(16.0))));
        assert_eq!(len("2em", MARGIN), Some(Len::Lin(Lin { em: 2.0, ..Lin::ZERO })));
        assert_eq!(len("0", MARGIN), Some(Len::Lin(Lin::ZERO)));
        assert_eq!(len("5", MARGIN), None);
        assert_eq!(len("-5px", PADDING), None);
        assert_eq!(len("10%", BORDER), None);
        assert_eq!(len("auto", PADDING), None);
        assert!(matches!(len("10vw", MARGIN), Some(Len::Lin(l)) if (l.px - 102.4).abs() < 0.01));
        assert_eq!(len("3furlongs", MARGIN), None);
    }

    #[test]
    fn calc_and_friends() {
        assert_eq!(len("calc(10px + 2em)", MARGIN), Some(Len::Lin(Lin { px: 10.0, em: 2.0, ..Lin::ZERO })));
        assert_eq!(len("calc((10px + 6px) * 2)", MARGIN), Some(Len::Lin(Lin::px(32.0))));
        assert_eq!(len("calc(100% / 4)", MARGIN), Some(Len::Lin(Lin { pct: 25.0, ..Lin::ZERO })));
        // A percentage mixed with pixels cannot be stored: dropped.
        assert_eq!(len("calc(100% - 20px)", MARGIN), None);
        assert_eq!(len("calc(1px / 0)", MARGIN), None);
        assert_eq!(len("calc(1px * 2px)", MARGIN), None);
        assert_eq!(len("calc(1px +)", MARGIN), None);
        assert_eq!(len("min(10px, 20px)", MARGIN), Some(Len::Lin(Lin::px(10.0))));
        assert_eq!(len("max(1em, 2em)", MARGIN), Some(Len::Lin(Lin { em: 2.0, ..Lin::ZERO })));
        assert_eq!(len("clamp(10px, 50px, 30px)", MARGIN), Some(Len::Lin(Lin::px(30.0))));
        let l = len("max(1em, 20px)", MARGIN).unwrap();
        assert!(matches!(l, Len::Calc(_)));
        assert_eq!(l.resolve(16.0, 16.0), Some(Lin::px(20.0)));
        assert_eq!(l.resolve(32.0, 16.0), Some(Lin { em: 1.0, ..Lin::ZERO }));
        assert_eq!(len("calc(-5px)", PADDING), Some(Len::Lin(Lin::ZERO)));
        let deep = "calc(".repeat(100) + "1px" + &")".repeat(100);
        assert_eq!(len(&deep, MARGIN), None);
    }

    fn decls(name: &str, v: &str) -> Vec<Declaration> {
        let t = tokenize(v);
        let mut out = Vec::new();
        parse_property(name, &t, v, false, &mut out);
        out
    }

    #[test]
    fn shorthands_expand() {
        let d = decls("margin", "1px 2px 3px");
        assert_eq!(d.len(), 4);
        assert_eq!(d[3].kind, DeclKind::Long(Prop::MarginLeft, Val::Len(Len::Lin(Lin::px(2.0)))));
        let d = decls("border", "2px solid red");
        assert_eq!(d.len(), 12);
        assert!(d.contains(&Declaration { kind: DeclKind::Long(Prop::BorderLeftStyle, Val::Bool(true)), important: false }));
        assert!(decls("border", "2px solid red blue").is_empty());
        assert!(decls("margin", "1px 2px 3px 4px 5px").is_empty());
        let d = decls("font", "italic bold 12px/1.5 Arial, sans-serif");
        assert_eq!(d.len(), 3);
        assert!(decls("font", "12px").is_empty());
        assert_eq!(decls("all", "unset").len(), NPROPS);
        assert!(decls("nonsense", "1px").is_empty());
        assert!(matches!(decls("margin", "var(--x) 1px")[0].kind, DeclKind::Pending(..)));
        assert!(matches!(decls("--Main-Color", " #fff ")[0].kind, DeclKind::Custom(ref n, ref v) if n == "--Main-Color" && v == "#fff"));
    }

    #[test]
    fn display_values() {
        let d = |v: &str| match decls("display", v).first().map(|d| d.kind.clone()) {
            Some(DeclKind::Long(_, Val::Display(x))) => Some(x),
            _ => None,
        };
        assert_eq!(d("flex"), Some(Display::Block));
        assert_eq!(d("grid"), Some(Display::Block));
        assert_eq!(d("inline-flex"), Some(Display::InlineBlock));
        assert_eq!(d("contents"), Some(Display::Inline));
        assert_eq!(d("table-row-group"), Some(Display::Block));
        assert_eq!(d("table-cell"), Some(Display::TableCell));
        assert_eq!(d("inline-table"), Some(Display::Table));
        assert_eq!(d("table-column"), Some(Display::None));
        assert_eq!(d("block flow"), Some(Display::Block));
        assert_eq!(d("inline flow-root"), Some(Display::InlineBlock));
        assert_eq!(d("block flow list-item"), Some(Display::ListItem));
        assert_eq!(d("wobbly"), None);
    }
}
