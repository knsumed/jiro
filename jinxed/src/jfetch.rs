//! jfetch (in jsh also `neofetch` and `fastfetch`): the arcane logo and what
//! this arcane is, side by side, as in docs/mockups/jfetch.html. Pure
//! formatting, no allocation: jsh finds the account name and the disk
//! (`Local`), jinxed the rest, and `write` lays it out in 80 columns.

use core::fmt::{self, Display, Write};

use lang::{say, t, tr};

use crate::account::{self, MAX_NAME};
use crate::appearance::RED;
use crate::gfx::Color;

#[cfg(test)]
mod tests;

/// The arcane logo, from the mockup (trailing spaces left out).
pub const LOGO: [&str; 16] = [
    "               .ooooo####ooo",
    "         :ooo####o:. o######:::.",
    "        .#o###o. .:  .::::::####o",
    " .o###. ###. :o#::o:...:o##o.o####.",
    " ###o:  ####..#o ::.:o:.o::##.o####o",
    "o######. #### .:.:#oo .  #::## o####:",
    "#######:  o##: :#####o.  #: ##o #####:",
    "######: .#::###o. .. .oo ..:#. o######",
    ":###o  :oo:  ###o:   .:o#o:.    :##:.",
    " ###.   .......::o#####o::.  o#.",
    " o###: :################o.   ###:",
    "  ::o#. o#######oo::..:o##. ######",
    "    ..       ..::oo######o.#####o.",
    "    .####: :#############o####:",
    "     o####: .##############o.",
    "         ..   :ooooo#####:",
];

/// The column where the facts start, right of the logo.
pub const INFO_COL: usize = 43;
/// The terminal's width: no line is longer.
pub const WIDTH: usize = 80;
/// The colour blocks under the facts (shown only with colour).
pub const SWATCHES: [Color; 8] = [0x3a3a3a, 0xe8331c, 0x5faf5f, 0xd7af3f, 0x3a7be0, 0xaf5fd7, 0x3fafaf, 0xd9d9d9];

/// Everything jfetch shows.
#[derive(Clone, Copy, Debug)]
pub struct Facts<'a> {
    /// The account's name (`None`: no account, or a damaged one).
    pub user: Option<&'a str>,
    pub uptime_ms: u64,
    /// The graphics screen, `None` in 80x25 text.
    pub screen: Option<(u32, u32)>,
    pub accent: Color,
    /// The CPU's brand string (see `brand`); empty if it has none.
    pub cpu: &'a str,
    /// How many of them run programs.
    pub cpus: usize,
    pub memory_used: u64,
    pub memory_total: u64,
    pub disk_used: u64,
    pub disk_total: u64,
    /// The files are on a RAM disk, lost at power off.
    pub disk_in_memory: bool,
}

/// What jsh finds itself: the account's name (never the rest of the
/// account file) and the disk, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    name: [u8; MAX_NAME],
    name_len: usize,
    pub disk_used: u64,
    pub disk_total: u64,
    pub disk_in_memory: bool,
}

impl Local {
    /// A name that is not a valid account name is left out.
    pub fn new(name: Option<&str>, disk_used: u64, disk_total: u64, disk_in_memory: bool) -> Local {
        let mut l = Local { name: [0; MAX_NAME], name_len: 0, disk_used, disk_total, disk_in_memory };
        if let Some(n) = name.filter(|n| account::valid_name(n)) {
            l.name[..n.len()].copy_from_slice(n.as_bytes());
            l.name_len = n.len();
        }
        l
    }

    pub fn name(&self) -> Option<&str> {
        let n = core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("");
        (!n.is_empty()).then_some(n)
    }
}

/// How a piece of the output looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// The values.
    Text,
    /// The logo, in the accent colour.
    Logo,
    /// The name, "arcane" and the keys, in the accent colour.
    Key,
    /// The dashes and the colons.
    Dim,
    /// The `@`.
    Bright,
    /// A block in `SWATCHES[i]` (spaces on that background).
    Swatch(u8),
}

/// An output that can change colour.
pub trait Paint: Write {
    /// Text written from now on looks like `s`.
    fn paint(&mut self, s: Style);
}

/// jfetch's text, without colour.
pub fn write(out: &mut impl Write, f: &Facts) -> fmt::Result {
    body(&mut Plain(out), f, false)
}

/// jfetch with colour, and the colour blocks under the facts. Ends in
/// `Style::Text`.
pub fn write_painted(out: &mut impl Paint, f: &Facts) -> fmt::Result {
    body(out, f, true)
}

struct Plain<'w, W: Write>(&'w mut W);

impl<W: Write> Write for Plain<'_, W> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.write_str(s)
    }
}

impl<W: Write> Paint for Plain<'_, W> {
    fn paint(&mut self, _: Style) {}
}

/// Passes on at most `left` characters; the rest is dropped.
struct Clip<'w, P: Paint> {
    out: &'w mut P,
    left: usize,
}

impl<P: Paint> Write for Clip<'_, P> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = s.char_indices().nth(self.left).map_or(s.len(), |(i, _)| i);
        self.left -= s[..end].chars().count();
        self.out.write_str(&s[..end])
    }
}

impl<P: Paint> Paint for Clip<'_, P> {
    fn paint(&mut self, s: Style) {
        self.out.paint(s);
    }
}

fn spaces(out: &mut impl Write, n: usize) -> fmt::Result {
    (0..n).try_for_each(|_| out.write_char(' '))
}

const KEYS: [&str; 13] = [
    "os", "kernel", "uptime", "shell", "terminal", "init", "resolution", "de", "theme", "font", "cpu", "memory", "disk",
];

fn body(out: &mut impl Paint, f: &Facts, colour: bool) -> fmt::Result {
    out.write_str("\n")?;
    for (row, logo) in LOGO.iter().enumerate() {
        out.paint(Style::Logo);
        out.write_str(logo)?;
        out.paint(Style::Text);
        if row < 2 + KEYS.len() {
            spaces(out, INFO_COL - logo.len())?;
            let mut info = Clip { out: &mut *out, left: WIDTH - INFO_COL };
            match row {
                0 => header(&mut info, f)?,
                1 => {
                    info.paint(Style::Dim);
                    let n = f.user.map_or(0, |u| u.len() + 1) + "arcane".len();
                    (0..n).try_for_each(|_| info.write_char('-'))?;
                }
                _ => {
                    let key = KEYS[row - 2];
                    info.paint(Style::Key);
                    info.write_str(tr(key))?;
                    info.paint(Style::Dim);
                    info.write_str(":")?;
                    info.paint(Style::Text);
                    info.write_str(" ")?;
                    value(&mut info, key, f)?;
                }
            }
            out.paint(Style::Text);
        }
        out.write_str("\n")?;
    }
    if colour {
        spaces(out, INFO_COL)?;
        for i in 0..SWATCHES.len() {
            out.paint(Style::Swatch(i as u8));
            out.write_str("   ")?;
        }
        out.paint(Style::Text);
        out.write_str("\n")?;
    }
    out.write_str("\n")
}

fn header(out: &mut impl Paint, f: &Facts) -> fmt::Result {
    if let Some(user) = f.user {
        out.paint(Style::Key);
        out.write_str(user)?;
        out.paint(Style::Bright);
        out.write_str("@")?;
    }
    out.paint(Style::Key);
    out.write_str("arcane")
}

fn value(out: &mut impl Write, key: &str, f: &Facts) -> fmt::Result {
    let graphics = f.screen.is_some();
    match key {
        "os" => out.write_str("arcane 0.1 x86_64"),
        "kernel" => out.write_str("jinxed 0.1"),
        "uptime" => write!(out, "{}", Uptime(f.uptime_ms)),
        "shell" => out.write_str("jsh"),
        "terminal" => out.write_str("arcane"),
        "init" => out.write_str("hajime"),
        "resolution" => match f.screen {
            Some((w, h)) => write!(out, "{}x{}", w, h),
            None => say!(out, "text {}", "80x25"),
        },
        "de" => out.write_str(if graphics { t!("arcane desktop") } else { t!("none") }),
        "theme" if f.accent == RED => out.write_str(t!("dark / red")),
        "theme" => say!(out, "dark / {}", format_args!("#{:06x}", f.accent & 0xFF_FFFF)),
        "font" => out.write_str(if graphics { "dejavu sans mono 13" } else { "vga 8x16" }),
        "cpu" if f.cpu.is_empty() => out.write_str(t!("unknown")),
        "cpu" if f.cpus > 1 => write!(out, "{} x {}", f.cpus, f.cpu),
        "cpu" => out.write_str(f.cpu),
        "memory" => write!(out, "{} / {}", Size(f.memory_used), Size(f.memory_total)),
        "disk" => {
            let place = if f.disk_in_memory { t!(" in RAM") } else { "" };
            write!(out, "{} / {} (jfs{})", Size(f.disk_used), Size(f.disk_total), place)
        }
        _ => Ok(()),
    }
}

/// Time since boot: "45 s", "12 min", "3 h 5 min".
#[derive(Clone, Copy, Debug)]
pub struct Uptime(pub u64);

impl Display for Uptime {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        let s = self.0 / 1000;
        let (h, m) = (s / 3600, s / 60 % 60);
        if s < 60 {
            write!(out, "{} s", s)
        } else if h == 0 {
            write!(out, "{} min", m)
        } else if m == 0 {
            write!(out, "{} h", h)
        } else {
            write!(out, "{} h {} min", h, m)
        }
    }
}

/// A size in bytes: "640 KiB", "42 MiB", "32 GiB", "1.5 GiB".
#[derive(Clone, Copy, Debug)]
pub struct Size(pub u64);

impl Display for Size {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        const KIB: u64 = 1 << 10;
        const MIB: u64 = 1 << 20;
        const GIB: u64 = 1 << 30;
        let b = self.0;
        if b >= GIB {
            let (whole, tenth) = (b / GIB, b % GIB * 10 / GIB);
            if tenth == 0 || whole >= 10 {
                write!(out, "{} {}", whole, t!("GiB"))
            } else {
                write!(out, "{}{}{} {}", whole, lang::point(), tenth, t!("GiB"))
            }
        } else if b >= MIB {
            write!(out, "{} {}", b / MIB, t!("MiB"))
        } else {
            write!(out, "{} {}", b.div_ceil(KIB), t!("KiB"))
        }
    }
}

/// The CPU's brand string from CPUID leaves 0x8000_0002 to 0x8000_0004
/// (eax, ebx, ecx, edx of each): printable ASCII only, up to the first
/// zero, runs of spaces made one, no spaces at the ends.
pub fn brand<'o>(leaves: &[[u32; 4]; 3], out: &'o mut [u8; 48]) -> &'o str {
    let mut n = 0;
    let bytes = leaves.iter().flatten().flat_map(|r| r.to_le_bytes());
    for b in bytes.take_while(|&b| b != 0) {
        let space = b == b' ';
        if !(0x20..0x7F).contains(&b) || (space && (n == 0 || out[n - 1] == b' ')) {
            continue;
        }
        out[n] = b;
        n += 1;
    }
    while n > 0 && out[n - 1] == b' ' {
        n -= 1;
    }
    core::str::from_utf8(&out[..n]).unwrap_or("")
}
