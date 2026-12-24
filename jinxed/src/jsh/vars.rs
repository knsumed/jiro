//! jsh's variables: `NAME=value`, `export`, `set`, `unset`, and `$NAME`,
//! `${NAME}`, `%NAME%`, `$?`, `~` and `!!` in a line, as Linux's and
//! Windows' shells read them.

/// Most variables a shell holds, and their sizes.
const COUNT: usize = 16;
const NAME_MAX: usize = 31;
const VALUE_MAX: usize = 127;
/// Longest line once its variables are put in.
pub const LINE_MAX: usize = 1024;

/// Characters a value may not hold: put in a line, they would be read as
/// its own `|`, `;`, `>`, quotes...
const SPECIAL: &[char] = &['|', '&', ';', '<', '>', '"', '\'', '\\'];

pub struct Vars {
    names: [[u8; NAME_MAX]; COUNT],
    values: [[u8; VALUE_MAX]; COUNT],
    lens: [(u8, u8); COUNT],
}

/// Why a variable could not be set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    BadName,
    BadValue,
    Full,
}

pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= NAME_MAX
        && !n.starts_with(|c: char| c.is_ascii_digit())
        && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Whether `v` can be put in a line as it is.
pub fn plain(v: &str) -> bool {
    !v.contains(SPECIAL) && !v.chars().any(char::is_control)
}

impl Vars {
    pub const fn new() -> Vars {
        Vars { names: [[0; NAME_MAX]; COUNT], values: [[0; VALUE_MAX]; COUNT], lens: [(0, 0); COUNT] }
    }

    fn find(&self, name: &str) -> Option<usize> {
        // Windows' names are the same whatever their case; Linux's are
        // seldom set twice in two cases.
        (0..COUNT).find(|&i| self.lens[i].0 > 0 && self.names[i][..self.lens[i].0 as usize].eq_ignore_ascii_case(name.as_bytes()))
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        let i = self.find(name)?;
        core::str::from_utf8(&self.values[i][..self.lens[i].1 as usize]).ok()
    }

    pub fn set(&mut self, name: &str, value: &str) -> Result<(), Refused> {
        if !valid_name(name) {
            return Err(Refused::BadName);
        }
        if value.len() > VALUE_MAX || !plain(value) {
            return Err(Refused::BadValue);
        }
        let i = self.find(name).or_else(|| (0..COUNT).find(|&i| self.lens[i].0 == 0)).ok_or(Refused::Full)?;
        self.names[i][..name.len()].copy_from_slice(name.as_bytes());
        self.values[i][..value.len()].copy_from_slice(value.as_bytes());
        self.lens[i] = (name.len() as u8, value.len() as u8);
        Ok(())
    }

    pub fn unset(&mut self, name: &str) {
        if let Some(i) = self.find(name) {
            self.lens[i] = (0, 0);
        }
    }

    /// Each variable set, as (name, value).
    pub fn each(&self) -> impl Iterator<Item = (&str, &str)> {
        (0..COUNT).filter(|&i| self.lens[i].0 > 0).map(|i| {
            let (n, v) = self.lens[i];
            (
                core::str::from_utf8(&self.names[i][..n as usize]).unwrap_or(""),
                core::str::from_utf8(&self.values[i][..v as usize]).unwrap_or(""),
            )
        })
    }
}

/// Gives a variable's value to the function it is given (None: there is
/// none).
/// The function is told whether the value is a path the shell knows
/// (`$PWD`): a stick's folder name, never split into words or taken for a
/// pattern.
pub type Lookup<'a> = dyn FnMut(&str, &mut dyn FnMut(&str, bool) -> Result<(), ()>) -> Option<Result<(), ()>> + 'a;

/// What can go wrong putting variables in a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong<'a> {
    TooLong,
    /// This variable's value holds `|`, `;`, a quote...: never put in a
    /// line (a folder name on a stick could run a command).
    NotPlain(&'a str),
}

/// `line` with `!!` (not in quotes) made `last`, the line before, into
/// `out`: its length, and whether there was one.
pub fn recall<'a>(line: &str, last: Option<&str>, out: &mut [u8; LINE_MAX]) -> Result<(usize, bool), Wrong<'a>> {
    let mut n = 0;
    let mut bang = false;
    let mut quote = None;
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        let piece = match (quote, last) {
            (None, Some(l)) if rest.starts_with("!!") => {
                bang = true;
                i += 2;
                l
            }
            _ => {
                let k = rest.chars().next().map_or(1, char::len_utf8);
                let c = rest.as_bytes()[0];
                quote = match quote {
                    None if c == b'"' || c == b'\'' => Some(c),
                    Some(q) if q == c => None,
                    q => q,
                };
                i += k;
                &rest[..k]
            }
        };
        if n + piece.len() > LINE_MAX {
            return Err(Wrong::TooLong);
        }
        out[n..n + piece.len()].copy_from_slice(piece.as_bytes());
        n += piece.len();
    }
    Ok((n, bang))
}

/// `line` with its variables put in, into `out`: `$NAME`, `${NAME}`,
/// `%NAME%` (from `value`, which knows the variables and the shell's own),
/// `~` at a word's start. Nothing inside '...'. Its length.
pub fn expand<'a>(line: &'a str, value: &mut Lookup<'_>, out: &mut [u8; LINE_MAX]) -> Result<usize, Wrong<'a>> {
    let mut n = 0;
    let mut put = |s: &str, n: &mut usize| -> Result<(), ()> {
        let end = *n + s.len();
        if end > LINE_MAX {
            return Err(());
        }
        out[*n..end].copy_from_slice(s.as_bytes());
        *n = end;
        Ok(())
    };
    let b = line.as_bytes();
    let mut i = 0;
    let mut single = false;
    let mut double = false;
    while i < b.len() {
        let c = b[i];
        let rest = &line[i..];
        let word_start = i == 0 || matches!(b[i - 1], b' ' | b'\t' | b'|' | b'&' | b';' | b'<' | b'>' | b'=');
        // What `rest` starts with, put in, and how long it was.
        let mut name: Option<(&str, usize, bool)> = None;
        if !single {
            if c == b'$' {
                if rest.starts_with("$?") {
                    name = Some(("?", 2, false));
                } else if let Some(inner) = rest.strip_prefix("${") {
                    if let Some(k) = inner.find('}').filter(|&k| valid_name(&inner[..k])) {
                        name = Some((&inner[..k], k + 3, false));
                    }
                } else {
                    let k = rest[1..].bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
                    if k > 0 && valid_name(&rest[1..1 + k]) {
                        name = Some((&rest[1..1 + k], k + 1, false));
                    }
                }
            } else if c == b'%' {
                if let Some(k) = rest[1..].find('%').filter(|&k| valid_name(&rest[1..1 + k])) {
                    name = Some((&rest[1..1 + k], k + 2, true));
                }
            } else if c == b'~' && word_start && !double && matches!(b.get(i + 1), None | Some(b'/' | b' ' | b'\\')) {
                name = Some(("HOME", 1, false));
            }
        }
        if let Some((var, len, windows)) = name {
            let mut wrong = None;
            let mut give = |v: &str, path: bool| -> Result<(), ()> {
                // Out of "...", a path's spaces would split it, its `*`
                // stand for other names.
                if !plain(v) || (path && !double && v.contains(|c: char| c.is_whitespace() || c == '*' || c == '?')) {
                    wrong = Some(());
                    return Err(());
                }
                put(v, &mut n)
            };
            let r = value(var, &mut give);
            if wrong.is_some() {
                return Err(Wrong::NotPlain(&rest[..len]));
            }
            match r {
                Some(Err(())) => return Err(Wrong::TooLong),
                // Windows keeps `%NAME%` as typed when there is none;
                // Linux puts nothing.
                None if windows => put(&rest[..len], &mut n).map_err(|_| Wrong::TooLong)?,
                _ => {}
            }
            i += len;
            continue;
        }
        match c {
            b'\'' if !double => single = !single,
            b'"' if !single => double = !double,
            _ => {}
        }
        let k = rest.chars().next().map_or(1, char::len_utf8);
        put(&rest[..k], &mut n).map_err(|_| Wrong::TooLong)?;
        i += k;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::string::String;

    fn ex(line: &str, last: Option<&str>) -> Result<(String, bool), Wrong<'static>> {
        let mut first = [0u8; LINE_MAX];
        let (n, bang) = recall(line, last, &mut first)?;
        let line = std::str::from_utf8(&first[..n]).unwrap();
        let line: &'static str = std::boxed::Box::leak(line.into());
        let mut v = Vars::new();
        v.set("A", "one").unwrap();
        let mut value = |name: &str, give: &mut dyn FnMut(&str, bool) -> Result<(), ()>| match name {
            "HOME" => Some(give("/arcane/home", true)),
            "PWD" => Some(give("/arcane/usb/usb0/a;b", true)),
            "OLDPWD" => Some(give("/arcane/usb/usb0/x ..", true)),
            "?" => Some(give("1", false)),
            _ => v.get(name).map(|x| give(x, false)),
        };
        let mut out = [0u8; LINE_MAX];
        expand(line, &mut value, &mut out).map(|n| (String::from_utf8(out[..n].to_vec()).unwrap(), bang))
    }

    #[test]
    fn variables_are_put_in() {
        assert_eq!(ex("echo $A ${A}x %a% $? ~ ~/f a~", None), Ok(("echo one onex one 1 /arcane/home /arcane/home/f a~".into(), false)));
        assert_eq!(ex("echo '$A' \"$A\" $NONE %NONE% $ 5% %", None), Ok(("echo '$A' \"one\"  %NONE% $ 5% %".into(), false)));
        assert_eq!(ex("sudo !!", Some("ls -r")), Ok(("sudo ls -r".into(), true)));
        assert_eq!(ex("echo !!", None), Ok(("echo !!".into(), false)));
        assert_eq!(ex("echo '!!' \"!!\" !!", Some("$A")), Ok(("echo '!!' \"!!\" one".into(), true)));
        assert_eq!(ex("rm -r $OLDPWD", None), Err(Wrong::NotPlain("$OLDPWD")));
        assert_eq!(ex("cd \"$OLDPWD\"", None), Ok(("cd \"/arcane/usb/usb0/x ..\"".into(), false)));
        assert_eq!(ex("cd $PWD", None), Err(Wrong::NotPlain("$PWD")));
        assert_eq!(ex(&"$A".repeat(400), None), Err(Wrong::TooLong));
        assert_eq!(ex("é$A€", None), Ok(("éone€".into(), false)));
    }

    #[test]
    fn values_are_checked() {
        let mut v = Vars::new();
        assert_eq!(v.set("1A", "x"), Err(Refused::BadName));
        assert_eq!(v.set("A", "x; rm -r /"), Err(Refused::BadValue));
        assert_eq!(v.set("A", &"x".repeat(200)), Err(Refused::BadValue));
        for i in 0..COUNT {
            v.set(&std::format!("V{i}"), "x").unwrap();
        }
        assert_eq!(v.set("MORE", "x"), Err(Refused::Full));
        v.set("v0", "y").unwrap();
        assert_eq!(v.get("V0"), Some("y"));
        v.unset("V0");
        assert_eq!(v.get("V0"), None);
        assert_eq!(v.each().count(), COUNT - 1);
    }
}
