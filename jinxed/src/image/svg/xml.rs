//! As much of XML and CSS as drawings need: tags with their attributes one
//! after the other, the rules of `<style>`, numbers and colours.

/// One tag: what is between `<` and `>`.
#[derive(Clone, Copy)]
pub struct Tag<'a> {
    /// Without the part before a colon.
    pub name: &'a [u8],
    pub attrs: &'a [u8],
    /// It ends an element.
    pub closes: bool,
    /// The element has nothing in it.
    pub empty: bool,
    /// Where the next thing starts.
    pub end: usize,
}

pub fn find(b: &[u8], at: usize, what: &[u8]) -> Option<usize> {
    b.get(at..)?.windows(what.len()).position(|w| w == what).map(|i| at + i)
}

/// The next tag from `at` on.
pub fn tag(b: &[u8], mut at: usize) -> Option<Tag<'_>> {
    loop {
        at = find(b, at, b"<")?;
        let rest = &b[at..];
        if rest.starts_with(b"<!--") {
            at = find(b, at, b"-->")? + 3;
        } else if rest.starts_with(b"<![CDATA[") {
            at = find(b, at, b"]]>")? + 3;
        } else if rest.starts_with(b"<?") {
            at = find(b, at, b"?>")? + 2;
        } else if rest.starts_with(b"<!") {
            // A DOCTYPE, maybe with declarations in brackets.
            let mut inside = false;
            at += rest.iter().position(|&c| {
                inside = if inside { c != b']' } else { c == b'[' };
                c == b'>' && !inside
            })? + 1;
        } else {
            break;
        }
    }
    let mut quote = 0;
    let len = b[at..].iter().position(|&c| {
        if quote == 0 && (c == b'"' || c == b'\'') {
            quote = c;
        } else if c == quote {
            quote = 0;
        }
        c == b'>' && quote == 0
    })?;
    let mut s = &b[at + 1..at + len];
    let closes = s.starts_with(b"/");
    let empty = s.ends_with(b"/");
    s = &s[closes as usize..];
    if empty && !s.is_empty() {
        s = &s[..s.len() - 1];
    }
    let (name, attrs) = s.split_at(s.iter().position(|c| c.is_ascii_whitespace()).unwrap_or(s.len()));
    Some(Tag { name: name.rsplit(|&c| c == b':').next().unwrap_or(name), attrs, closes, empty, end: at + len + 1 })
}

impl<'a> Tag<'a> {
    /// Calls `f` with each attribute's name and value.
    pub fn each(&self, mut f: impl FnMut(&'a [u8], &'a [u8])) {
        let mut s = self.attrs;
        while let Some(eq) = s.iter().position(|&c| c == b'=') {
            let name = s[..eq].trim_ascii();
            let name = name.rsplit(|c| c.is_ascii_whitespace()).next().unwrap_or(name);
            let rest = s[eq + 1..].trim_ascii_start();
            let Some((&q, rest)) = rest.split_first().filter(|(&q, _)| q == b'"' || q == b'\'') else { break };
            let Some(end) = rest.iter().position(|&c| c == q) else { break };
            f(name, rest[..end].trim_ascii());
            s = &rest[end + 1..];
        }
    }

    pub fn attr(&self, name: &[u8]) -> Option<&'a [u8]> {
        let mut found = None;
        self.each(|n, v| {
            if n == name && found.is_none() {
                found = Some(v);
            }
        });
        found
    }

    /// The name of the element it refers to.
    pub fn href(&self) -> Option<&'a [u8]> {
        let mut found = None;
        self.each(|n, v| {
            if n == b"href" || n.ends_with(b":href") {
                found = Some(v);
            }
        });
        found?.strip_prefix(b"#")
    }
}

/// Where the tag with this id starts.
pub fn by_id(b: &[u8], id: &[u8]) -> Option<usize> {
    // A long one could nearly be there at each quote of a big file.
    if id.is_empty() || id.len() > 256 {
        return None;
    }
    b.windows(id.len() + 2).enumerate().find_map(|(at, w)| {
        if !matches!(w[0], b'"' | b'\'') || w[id.len() + 1] != w[0] || &w[1..=id.len()] != id {
            return None;
        }
        let before = b[..at].trim_ascii_end().strip_suffix(b"=")?.trim_ascii_end().strip_suffix(b"id")?;
        before.last().filter(|c| c.is_ascii_whitespace())?;
        before.iter().rposition(|&c| c == b'<')
    })
}

/// Calls `f` with each `name: value` of a list of them.
pub fn declarations<'a>(s: &'a [u8], mut f: impl FnMut(&'a [u8], &'a [u8])) {
    for d in s.split(|&c| c == b';') {
        if let Some(i) = d.iter().position(|&c| c == b':') {
            let v = d[i + 1..].trim_ascii();
            let v = v.strip_suffix(b"!important").unwrap_or(v).trim_ascii_end();
            f(d[..i].trim_ascii(), v);
        }
    }
}

/// Calls `f` with what the rules of `sheet` that are for `tag` declare:
/// first those for its name, then for its classes, then for its id. Only
/// selectors about the element alone count.
pub fn rules<'a>(sheet: &'a [u8], tag: &Tag, mut f: impl FnMut(&'a [u8], &'a [u8])) {
    let (class, id) = (tag.attr(b"class").unwrap_or(b""), tag.attr(b"id").unwrap_or(b""));
    for weight in 0..3 {
        let mut s = sheet;
        while let Some(open) = s.iter().position(|&c| c == b'{') {
            let mut head = &s[..open];
            // What is before the last comment, `}` or `;` is not of it.
            if let Some(i) = head.iter().rposition(|&c| matches!(c, b'/' | b'}' | b';')) {
                head = &head[i + 1..];
            }
            s = &s[open + 1..];
            if head.trim_ascii().starts_with(b"@") {
                // Rules for some cases only (or a font): inside are rules
                // that are read as if by themselves.
                continue;
            }
            let end = s.iter().position(|&c| c == b'}').unwrap_or(s.len());
            if head.split(|&c| c == b',').any(|sel| matches(sel.trim_ascii(), tag.name, class, id) == Some(weight)) {
                declarations(&s[..end], &mut f);
            }
            s = &s[end..];
        }
    }
}

/// Whether a selector is for the element, and by what: 0 its name, 1 a
/// class, 2 its id.
fn matches(sel: &[u8], name: &[u8], class: &[u8], id: &[u8]) -> Option<u32> {
    let cut = sel.iter().position(|&c| c == b'.' || c == b'#').unwrap_or(sel.len());
    let (tag, mut rest) = sel.split_at(cut);
    if sel.is_empty() || !(tag.is_empty() || tag == b"*" || tag == name) {
        return None;
    }
    let mut weight = 0;
    while let Some((&kind, r)) = rest.split_first() {
        let cut = r.iter().position(|&c| c == b'.' || c == b'#').unwrap_or(r.len());
        let (what, next) = r.split_at(cut);
        let good = if kind == b'#' { what == id } else { class.split(|c| c.is_ascii_whitespace()).any(|c| c == what) };
        if !good || what.is_empty() {
            return None;
        }
        weight = weight.max(if kind == b'#' { 2 } else { 1 });
        rest = next;
    }
    Some(weight)
}

/// Numbers in a list, with whatever is between them.
pub struct Numbers<'a>(pub &'a [u8]);

impl Numbers<'_> {
    pub fn skip(&mut self) {
        let n = self.0.iter().take_while(|&&c| c == b',' || c.is_ascii_whitespace()).count();
        self.0 = &self.0[n..];
    }

    /// The next number if there is one here.
    pub fn next(&mut self) -> Option<f64> {
        self.skip();
        let s = self.0;
        let digits = |at: usize| s[at.min(s.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
        let mut n = matches!(s.first(), Some(b'+' | b'-')) as usize;
        let start = n;
        n += digits(n);
        let mut any = n > start;
        if s.get(n) == Some(&b'.') {
            let more = digits(n + 1);
            any |= more > 0;
            n += 1 + more;
        }
        if !any {
            return None;
        }
        if matches!(s.get(n), Some(b'e' | b'E')) {
            let sign = matches!(s.get(n + 1), Some(b'+' | b'-')) as usize;
            let more = digits(n + 1 + sign);
            // Not the start of a unit such as em.
            if more > 0 {
                n += 1 + sign + more;
            }
        }
        self.0 = &s[n..];
        let v: f64 = core::str::from_utf8(&s[..n]).ok()?.parse().ok()?;
        Some(v.clamp(-1e9, 1e9))
    }

    /// One digit that says yes or no, which need not have a space after it.
    pub fn flag(&mut self) -> Option<bool> {
        self.skip();
        let (&c, rest) = self.0.split_first().filter(|(&c, _)| c == b'0' || c == b'1')?;
        self.0 = rest;
        Some(c == b'1')
    }
}

/// A length in pixels; one in percent is of `whole`.
pub fn length(s: &[u8], whole: f64) -> Option<f64> {
    let mut n = Numbers(s);
    let v = n.next()?;
    let unit = match n.0 {
        b"%" => whole / 100.0,
        b"pt" => 4.0 / 3.0,
        b"pc" | b"em" | b"rem" => 16.0,
        b"ex" => 8.0,
        b"mm" => 96.0 / 25.4,
        b"cm" => 96.0 / 2.54,
        b"in" => 96.0,
        _ => 1.0,
    };
    Some(v * unit)
}

/// A colour with its alpha; None for what is not one.
pub fn colour(s: &[u8]) -> Option<u32> {
    if let Some(hex) = s.strip_prefix(b"#") {
        let v = u32::from_str_radix(core::str::from_utf8(hex).ok()?, 16).ok()?;
        let wide = |v: u32| [12, 8, 4, 0].iter().fold(0, |all, s| all << 8 | (v >> s & 15) * 17);
        return match hex.len() {
            3 => Some(wide(v) | 0xFF << 24),
            4 => Some(wide(v).rotate_right(8)),
            6 => Some(v | 0xFF << 24),
            8 => Some(v.rotate_right(8)),
            _ => None,
        };
    }
    if let Some(open) = s.iter().position(|&c| c == b'(') {
        let mut n = Numbers(&s[open + 1..]);
        let mut part = |whole: f64, percent: f64| {
            let v = n.next()?;
            n.skip();
            // Newer lists have a slash before the alpha.
            let v = if n.0.starts_with(b"%") { v * percent / 100.0 } else { v * whole };
            let used = n.0.iter().take_while(|c| !c.is_ascii_digit() && !matches!(c, b'.' | b'-' | b'+' | b')')).count();
            n.0 = &n.0[used..];
            Some(v)
        };
        let hsl = s[..open].eq_ignore_ascii_case(b"hsl") || s[..open].eq_ignore_ascii_case(b"hsla");
        if !hsl && !s[..open].eq_ignore_ascii_case(b"rgb") && !s[..open].eq_ignore_ascii_case(b"rgba") {
            return None;
        }
        let c = if hsl {
            let (h, s, l) = (part(1.0, 360.0)?, part(0.01, 1.0)?.clamp(0.0, 1.0), part(0.01, 1.0)?.clamp(0.0, 1.0));
            // CSS Color 4: each part goes up and down with the hue.
            let reach = s * if l < 0.5 { l } else { 1.0 - l };
            [0.0, 8.0, 4.0].map(|n: f64| {
                let k = (n + h / 30.0) % 12.0;
                let k = if k < 0.0 { k + 12.0 } else { k };
                (l - reach * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0
            })
        } else {
            [part(1.0, 255.0)?, part(1.0, 255.0)?, part(1.0, 255.0)?]
        };
        let a = part(255.0, 255.0).unwrap_or(255.0);
        return Some([a, c[0], c[1], c[2]].iter().fold(0, |all, v| all << 8 | (v + 0.5) as u8 as u32));
    }
    let at = NAMES.binary_search_by(|n| n.0.bytes().cmp(s.iter().map(|c| c.to_ascii_lowercase()))).ok()?;
    Some(NAMES[at].1 | 0xFF << 24)
}

/// In the order of the alphabet.
const NAMES: [(&str, u32); 147] = [
    ("aliceblue", 0xF0F8FF), ("antiquewhite", 0xFAEBD7), ("aqua", 0x00FFFF), ("aquamarine", 0x7FFFD4),
    ("azure", 0xF0FFFF), ("beige", 0xF5F5DC), ("bisque", 0xFFE4C4), ("black", 0x000000), ("blanchedalmond", 0xFFEBCD),
    ("blue", 0x0000FF), ("blueviolet", 0x8A2BE2), ("brown", 0xA52A2A), ("burlywood", 0xDEB887),
    ("cadetblue", 0x5F9EA0), ("chartreuse", 0x7FFF00), ("chocolate", 0xD2691E), ("coral", 0xFF7F50),
    ("cornflowerblue", 0x6495ED), ("cornsilk", 0xFFF8DC), ("crimson", 0xDC143C), ("cyan", 0x00FFFF),
    ("darkblue", 0x00008B), ("darkcyan", 0x008B8B), ("darkgoldenrod", 0xB8860B), ("darkgray", 0xA9A9A9),
    ("darkgreen", 0x006400), ("darkgrey", 0xA9A9A9), ("darkkhaki", 0xBDB76B), ("darkmagenta", 0x8B008B),
    ("darkolivegreen", 0x556B2F), ("darkorange", 0xFF8C00), ("darkorchid", 0x9932CC), ("darkred", 0x8B0000),
    ("darksalmon", 0xE9967A), ("darkseagreen", 0x8FBC8F), ("darkslateblue", 0x483D8B), ("darkslategray", 0x2F4F4F),
    ("darkslategrey", 0x2F4F4F), ("darkturquoise", 0x00CED1), ("darkviolet", 0x9400D3), ("deeppink", 0xFF1493),
    ("deepskyblue", 0x00BFFF), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1E90FF),
    ("firebrick", 0xB22222), ("floralwhite", 0xFFFAF0), ("forestgreen", 0x228B22), ("fuchsia", 0xFF00FF),
    ("gainsboro", 0xDCDCDC), ("ghostwhite", 0xF8F8FF), ("gold", 0xFFD700), ("goldenrod", 0xDAA520),
    ("gray", 0x808080), ("green", 0x008000), ("greenyellow", 0xADFF2F), ("grey", 0x808080), ("honeydew", 0xF0FFF0),
    ("hotpink", 0xFF69B4), ("indianred", 0xCD5C5C), ("indigo", 0x4B0082), ("ivory", 0xFFFFF0), ("khaki", 0xF0E68C),
    ("lavender", 0xE6E6FA), ("lavenderblush", 0xFFF0F5), ("lawngreen", 0x7CFC00), ("lemonchiffon", 0xFFFACD),
    ("lightblue", 0xADD8E6), ("lightcoral", 0xF08080), ("lightcyan", 0xE0FFFF), ("lightgoldenrodyellow", 0xFAFAD2),
    ("lightgray", 0xD3D3D3), ("lightgreen", 0x90EE90), ("lightgrey", 0xD3D3D3), ("lightpink", 0xFFB6C1),
    ("lightsalmon", 0xFFA07A), ("lightseagreen", 0x20B2AA), ("lightskyblue", 0x87CEFA), ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899), ("lightsteelblue", 0xB0C4DE), ("lightyellow", 0xFFFFE0), ("lime", 0x00FF00),
    ("limegreen", 0x32CD32), ("linen", 0xFAF0E6), ("magenta", 0xFF00FF), ("maroon", 0x800000),
    ("mediumaquamarine", 0x66CDAA), ("mediumblue", 0x0000CD), ("mediumorchid", 0xBA55D3), ("mediumpurple", 0x9370DB),
    ("mediumseagreen", 0x3CB371), ("mediumslateblue", 0x7B68EE), ("mediumspringgreen", 0x00FA9A),
    ("mediumturquoise", 0x48D1CC), ("mediumvioletred", 0xC71585), ("midnightblue", 0x191970), ("mintcream", 0xF5FFFA),
    ("mistyrose", 0xFFE4E1), ("moccasin", 0xFFE4B5), ("navajowhite", 0xFFDEAD), ("navy", 0x000080),
    ("oldlace", 0xFDF5E6), ("olive", 0x808000), ("olivedrab", 0x6B8E23), ("orange", 0xFFA500),
    ("orangered", 0xFF4500), ("orchid", 0xDA70D6), ("palegoldenrod", 0xEEE8AA), ("palegreen", 0x98FB98),
    ("paleturquoise", 0xAFEEEE), ("palevioletred", 0xDB7093), ("papayawhip", 0xFFEFD5), ("peachpuff", 0xFFDAB9),
    ("peru", 0xCD853F), ("pink", 0xFFC0CB), ("plum", 0xDDA0DD), ("powderblue", 0xB0E0E6), ("purple", 0x800080),
    ("red", 0xFF0000), ("rosybrown", 0xBC8F8F), ("royalblue", 0x4169E1), ("saddlebrown", 0x8B4513),
    ("salmon", 0xFA8072), ("sandybrown", 0xF4A460), ("seagreen", 0x2E8B57), ("seashell", 0xFFF5EE),
    ("sienna", 0xA0522D), ("silver", 0xC0C0C0), ("skyblue", 0x87CEEB), ("slateblue", 0x6A5ACD),
    ("slategray", 0x708090), ("slategrey", 0x708090), ("snow", 0xFFFAFA), ("springgreen", 0x00FF7F),
    ("steelblue", 0x4682B4), ("tan", 0xD2B48C), ("teal", 0x008080), ("thistle", 0xD8BFD8), ("tomato", 0xFF6347),
    ("turquoise", 0x40E0D0), ("violet", 0xEE82EE), ("wheat", 0xF5DEB3), ("white", 0xFFFFFF), ("whitesmoke", 0xF5F5F5),
    ("yellow", 0xFFFF00), ("yellowgreen", 0x9ACD32),
];

#[test]
fn colour_names_are_found() {
    assert!(NAMES.is_sorted_by_key(|n| n.0));
    assert_eq!([colour(b"AliceBlue"), colour(b"yellowgreen"), colour(b"yello")], [Some(0xFFF0F8FF), Some(0xFF9ACD32), None]);
}
