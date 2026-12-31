//! jsh — the arcane shell. Plain-word commands over the arcane file system (jfs).
//! Output goes to any `core::fmt::Write`; the screen side lives in jyu.

use core::fmt::Write;

use jfs::{Disk, Error, Kind, Volume};
use lang::{sayln, t, tr};

use crate::bad;

use crate::account;
use crate::bt::host::Order;
use crate::fs::{self, FsError, Path};
use crate::jfetch;
use crate::jyu::complete::{complete, Completion};
use crate::jyu::history::History;
use crate::latin;
use crate::notify::Line;
use crate::net::wall::Ask;
use crate::services::Name;
use crate::settings::draw::Buf;
use crate::wifi::{self, known::Network};
use line::{Capture, Join, Redirect, Watch, Wrong};
use vars::Vars;

pub const COMMANDS: [&str; 47] = [
    "help", "ls", "cat", "cd", "where", "run", "go", "tasks", "stop", "services", "start", "write", "add", "make",
    "delete", "move", "copy", "rename", "echo", "touch", "search", "first", "last", "count", "sort", "unique", "find",
    "set", "unset", "whoami", "hostname", "date", "disk", "smart", "volume", "net", "battery", "report", "suspend", "clear", "about", "jfetch", "history",
    "notify", "firewall", "bluetooth", "wifi",
];

/// The names Linux and Windows give jsh's commands, and the command each
/// is: typed, they do what they do there.
pub const OTHER_NAMES: [(&str, &str); 38] = [
    ("export", "set"),
    ("env", "set"),
    ("printenv", "set"),
    ("time", "date"),
    ("logname", "whoami"),
    ("grep", "search"),
    ("findstr", "search"),
    ("head", "first"),
    ("tail", "last"),
    ("wc", "count"),
    ("uniq", "unique"),
    ("more", "cat"),
    ("less", "cat"),
    ("pwd", "where"),
    ("cp", "copy"),
    ("mv", "move"),
    ("rm", "delete"),
    ("mkdir", "make"),
    ("rmdir", "rmdir"),
    ("ps", "tasks"),
    ("kill", "stop"),
    ("df", "disk"),
    ("uname", "about"),
    ("dir", "ls"),
    ("type", "cat"),
    ("xcopy", "copy"),
    ("del", "delete"),
    ("erase", "delete"),
    ("md", "make"),
    ("rd", "rmdir"),
    ("ren", "rename"),
    ("cls", "clear"),
    ("tasklist", "tasks"),
    ("taskkill", "stop"),
    ("ver", "about"),
    ("chdir", "cd"),
    ("neofetch", "jfetch"),
    ("fastfetch", "jfetch"),
];

/// Names of Windows commands: `/x` after them is an option, not a path.
const WINDOWS: [&str; 17] = [
    "dir", "type", "copy", "xcopy", "del", "erase", "md", "rd", "ren", "move", "tasklist", "taskkill", "chdir", "findstr", "find",
    "sort", "more",
];

/// Most words read from a line.
const MAX_WORDS: usize = 32;
/// Most words given to a command once `*` and `?` stand for names.
const MAX_ARGV: usize = 64;
/// What one pipe (`|`, `>`, `<`) holds.
pub const PIPE: usize = 256 << 10;
/// Most lines `sort` sorts.
pub const SORT_LINES: usize = 16384;
/// Room for the names `*` and `?` stand for in one command.
const NAMES: usize = 4096;
/// What a copy moves at a time: each piece costs a table write and a
/// flush.
const COPY: usize = 65536;
/// What is read at a time from a file shown or searched.
const CHUNK: usize = 4096;

/// Room for a line's pipes: what the command before wrote (`a`), what this
/// one writes (`b`), `sort`'s text and lines, the names `*` stood for, and
/// a piece of the file being copied.
/// All zeros is ready to use.
pub struct Pipes {
    a: [u8; PIPE],
    b: [u8; PIPE],
    c: [u8; PIPE],
    spans: [(u32, u32); SORT_LINES],
    names: [u8; NAMES],
    copy: [u8; COPY],
}

/// The room a command may use, besides its input.
struct Work<'a> {
    sort_text: &'a mut [u8],
    spans: &'a mut [(u32, u32)],
    names: &'a mut [u8],
    copy: &'a mut [u8],
}

/// A word of a command line, and where it ends in the line.
#[derive(Clone, Copy, Default)]
struct Word<'a> {
    text: &'a str,
    end: usize,
    quoted: bool,
    /// A quote touches other text (`"a b"c`, `a"b`): what name is meant
    /// is not clear, and nothing is done with it.
    glued: bool,
}

/// Splits `line` at spaces; "..." and '...' keep spaces in a word, as in
/// Linux's and Windows' shells. The words, and whether more were left.
fn words<'a>(line: &'a str, out: &mut [Word<'a>; MAX_WORDS]) -> (usize, bool) {
    let mut i = 0;
    let mut n = 0;
    while n < MAX_WORDS {
        while let Some(c) = line[i..].chars().next().filter(|c| c.is_whitespace()) {
            i += c.len_utf8();
        }
        if i >= line.len() {
            break;
        }
        let rest = &line[i..];
        out[n] = match rest.as_bytes()[0] {
            q @ (b'"' | b'\'') => match rest[1..].find(q as char) {
                Some(k) => {
                    let end = i + 2 + k;
                    let glued = line[end..].chars().next().is_some_and(|c| !c.is_whitespace());
                    Word { text: &rest[1..1 + k], end, quoted: true, glued }
                }
                None => Word { text: &rest[1..], end: line.len(), quoted: true, glued: false },
            },
            _ => {
                let k = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let text = &rest[..k];
                Word { text, end: i + k, quoted: false, glued: text.contains(['"', '\'']) }
            }
        };
        i = out[n].end;
        n += 1;
    }
    (n, !line[i..].trim().is_empty())
}

/// Options given to a command (`-r`, `/s`, ...).
#[derive(Clone, Copy, Default)]
struct Options {
    /// `-r`, `-R`, `/s`: folders and all they hold.
    all: bool,
    /// `-p`: the folders above too.
    parents: bool,
    /// `-f`, `/q`: nothing said of what is not there.
    quiet: bool,
}

/// Longest argument text given to a program: a path or link of 255 bytes
/// after `open app.zen_browser.zen `.
pub const MAX_ARGS: usize = 287;

/// A program found by `run`: where it is, its checked header, and its
/// arguments (what followed its name on the line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    pub path: Path,
    pub header: jx::Header,
    /// A Linux program (ELF) instead of a `.jx` one; `header` is unused.
    pub linux: Option<crate::linux::elf::Image>,
    args: [u8; MAX_ARGS],
    args_len: usize,
}

impl Program {
    pub fn args(&self) -> &str {
        core::str::from_utf8(&self.args[..self.args_len]).unwrap_or("")
    }

    /// Sets the arguments; false (and no change) if they are too long.
    pub fn set_args(&mut self, args: &str) -> bool {
        if args.len() > MAX_ARGS {
            return false;
        }
        self.args[..args.len()].copy_from_slice(args.as_bytes());
        self.args_len = args.len();
        true
    }

    /// The program's name: its file name without `.jx`.
    pub fn name(&self) -> &str {
        let file = jfs::name(self.path.as_str());
        file.strip_suffix(".jx").unwrap_or(file)
    }
}

/// What `run` and `go` open beside the programs.
const SETTINGS: &str = "settings";

/// What the screen side must do after a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    ClearScreen,
    /// Run a program and wait for it to end.
    Run(Program),
    /// Start a program and come back to the prompt at once.
    Go(Program),
    /// Open the settings: jinxed's own window, and no program.
    Settings,
    /// List the tasks.
    Tasks,
    /// Stop the task with this id.
    Stop(u32),
    /// List the services.
    Services,
    /// Start this service.
    Start(Name),
    /// Stop this service.
    StopService(Name),
    /// Show the sound volume, or set it (0-100).
    Volume(Option<u8>),
    /// Show the network: the card and the addresses.
    Net,
    /// The firewall: show it, or change it.
    Firewall(Ask),
    /// Show the devices over Bluetooth, or do this first.
    Bluetooth(Option<Order>),
    /// Show the Wi-Fi networks, or join one.
    Wifi(Wifi),
    /// Show the battery, the mains, the temperature and the lid.
    Battery,
    /// Write the hardware report on a USB stick.
    Report,
    /// Suspend the machine to its memory.
    Suspend,
    /// Show what the disks say of their health.
    Smart,
    /// Show a notification.
    Notify { title: Line<96>, text: Line<256>, urgent: bool },
    /// Show jfetch: what jsh found, and what jinxed knows.
    Jfetch(jfetch::Local),
    /// Show the day, the time, or both (`date`, `time`).
    Clock { date: bool, time: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wifi {
    Show,
    On(bool),
    /// Without a password: the one known, if there is one.
    Join(Network),
    Leave,
    Forget(wifi::Name),
}

/// `line` as the history and the log keep it: without what follows `wifi
/// join`, which may be a password.
pub fn kept(line: &str) -> &str {
    let mut before = "";
    for w in line.split_ascii_whitespace() {
        if before.eq_ignore_ascii_case("wifi") && matches!(w, "join" | "hidden") {
            return &line[..w.as_ptr() as usize - line.as_ptr() as usize + w.len()];
        }
        before = w.rsplit(['&', '|', ';']).next().unwrap_or(w);
    }
    line
}

pub struct Shell {
    cwd: Path,
    memory_only: bool,
    /// The command's output goes into a pipe or a file: `ls` gives one
    /// name a line there, as on Linux.
    to_pipe: bool,
    /// Columns of the screen.
    pub width: usize,
    vars: Vars,
    /// The folder before the last `cd` (`cd -`).
    old: Path,
    /// Whether the last line went well (`$?`).
    status: bool,
}

/// What `wifi` with `args` asks for, or what is wrong with it (None: all).
fn wifi_command(args: &[&str]) -> Result<Wifi, Option<&'static str>> {
    let name = |n: &str| wifi::Name::new(n.as_bytes()).filter(|n| !n.get().is_empty()).ok_or(Some(lang::key!("a name has 1 to 32 bytes")));
    Ok(match args {
        [] => Wifi::Show,
        ["on"] => Wifi::On(true),
        ["off"] => Wifi::On(false),
        ["leave"] => Wifi::Leave,
        ["forget", n] => Wifi::Forget(name(n)?),
        [how @ ("join" | "hidden"), n, rest @ ..] if rest.len() < 2 => {
            let typed = rest.first().map_or(&b""[..], |s| s.as_bytes());
            let secret = wifi::Secret::new(typed).filter(|_| rest.is_empty() || wifi::good_secret(typed));
            let secret = secret.ok_or(Some(lang::key!("a password has 8 to 63 characters")))?;
            Wifi::Join(Network { name: name(n)?, secret, only_wpa3: false, hidden: *how == "hidden" })
        }
        _ => return Err(None),
    })
}

/// Most names offered by one completion.
const MAX_MATCHES: usize = 32;

/// A small text buffer (for paths and lines built by jsh).
struct Text {
    buf: [u8; 2 * fs::MAX_PATH],
    len: usize,
}

impl Text {
    fn new() -> Text {
        Text { buf: [0; 2 * fs::MAX_PATH], len: 0 }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len + s.len();
        if end > self.buf.len() {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Names side by side, none cut at the end of a line.
struct Row {
    used: usize,
    width: usize,
}

impl Row {
    fn add(&mut self, out: &mut (impl Write + ?Sized), name: &str, folder: bool) -> core::fmt::Result {
        let n = name.chars().count() + folder as usize;
        let sep = match self.used {
            0 => "",
            used if used + 2 + n > self.width => "\n",
            _ => "  ",
        };
        self.used = if sep == "  " { self.used + 2 + n } else { n };
        write!(out, "{}{}{}", sep, name, if folder { "/" } else { "" })
    }
}

fn private(out: &mut (impl Write + ?Sized), cmd: &str) -> core::fmt::Result {
    bad!(out, "{}: this file is private", cmd)
}

/// What `bluetooth` is told to do: nothing, but for a word it knows, with a
/// device's number after some.
fn bluetooth_order(word: Option<&str>, rest: &[&str]) -> Result<Option<Order>, ()> {
    let number = match rest {
        [] => None,
        [n] => Some(n.parse().map_err(|_| ())?),
        _ => return Err(()),
    };
    Ok(Some(match (word, number) {
        (None, _) => return Ok(None),
        (Some("on"), None) => Order::On(true),
        (Some("off"), None) => Order::On(false),
        (Some("scan"), None) => Order::Search,
        (Some("yes"), None) => Order::Answer(true),
        (Some("no"), None) => Order::Answer(false),
        (Some("pair"), Some(n)) => Order::Pair(n),
        (Some("connect"), Some(n)) => Order::Connect(n),
        (Some("disconnect"), Some(n)) => Order::Disconnect(n),
        (Some("forget"), Some(n)) => Order::Forget(n),
        _ => return Err(()),
    }))
}

impl Default for Shell {
    fn default() -> Self {
        Shell::new()
    }
}

impl Shell {
    /// A shell in `/arcane/home`.
    pub fn new() -> Shell {
        let home = Path::from_str(fs::HOME).unwrap_or(Path::root());
        Shell { cwd: home, memory_only: false, to_pipe: false, width: 80, vars: Vars::new(), old: home, status: true }
    }

    /// Tells `disk` that files are lost at power off.
    pub fn set_memory_only(&mut self, yes: bool) {
        self.memory_only = yes;
    }

    pub fn cwd(&self) -> &str {
        self.cwd.as_str()
    }

    /// Gives `give` the value of variable `name`: one set, or the shell's
    /// own. None if there is none.
    fn value<D: Disk>(&self, name: &str, vol: &mut Volume<'_, D>, give: &mut dyn FnMut(&str, bool) -> Result<(), ()>) -> Option<Result<(), ()>> {
        let up = |n: &str| name.eq_ignore_ascii_case(n);
        if name == "?" || up("ERRORLEVEL") {
            return Some(give(if self.status { "0" } else { "1" }, false));
        }
        if let Some(v) = self.vars.get(name) {
            return Some(give(v, false));
        }
        if up("PWD") || up("CD") {
            return Some(give(self.cwd(), true));
        }
        if up("OLDPWD") {
            return Some(give(self.old.as_str(), true));
        }
        Some(give(match () {
            _ if up("HOME") || up("USERPROFILE") => fs::HOME,
            _ if up("PATH") => fs::PROGRAMS_FOLDER,
            _ if up("HOSTNAME") || up("COMPUTERNAME") => "arcane",
            _ if up("SHELL") => "jsh",
            _ if up("OS") => "arcane",
            _ if up("USER") || up("USERNAME") || up("LOGNAME") => {
                let local = self.jfetch(vol);
                return Some(give(local.name().unwrap_or("arcane"), false));
            }
            _ => return None,
        }, false))
    }

    /// `NAME=value`, `set NAME=value`, `export NAME="a b"`; `set NAME=`
    /// takes it away, as on Windows.
    fn assign(&mut self, typed: &str, text: &str, out: &mut impl Write) -> core::fmt::Result {
        let Some((name, value)) = text.split_once('=') else {
            return bad!(out, "usage: {} NAME=value", typed);
        };
        let value = value.trim();
        let (value, quoted) = match value.as_bytes() {
            [q @ (b'"' | b'\''), .., e] if q == e && value.len() >= 2 => (&value[1..value.len() - 1], true),
            _ => (value, false),
        };
        // `LANG=C ls` on Linux runs ls: never keep "C ls" without a word.
        // Windows' `set` keeps the spaces, as cmd does.
        if !quoted && !typed.eq_ignore_ascii_case("set") && value.contains(char::is_whitespace) {
            return bad!(out, "{}: a value with spaces goes in quotes (NAME=\"a b\"); a command after NAME=value is not run yet", typed);
        }
        if value.is_empty() && vars::valid_name(name) {
            self.vars.unset(name);
            return Ok(());
        }
        match self.vars.set(name, value) {
            Ok(()) => Ok(()),
            Err(vars::Refused::BadName) => bad!(out, "{}: bad name: {}", typed, name),
            Err(vars::Refused::BadValue) => bad!(out, "{}: a value holds at most 127 characters, none of | & ; < > \\ or quotes", typed),
            Err(vars::Refused::Full) => bad!(out, "{}: too many variables (unset one)", typed),
        }
    }

    /// Runs a command line: commands joined by `|`, `&&`, `||`, `;` or
    /// `&`, each with `>`, `>>` or `<` after it. `effects` does what only
    /// the screen side can (an `Effect`), writing to the output it is
    /// given (the screen when told `true`), and says whether it went well.
    pub fn run_line<D: Disk>(
        &mut self,
        line: &str,
        history: &mut History,
        vol: &mut Volume<'_, D>,
        pipes: &mut Pipes,
        out: &mut impl Write,
        effects: &mut dyn FnMut(Effect, &str, Option<&[u8]>, &mut dyn Write, bool) -> bool,
    ) {
        // `history` ends with this line: `!!` is the one before.
        let last = history.len().checked_sub(2).and_then(|i| history.get(i));
        let mut first = [0u8; vars::LINE_MAX];
        let mut buf = [0u8; vars::LINE_MAX];
        // `!!` first, then the variables of the line it makes.
        let mut recalled = 0;
        let expanded = vars::recall(line, last, &mut first).and_then(|(n, bang)| {
            recalled = if bang { n } else { 0 };
            let line = core::str::from_utf8(&first[..n]).unwrap_or("");
            vars::expand(line, &mut |name, give| self.value(name, vol, give), &mut buf)
        });
        // The line `!!` made, as Linux's shells show it.
        if recalled > 0 {
            let made = core::str::from_utf8(&first[..recalled]).unwrap_or("");
            let _ = writeln!(out, "{}", made);
            // Kept as run, as Linux's shells do: a second `!!` runs it again.
            history.set_last(made);
        }
        let n = match expanded {
            Ok(r) => r,
            Err(e) => {
                let _ = match e {
                    vars::Wrong::TooLong => sayln!(out, "jsh: the line is too long"),
                    vars::Wrong::NotPlain(v) => sayln!(out, "jsh: {} holds a sign the line would read as its own: type it instead", v),
                };
                self.status = false;
                return;
            }
        };
        let line = core::str::from_utf8(&buf[..n]).unwrap_or("");
        if let Err(w) = line::check(line) {
            self.status = false;
            let _ = match w {
                Wrong::Missing(s) => sayln!(out, "jsh: a command is missing next to {}", s),
                Wrong::NoFile(s) => sayln!(out, "jsh: no file after {}", s),
                Wrong::Unclear => sayln!(out, "jsh: one > (or >>) and one <, each with one file, after the command"),
            };
            return;
        }
        let mut rest = line;
        let mut ok = true;
        let mut skip = false;
        // How much the command before wrote into the pipe (`pipes.a`).
        let mut piped: Option<usize> = None;
        loop {
            let (cmd, join, after) = line::split(rest);
            let (words, redirect) = line::redirects(cmd).unwrap_or((cmd, Redirect::default()));
            if !skip && !words.trim().is_empty() {
                ok = self.stage(words, redirect, join, &mut piped, pipes, history, vol, out, effects);
                // Ctrl+C stops the whole line.
                if fs::pause(vol) {
                    let _ = sayln!(out, "jsh: stopped");
                    self.status = false;
                    return;
                }
            }
            match join {
                Join::Pipe => {}
                Join::And => skip = !ok,
                Join::Or => skip = ok,
                Join::Then => skip = false,
                Join::End => {
                    self.status = ok;
                    return;
                }
            }
            if join != Join::Pipe {
                piped = None;
            }
            rest = after;
        }
    }

    /// One command of a line, its input and output where the line says.
    /// Whether it went well.
    #[allow(clippy::too_many_arguments)]
    fn stage<D: Disk>(
        &mut self,
        words: &str,
        redirect: Redirect<'_>,
        join: Join,
        piped: &mut Option<usize>,
        pipes: &mut Pipes,
        history: &History,
        vol: &mut Volume<'_, D>,
        screen: &mut impl Write,
        effects: &mut dyn FnMut(Effect, &str, Option<&[u8]>, &mut dyn Write, bool) -> bool,
    ) -> bool {
        let Pipes { a, b, c, spans, names, copy } = pipes;
        let mut said = Watch::new(screen, None);
        if let Some(file) = redirect.from {
            match self.load(file, a, vol, &mut said) {
                Some(n) => *piped = Some(n),
                None => return false,
            }
        }
        let input = piped.map(|n| &a[..n]);
        let capture = join == Join::Pipe || redirect.to.is_some();
        let mut cap = Capture::new(b);
        let work = Work { sort_text: c, spans, names, copy };
        let ok = {
            let mut w = if capture { Watch::new(&mut cap, Some(&mut said)) } else { Watch::new(&mut said, None) };
            self.to_pipe = capture;
            let effect = self.one(words, input, work, history, vol, &mut w);
            self.to_pipe = false;
            let done = match effect {
                Effect::None => true,
                // A Linux program reads what came instead of the keys; arcane's
                // own read neither. `go` keeps nothing of what they show.
                Effect::Run(p) | Effect::Go(p) if input.is_some() && p.linux.is_none() => {
                    let first = words.split_whitespace().next().unwrap_or("");
                    let _ = bad!(w, "{}: an arcane program can't read from | or <", first);
                    false
                }
                Effect::Go(_) if capture => {
                    let first = words.split_whitespace().next().unwrap_or("");
                    let _ = bad!(w, "{}: use run: go keeps nothing of what a program shows", first);
                    false
                }
                Effect::ClearScreen if capture => true,
                e => effects(e, self.cwd(), input, &mut w, !capture),
            };
            done && !w.bad
        };
        let len = cap.len;
        if cap.over {
            let to = if redirect.to.is_some() { t!("to the file") } else { t!("through \u{7c}") };
            let _ = sayln!(said, "jsh: more than {} KiB went {}; the rest was left out", PIPE / 1024, to);
        }
        if let Some((file, add)) = redirect.to {
            let data = &b[..len];
            let _ = self.change("jsh", file, &mut said, |p| if add { files::append(p, data, vol) } else { files::write(p, data, vol) });
            *piped = Some(0);
        } else if join == Join::Pipe {
            a[..len].copy_from_slice(&b[..len]);
            *piped = Some(len);
        }
        ok && !said.bad
    }

    /// `< file`: the file, into `into`. None once what went wrong is said.
    fn load<D: Disk>(&self, file: &str, into: &mut [u8], vol: &mut Volume<'_, D>, out: &mut impl Write) -> Option<usize> {
        let path = match self.path(file) {
            Ok(p) => p,
            Err(e) => return said(fail(out, "jsh", e, file)),
        };
        if fs::is_private(path.as_str()) {
            return said(private(out, "jsh"));
        }
        let size = match files::info(path.as_str(), vol) {
            Ok(i) if i.kind == Kind::Folder => return said(fail(out, "jsh", Error::IsAFolder, file)),
            Ok(i) => i.size as usize,
            Err(e) => return said(fail(out, "jsh", e, file)),
        };
        if size > into.len() {
            return said(bad!(out, "jsh: {} is more than {} KiB", file, PIPE / 1024));
        }
        let mut n = 0;
        while n < size {
            match files::read(path.as_str(), n as u32, &mut into[n..size], vol) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) => return said(fail(out, "jsh", e, file)),
            }
        }
        if into[..n].contains(&0) {
            return said(bad!(out, "jsh: {} is not text", file));
        }
        Some(n)
    }

    /// The names `pattern` (`*.txt`, `pics/?.jpg`) stands for, written
    /// into `names` from `used`, each as typed (`pics/a.jpg`) and its place
    /// put in `found` from `nf`, in order. Err when there is no room.
    fn expand<D: Disk>(
        &self,
        pattern: &str,
        vol: &mut Volume<'_, D>,
        names: &mut [u8],
        used: &mut usize,
        found: &mut [(usize, usize)],
        nf: &mut usize,
    ) -> Result<(), ()> {
        let (dir, pat) = match pattern.rfind(['/', '\\']) {
            Some(i) => (&pattern[..=i], &pattern[i + 1..]),
            None => ("", pattern),
        };
        // Only the last name may stand for others.
        if text::is_pattern(dir) || pat.is_empty() {
            return Ok(());
        }
        let Ok(folder) = self.path(if dir.is_empty() { "." } else { dir }) else { return Ok(()) };
        // Names on a stick are the same whatever their case.
        let fold = fs::is_media(folder.as_str());
        let first = *nf;
        let mut full = false;
        let mut take = |name: &str, _: bool| {
            // A name with `\` (a stick's may have one) would be read as a
            // path, `x\..\..\home` reaching out of the folder.
            if name.contains('\\') || matches!(name, "." | "..") {
                return;
            }
            if full || (name.starts_with('.') && !pat.starts_with('.')) || !text::fits(pat, name, fold) {
                return;
            }
            if files::join(folder.as_str(), name).is_ok_and(|p| fs::is_private(p.as_str())) {
                return;
            }
            let len = dir.len() + name.len();
            if *nf == found.len() || *used + len > names.len() {
                full = true;
                return;
            }
            names[*used..*used + dir.len()].copy_from_slice(dir.as_bytes());
            names[*used + dir.len()..*used + len].copy_from_slice(name.as_bytes());
            found[*nf] = (*used, *used + len);
            *used += len;
            *nf += 1;
        };
        // A folder that is not there stands for nothing.
        let _ = match fs::mounted().and_then(|m| (m.list)(folder.as_str(), &mut take)) {
            Some(r) => r,
            None => vol.list(folder.as_str(), |name, kind| take(name, kind == Kind::Folder)),
        };
        if full {
            return Err(());
        }
        let names = &*names;
        found[first..*nf].sort_unstable_by(|x, y| names[x.0..x.1].cmp(&names[y.0..y.1]));
        Ok(())
    }

    /// Runs one command: `input` is what came through `|` or `<`.
    fn one<D: Disk>(
        &mut self,
        line: &str,
        input: Option<&[u8]>,
        work: Work<'_>,
        history: &History,
        vol: &mut Volume<'_, D>,
        out: &mut impl Write,
    ) -> Effect {
        // `NAME=value` alone, as Linux's shells take it, and after `set`
        // or `export` (before words: `"a b"` is the value's own).
        let t = line.trim();
        let (first, after) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        if ["set", "export"].iter().any(|c| first.eq_ignore_ascii_case(c)) && after.contains('=') {
            let _ = self.assign(first, after.trim(), out);
            return Effect::None;
        }
        if t.split_once('=').is_some_and(|(name, _)| vars::valid_name(name)) {
            let _ = self.assign(t.split_once('=').map_or("", |(n, _)| n), t, out);
            return Effect::None;
        }
        let mut all = [Word::default(); MAX_WORDS];
        let (n, over) = words(line, &mut all);
        if n == 0 {
            return Effect::None;
        }
        // As typed (for what is said back), and the command it is.
        let typed = all[0].text;
        let lower = |s: &str| {
            let mut b = [0u8; 16];
            let n = s.len().min(16);
            b[..n].copy_from_slice(&s.as_bytes()[..n]);
            b.make_ascii_lowercase();
            (b, n)
        };
        let (low, low_n) = lower(typed);
        let low = core::str::from_utf8(&low[..low_n]).unwrap_or("");
        let cmd = OTHER_NAMES.iter().find(|(n, _)| *n == low).map_or_else(
            || COMMANDS.iter().copied().find(|c| *c == low).unwrap_or(typed),
            |(_, c)| *c,
        );
        let windows = WINDOWS.contains(&low);
        // Else a program's name, as in Linux's and Windows' shells.
        let known = COMMANDS.contains(&cmd) || OTHER_NAMES.iter().any(|(_, c)| *c == cmd);
        // Lines whose text is taken as typed: only the words before it
        // count.
        let raw = !known || matches!(cmd, "write" | "add" | "run" | "go");
        if over && !raw {
            let _ = bad!(out, "{}: too many words", typed);
            return Effect::None;
        }
        if all[..if !known { 1 } else if raw { n.min(2) } else { n }].iter().any(|w| w.glued) {
            let _ = bad!(out, "{}: quotes go around a whole name", typed);
            return Effect::None;
        }
        // `*` and `?` stand for the names that fit, as in Linux's shells
        // (and Windows' commands); not in quotes, nor search's text.
        let Work { sort_text, spans, names, copy } = work;
        let globs = matches!(
            cmd,
            "ls" | "cat" | "delete" | "rmdir" | "copy" | "move" | "touch" | "search" | "first" | "last" | "count" | "sort" | "unique"
        );
        let mut found = [(0usize, 0usize); MAX_ARGV];
        let mut nf = 0;
        let mut used = 0;
        // For each word: the names it stands for, in `found`.
        let mut stands = [(0usize, 0usize); MAX_WORDS];
        let mut text_seen = cmd != "search";
        for (i, w) in all[1..n].iter().enumerate() {
            let option = !w.quoted && (w.text.starts_with('-') || (windows && w.text.len() == 2 && w.text.starts_with('/')));
            if option {
                continue;
            }
            if !text_seen {
                text_seen = true;
                continue;
            }
            if !globs || w.quoted || !text::is_pattern(w.text) {
                continue;
            }
            let from = nf;
            if self.expand(w.text, vol, names, &mut used, &mut found, &mut nf).is_err() {
                let _ = bad!(out, "{}: too many names fit {}", typed, w.text);
                return Effect::None;
            }
            stands[i] = (from, nf);
        }
        let names = &*names;
        let mut argv = [Word::default(); MAX_ARGV];
        let mut m = 0;
        for (i, w) in all[1..n].iter().enumerate() {
            let (from, to) = stands[i];
            if from == to {
                if m < MAX_ARGV {
                    argv[m] = *w;
                    m += 1;
                }
                continue;
            }
            for &(a, b) in &found[from..to] {
                if m < MAX_ARGV {
                    // Quoted: a name, never an option.
                    argv[m] = Word { text: core::str::from_utf8(&names[a..b]).unwrap_or(""), end: w.end, quoted: true, glued: false };
                    m += 1;
                }
            }
        }
        let argv = &argv[..m];
        // Options, for the commands that take them; the rest are arguments.
        let takes = matches!(cmd, "ls" | "copy" | "move" | "delete" | "rmdir" | "make");
        let mut opts = Options::default();
        let mut args = [""; MAX_ARGV];
        let mut ends = [0usize; MAX_ARGV];
        let mut k = 0;
        for w in argv {
            let t = w.text;
            let dash = t.len() > 1 && t.starts_with('-') && !t.starts_with("--");
            let slash = windows && t.len() == 2 && t.starts_with('/') && t.as_bytes()[1].is_ascii_alphabetic();
            if takes && !w.quoted && (dash || slash) {
                for c in t[1..].chars() {
                    match c.to_ascii_lowercase() {
                        'r' if dash => opts.all = true,
                        's' if slash => opts.all = true,
                        'p' if dash => opts.parents = true,
                        'f' if dash => opts.quiet = true,
                        'q' if slash => opts.quiet = true,
                        _ => {}
                    }
                }
                continue;
            }
            args[k] = t;
            ends[k] = w.end;
            k += 1;
        }
        let args = &args[..k];
        let arg = args.first().copied();
        let arg2 = args.get(1).copied();
        // The line after the `skip`-th argument, as typed.
        let rest = |skip: usize| if skip == 0 { line[all[0].end..].trim_start() } else { line[ends[skip - 1]..].trim_start() };
        let _ = match (cmd, arg, arg2) {
            ("help", ..) => out.write_str(lang::pick(&lang::shell::HELP)),
            ("ls", ..) if args.len() > 1 => self.ls_many(args, vol, out),
            ("ls", ..) => self.ls(arg.unwrap_or("."), vol, out),
            ("cat", None, _) => match input {
                Some(text) => text::lines(text::Src::Pipe(text), vol, &mut |l| text::put(out, l).is_ok()).map_or(Ok(()), |_| Ok(())),
                None => bad!(out, "usage: cat <file>"),
            },
            ("cat", ..) => {
                args.iter().try_for_each(|p| self.cat(p, vol, out))
            }
            ("search" | "first" | "last" | "count" | "sort" | "unique" | "find", ..) => {
                self.tool(cmd, typed, windows, argv, input, (sort_text, spans), vol, out)
            }
            ("cd", ..) => self.cd(arg.unwrap_or(fs::HOME), vol, out),
            ("where", ..) => writeln!(out, "{}", self.cwd()),
            ("run" | "go", None, _) => bad!(out, "usage: {} <program>", cmd),
            ("run" | "go", Some(p), _) => match find_program(&self.cwd, p, vol) {
                Ok(mut program) => {
                    if !program.set_args(rest(1)) {
                        let _ = bad!(out, "{}: arguments too long ({} characters at most)", cmd, MAX_ARGS);
                        return Effect::None;
                    }
                    return if cmd == "run" { Effect::Run(program) } else { Effect::Go(program) };
                }
                Err(RunError::Fs(Error::NotFound)) if p == SETTINGS => return Effect::Settings,
                Err(RunError::Fs(e)) => fail(out, cmd, e, p),
                Err(RunError::NotAProgram) => bad!(out, "{}: not a program: {}", cmd, p),
                Err(RunError::Linux(e)) => bad!(out, "{}: {}: {}", cmd, p, e.message()),
            },
            ("tasks", ..) => return Effect::Tasks,
            ("stop", None, _) => bad!(out, "usage: stop <task|service>"),
            // taskkill /pid 3, kill -9 3: the number.
            ("stop", Some(_), _) if args.iter().any(|a| a.parse::<u32>().is_ok()) => {
                return Effect::Stop(args.iter().find_map(|a| a.parse::<u32>().ok()).unwrap_or(0))
            }
            ("stop", Some(n), _) => match (n.parse::<u32>(), Name::new(n)) {
                (Ok(id), _) => return Effect::Stop(id),
                (_, Some(name)) => return Effect::StopService(name),
                _ => bad!(out, "stop: no such task or service: {}", n),
            },
            ("services", ..) => return Effect::Services,
            ("start", None, _) => bad!(out, "usage: start <service>"),
            ("start", Some(n), _) => match Name::new(n) {
                Some(name) => return Effect::Start(name),
                None => bad!(out, "start: no such service: {}", n),
            },
            ("write" | "add", Some(p), Some(_)) => self.write(cmd, p, rest(1), vol, out),
            ("write", ..) => bad!(out, "usage: write <file> <text>"),
            ("add", ..) => bad!(out, "usage: add <file> <text>"),
            ("make", None, _) => bad!(out, "usage: {} <folder>", typed),
            ("make", ..) => {
                for p in args {
                    self.make(typed, p, opts, vol, out);
                }
                Ok(())
            }
            ("delete" | "rmdir", None, _) => bad!(out, "usage: {} <path>", typed),
            ("delete" | "rmdir", ..) => {
                for p in args {
                    if fs::pause(vol) {
                        break;
                    }
                    self.delete(cmd, typed, p, opts, vol, out);
                }
                Ok(())
            }
            ("move" | "copy", Some(_), Some(_)) => {
                let (to, from) = args.split_last().unwrap_or((&"", &[]));
                let into_folder =
                    self.path(to).is_ok_and(|p| matches!(files::info(p.as_str(), vol), Ok(i) if i.kind == Kind::Folder));
                if from.len() > 1 && !into_folder {
                    fail(out, typed, Error::NotAFolder, to)
                } else {
                    for f in from {
                        if fs::pause(vol) {
                            break;
                        }
                        if cmd == "move" {
                            self.move_(typed, f, to, copy, vol, out);
                        } else {
                            self.copy(typed, f, to, opts.all || low != "cp", copy, vol, out);
                        }
                    }
                    Ok(())
                }
            }
            ("move" | "copy", ..) => bad!(out, "usage: {} <from> <to>", typed),
            ("rename", Some(p), Some(name)) => self.rename(typed, p, name, vol, out),
            ("rename", ..) => bad!(out, "usage: {} <path> <new name>", typed),
            ("echo", ..) => self.echo(argv, out),
            ("touch", None, _) => bad!(out, "usage: touch <file>"),
            ("touch", ..) => {
                for p in args {
                    self.touch(p, vol, out);
                }
                Ok(())
            }
            ("disk", ..) => self.disk(vol, out),
            ("smart", None, _) => return Effect::Smart,
            ("smart", ..) => out.write_str("\u{1}usage: smart\n"),
            ("volume", None, _) => return Effect::Volume(None),
            ("volume", Some(v), None) => match v.parse::<u8>() {
                Ok(v) if v <= 100 => return Effect::Volume(Some(v)),
                _ => bad!(out, "usage: volume [0-100]"),
            },
            ("volume", ..) => bad!(out, "usage: volume [0-100]"),
            ("net", None, _) => return Effect::Net,
            ("net", ..) => bad!(out, "usage: net"),
            ("firewall", ..) => {
                let port = |p: &str| p.parse().ok().filter(|&p: &u16| p != 0);
                let ask = match args {
                    [] => Some(Ask::Show),
                    ["on"] => Some(Ask::On(true)),
                    ["off"] => Some(Ask::On(false)),
                    ["allow", p] => port(p).map(Ask::Allow),
                    ["close", p] => port(p).map(Ask::Close),
                    _ => None,
                };
                if let Some(ask) = ask {
                    return Effect::Firewall(ask);
                }
                bad!(out, "usage: firewall [on | off | allow <port> | close <port>]")
            }
            ("bluetooth", ..) => match bluetooth_order(arg, &args[1.min(args.len())..]) {
                Ok(o) => return Effect::Bluetooth(o),
                Err(()) => bad!(out, "usage: bluetooth [on|off|scan|yes|no | pair|connect|disconnect|forget <number>]"),
            },
            ("wifi", ..) => match wifi_command(args) {
                Ok(what) => return Effect::Wifi(what),
                Err(Some(why)) => bad!(out, "wifi: {}", tr(why)),
                Err(None) => bad!(out, "usage: wifi [on|off|leave], wifi join|hidden <name> [password], wifi forget <name>"),
            },
            ("battery", None, _) => return Effect::Battery,
            ("battery", ..) => bad!(out, "usage: battery"),
            ("report", None, _) => return Effect::Report,
            ("report", ..) => bad!(out, "usage: report"),
            ("suspend", None, _) => return Effect::Suspend,
            ("suspend", ..) => bad!(out, "usage: suspend"),
            ("notify", ..) => {
                let urgent = arg == Some("-u");
                let mut words = args.iter().skip(urgent as usize);
                let title = Line::new(words.next().unwrap_or(&""), false);
                let mut text = Buf::<512>::new();
                for w in words {
                    let _ = write!(text, "{} ", w);
                }
                let text = Line::new(text.as_str(), false);
                if !title.is_empty() {
                    return Effect::Notify { title, text, urgent };
                }
                bad!(out, "usage: notify [-u] <title> [text]")
            }
            ("clear", ..) => return Effect::ClearScreen,
            ("jfetch", ..) => return Effect::Jfetch(self.jfetch(vol)),
            ("set", None, _) => [("HOME", fs::HOME), ("PATH", fs::PROGRAMS_FOLDER), ("PWD", self.cwd()), ("SHELL", "jsh")]
                .into_iter()
                .chain(self.vars.each())
                .try_for_each(|(n, v)| writeln!(out, "{}={}", n, v)),
            ("set", ..) => {
                for a in args {
                    let mut said = false;
                    let _ = self.value(a, vol, &mut |v, _| {
                        said = true;
                        let r = if low == "printenv" { writeln!(out, "{}", v) } else { writeln!(out, "{}={}", a, v) };
                        r.map_err(|_| ())
                    });
                    if !said {
                        let _ = bad!(out, "{}: no variable {}", typed, a);
                    }
                }
                Ok(())
            }
            ("unset", None, _) => bad!(out, "usage: {} NAME", typed),
            ("unset", ..) => {
                for a in args {
                    self.vars.unset(a);
                }
                Ok(())
            }
            ("whoami", ..) => writeln!(out, "{}", self.jfetch(vol).name().unwrap_or("arcane")),
            ("hostname", ..) => out.write_str("arcane\n"),
            // `date`: both; Windows' `date /t` the day, `time /t` the time.
            ("date", ..) => {
                let only = args.iter().any(|a| a.eq_ignore_ascii_case("/t"));
                return Effect::Clock { date: low != "time", time: low == "time" || !only };
            }
            ("about", ..) => out.write_str(t!("arcane 0.1 - jinxed micro-kernel, its own terminal, jsh shell, jfs disk\n")),
            ("history", ..) => {
                for i in 0..history.len() {
                    let _ = writeln!(out, "{:>4}  {}", i + 1, history.get(i).unwrap_or(""));
                }
                Ok(())
            }
            _ if typed == SETTINGS => return Effect::Settings,
            _ => match find_program(&self.cwd, typed, vol) {
                // A name alone is never a file that happens to be here: that
                // one is `./name`, as on Linux.
                Ok(mut program) if typed.contains('/') || program.path.as_str().strip_prefix(fs::PROGRAMS_FOLDER).is_some_and(|p| p.starts_with('/')) => {
                    if program.set_args(rest(0)) {
                        return Effect::Run(program);
                    }
                    bad!(out, "{}: arguments too long ({} characters at most)", typed, MAX_ARGS)
                }
                Err(RunError::NotAProgram) if typed.contains('/') => bad!(out, "{}: not a program: {}", "run", typed),
                Err(RunError::Linux(e)) if typed.contains('/') => bad!(out, "{}: {}: {}", "run", typed, e.message()),
                Err(RunError::Fs(e)) if typed.contains('/') => fail(out, "run", e, typed),
                _ => bad!(out, "unknown command: {} - type help", typed),
            },
        };
        Effect::None
    }

    /// `p` from the current folder; `\\` is taken for `/`, as Windows
    /// writes paths.
    fn path(&self, p: &str) -> Result<Path, Error> {
        let mut t = Text::new();
        let p = if p.contains('\\') {
            for c in p.chars() {
                t.write_char(if c == '\\' { '/' } else { c }).map_err(|_| Error::TooLong)?;
            }
            t.as_str()
        } else {
            p
        };
        fs::resolve(&self.cwd, p).map_err(|FsError::TooLong| Error::TooLong)
    }

    /// An empty row of names; into a pipe or a file, each has its own line.
    fn row(&self) -> Row {
        Row { used: 0, width: if self.to_pipe { 0 } else { self.width } }
    }

    fn ls<D: Disk>(&self, p: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        let path = match self.path(p) {
            Ok(path) => path,
            Err(e) => return fail(out, "ls", e, p),
        };
        if fs::is_private(path.as_str()) {
            return private(out, "ls");
        }
        let mounted = fs::mounted();
        let info = match mounted.and_then(|m| (m.info)(path.as_str())) {
            Some(r) => r,
            None => vol.info(path.as_str()),
        };
        match info {
            Err(e) => fail(out, "ls", e, p),
            Ok(info) if info.kind == Kind::File => writeln!(out, "{}", jfs::name(path.as_str())),
            Ok(_) => {
                let mut row = self.row();
                let mut show = |name: &str, folder: bool| {
                    if files::join(path.as_str(), name).is_ok_and(|p| fs::is_private(p.as_str())) {
                        return;
                    }
                    let _ = row.add(out, name, folder);
                };
                match mounted.and_then(|m| (m.list)(path.as_str(), &mut show)) {
                    Some(Err(e)) => return fail(out, "ls", e, p),
                    Some(Ok(())) => {}
                    None => {
                        let _ = vol.list(path.as_str(), |name, kind| show(name, kind == Kind::Folder));
                        if let Some(m) = mounted {
                            (m.more)(path.as_str(), &mut |name| show(name, true));
                        }
                    }
                }
                out.write_str(if row.used == 0 { t!("(empty)\n") } else { "\n" })
            }
        }
    }

    /// `ls a b ...`: the files on one line, then each folder's names.
    fn ls_many<D: Disk>(&self, args: &[&str], vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        let mut row = self.row();
        for p in args {
            match self.path(p).and_then(|path| files::info(path.as_str(), vol)) {
                _ if self.path(p).is_ok_and(|path| fs::is_private(path.as_str())) => private(out, "ls")?,
                Ok(i) if i.kind == Kind::Folder => {}
                Ok(_) => row.add(out, p, false)?,
                Err(e) => fail(out, "ls", e, p)?,
            }
        }
        let mut first = row.used == 0;
        if !first {
            out.write_str("\n")?;
        }
        for p in args {
            if !self.path(p).and_then(|path| files::info(path.as_str(), vol)).is_ok_and(|i| i.kind == Kind::Folder) {
                continue;
            }
            if !first {
                out.write_str("\n")?;
            }
            first = false;
            writeln!(out, "{}:", p)?;
            self.ls(p, vol, out)?;
        }
        Ok(())
    }

    fn cat<D: Disk>(&self, p: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        let path = match self.path(p) {
            Ok(path) => path,
            Err(e) => return fail(out, "cat", e, p),
        };
        if fs::is_private(path.as_str()) {
            return private(out, "cat");
        }
        let mut chunk = [0u8; CHUNK];
        let mut offset = 0u32;
        let mut last = b'\n';
        loop {
            if fs::pause(vol) {
                break;
            }
            let read = match fs::mounted().and_then(|m| (m.read)(path.as_str(), offset, &mut chunk)) {
                Some(r) => r,
                None => vol.read(path.as_str(), offset, &mut chunk),
            };
            let n = match read {
                Ok(n) => n,
                Err(e) => return fail(out, "cat", e, p),
            };
            if offset == 0 && chunk[..n].starts_with(b"JX\x01") {
                return bad!(out, "{}: {} is a program", "cat", p);
            }
            if offset == 0 && chunk[..n].contains(&0) {
                return bad!(out, "{}: {} is not text", "cat", p);
            }
            if n == 0 {
                break;
            }
            let full = n == chunk.len();
            let text = latin::clean(&mut chunk[..n], full);
            out.write_str(text)?;
            offset += text.len() as u32;
            last = text.as_bytes()[text.len() - 1];
        }
        if last != b'\n' {
            out.write_str("\n")?;
        }
        Ok(())
    }

    fn cd<D: Disk>(&mut self, p: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        // `cd -`: back where it was, said as Linux says it.
        if p == "-" {
            let old = self.old;
            self.cd(old.as_str(), vol, out)?;
            return writeln!(out, "{}", self.cwd());
        }
        let path = match self.path(p) {
            Ok(path) => path,
            Err(e) => return fail(out, "cd", e, p),
        };
        let info = match fs::mounted().and_then(|m| (m.info)(path.as_str())) {
            Some(r) => r,
            None => vol.info(path.as_str()),
        };
        match info {
            Ok(info) if info.kind == Kind::Folder => {
                self.old = self.cwd;
                self.cwd = path;
                Ok(())
            }
            Ok(_) => fail(out, "cd", Error::NotAFolder, p),
            Err(e) => fail(out, "cd", e, p),
        }
    }

    fn write<D: Disk>(
        &self,
        cmd: &str,
        p: &str,
        text: &str,
        vol: &mut Volume<'_, D>,
        out: &mut impl Write,
    ) -> core::fmt::Result {
        let mut line = Text::new();
        if writeln!(line, "{}", text).is_err() {
            return bad!(out, "{}: line too long", cmd);
        }
        let bytes = line.as_str().as_bytes();
        self.change(cmd, p, out, |path| {
            if cmd == "add" {
                files::append(path, bytes, vol)
            } else {
                files::write(path, bytes, vol)
            }
        })
    }

    /// Resolves `p` and applies `f` to it, reporting any error.
    fn change(
        &self,
        cmd: &str,
        p: &str,
        out: &mut impl Write,
        f: impl FnOnce(&str) -> Result<(), Error>,
    ) -> core::fmt::Result {
        let path = match self.path(p) {
            Ok(path) => path,
            Err(e) => return fail(out, cmd, e, p),
        };
        if fs::is_private(path.as_str()) || (cmd == "delete" && fs::holds_private(path.as_str())) {
            return private(out, cmd);
        }
        match f(path.as_str()) {
            Ok(()) => Ok(()),
            Err(e) => fail(out, cmd, e, p),
        }
    }

    /// `echo text` (`>` and `>>` are the line's, as for every command).
    fn echo(&self, all: &[Word<'_>], out: &mut impl Write) -> core::fmt::Result {
        for (i, w) in all.iter().enumerate() {
            write!(out, "{}{}", if i == 0 { "" } else { " " }, w.text)?;
        }
        out.write_str("\n")
    }

    /// Makes `file` empty if there is none.
    fn touch<D: Disk>(&self, p: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) {
        let _ = self.change("touch", p, out, |path| match files::info(path, vol) {
            Ok(_) => Ok(()),
            Err(Error::NotFound) => files::write(path, b"", vol),
            Err(e) => Err(e),
        });
    }

    /// `make`, `mkdir [-p]`, `md`.
    fn make<D: Disk>(&self, typed: &str, p: &str, opts: Options, vol: &mut Volume<'_, D>, out: &mut impl Write) {
        let _ = self.change(typed, p, out, |path| {
            if !opts.parents {
                return files::make_folder(path, vol);
            }
            // Each folder on the way, from the top.
            for (i, _) in path.match_indices('/').skip(1).chain(core::iter::once((path.len(), ""))) {
                let up = &path[..i];
                match files::info(up, vol) {
                    Ok(info) if info.kind == Kind::Folder => {}
                    Ok(_) => return Err(Error::NotAFolder),
                    Err(Error::NotFound) => files::make_folder(up, vol)?,
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        });
    }

    /// `delete`, `rm [-r] [-f]`, `del`, `rmdir`, `rd [/s]`.
    fn delete<D: Disk>(
        &self,
        cmd: &str,
        typed: &str,
        p: &str,
        opts: Options,
        vol: &mut Volume<'_, D>,
        out: &mut impl Write,
    ) {
        let path = match self.path(p) {
            Ok(path) => path,
            Err(e) => {
                let _ = fail(out, typed, e, p);
                return;
            }
        };
        if fs::is_private(path.as_str()) || fs::holds_private(path.as_str()) {
            let _ = private(out, typed);
            return;
        }
        let info = match files::info(path.as_str(), vol) {
            Ok(i) => i,
            Err(Error::NotFound) if opts.quiet => return,
            Err(e) => {
                let _ = fail(out, typed, e, p);
                return;
            }
        };
        let r = match info.kind {
            Kind::Folder if opts.all => {
                // Never arcane's own folders (/, /arcane, /arcane/home, ...),
                // nor where sticks are, with all they hold.
                if fs::is_arcane_folder(path.as_str()) || fs::is_mount(path.as_str()) {
                    let _ = bad!(out, "{}: won't delete {} and all it holds", typed, p);
                    return;
                }
                match files::delete_tree(&path, None, vol) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        failed(out, typed, e);
                        return;
                    }
                }
            }
            Kind::Folder if typed.eq_ignore_ascii_case("rm") => {
                let _ = bad!(out, "{}: {} is a folder (rm -r deletes it and all it holds)", typed, p);
                return;
            }
            Kind::Folder => files::delete(path.as_str(), vol),
            _ if cmd == "rmdir" => Err(Error::NotAFolder),
            _ => files::delete(path.as_str(), vol),
        };
        if let Err(e) = r {
            let _ = fail(out, typed, e, p);
        }
    }

    /// Where `from` goes for a copy or a move to `to`: into `to` if it is a
    /// folder. Errors are said, and None returned.
    fn target<D: Disk>(
        &self,
        typed: &str,
        from: &str,
        to: &str,
        vol: &mut Volume<'_, D>,
        out: &mut impl Write,
    ) -> Option<(Path, Path, jfs::Info)> {
        let (src, mut dst) = match (self.path(from), self.path(to)) {
            (Ok(s), Ok(d)) => (s, d),
            (Err(e), _) => return said(fail(out, typed, e, from)),
            (_, Err(e)) => return said(fail(out, typed, e, to)),
        };
        // `/` and `/arcane` hold the account file too.
        if fs::has_private(src.as_str()) || fs::is_private(dst.as_str()) {
            return said(private(out, typed));
        }
        if fs::is_mount(src.as_str()) {
            return said(fail(out, typed, Error::Protected, from));
        }
        let info = match files::info(src.as_str(), vol) {
            Ok(i) => i,
            Err(e) => return said(fail(out, typed, e, from)),
        };
        // Into a folder: keep the name.
        if !fs::same_path(dst.as_str(), src.as_str()) && matches!(files::info(dst.as_str(), vol), Ok(i) if i.kind == Kind::Folder) {
            match files::join(dst.as_str(), jfs::name(src.as_str())) {
                Ok(p) => dst = p,
                Err(e) => return said(fail(out, typed, e, to)),
            }
        }
        // Checked again with the name kept: a folder's file can be the
        // account file, or a folder named usb moved into /arcane.
        if fs::is_private(dst.as_str()) || fs::holds_private(dst.as_str()) {
            return said(private(out, typed));
        }
        if fs::is_mount(dst.as_str()) {
            return said(fail(out, typed, Error::Protected, to));
        }
        if info.kind == Kind::Folder && fs::is_within(dst.as_str(), src.as_str()) && !fs::same_path(dst.as_str(), src.as_str()) {
            let verb = if typed.eq_ignore_ascii_case("mv") || typed.eq_ignore_ascii_case("move") { t!("move") } else { t!("copy") };
            return said(bad!(out, "{}: can't {} a folder into itself", typed, verb));
        }
        Some((src, dst, info))
    }

    /// `copy`, `cp [-r]`, `xcopy`.
    #[allow(clippy::too_many_arguments)]
    fn copy<D: Disk>(&self, typed: &str, from: &str, to: &str, folders: bool, buf: &mut [u8], vol: &mut Volume<'_, D>, out: &mut impl Write) {
        let Some((src, dst, info)) = self.target(typed, from, to, vol, out) else { return };
        if fs::same_path(src.as_str(), dst.as_str()) {
            let _ = bad!(out, "{}: {} and {} are the same file", typed, from, to);
            return;
        }
        let r = if info.kind == Kind::Folder {
            if !folders {
                let _ = bad!(out, "{}: {} is a folder (cp -r copies it and all it holds)", typed, from);
                return;
            }
            if files::info(dst.as_str(), vol).is_ok() {
                let _ = fail(out, typed, Error::Exists, dst.as_str());
                return;
            }
            files::copy_tree(&src, &dst, buf, vol)
        } else {
            if matches!(files::info(dst.as_str(), vol), Ok(i) if i.kind == Kind::Folder) {
                let _ = fail(out, typed, Error::IsAFolder, dst.as_str());
                return;
            }
            files::copy_file(&src, &dst, buf, vol)
        };
        if let Err(e) = r {
            failed(out, typed, e);
        }
    }

    /// `move`, `mv`: a rename on one disk; between disks (jfs and a stick,
    /// or two sticks), a copy, then the original deleted.
    fn move_<D: Disk>(&self, typed: &str, from: &str, to: &str, buf: &mut [u8], vol: &mut Volume<'_, D>, out: &mut impl Write) {
        let Some((src, dst, info)) = self.target(typed, from, to, vol, out) else { return };
        if info.kind == Kind::Folder && fs::is_arcane_folder(src.as_str()) {
            let _ = bad!(out, "{}: won't move {}", typed, from);
            return;
        }
        if fs::same_disk(src.as_str(), dst.as_str()) {
            match files::rename(src.as_str(), dst.as_str(), vol) {
                Ok(()) => {}
                Err(Error::Exists) => {
                    let _ = fail(out, typed, Error::Exists, dst.as_str());
                }
                Err(e @ (Error::BadName | Error::TooLong)) => {
                    let _ = fail(out, typed, e, to);
                }
                Err(e) => {
                    let _ = fail(out, typed, e, from);
                }
            }
            return;
        }
        if files::info(dst.as_str(), vol).is_ok() {
            let _ = fail(out, typed, Error::Exists, dst.as_str());
            return;
        }
        if let Err(e) = files::move_across(&src, &dst, info.kind == Kind::Folder, buf, vol) {
            failed(out, typed, e);
        }
    }

    /// `rename`, `ren`: a new name in the same folder.
    fn rename<D: Disk>(&self, typed: &str, p: &str, name: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        if name.contains(['/', '\\']) || matches!(name, "" | "." | "..") {
            return fail(out, typed, Error::BadName, name);
        }
        let src = match self.path(p) {
            Ok(path) => path,
            Err(e) => return fail(out, typed, e, p),
        };
        let dst = match files::join(jfs::parent(src.as_str()), name) {
            Ok(path) => path,
            Err(e) => return fail(out, typed, e, name),
        };
        if fs::has_private(src.as_str()) || fs::is_private(dst.as_str()) {
            return private(out, typed);
        }
        if fs::is_arcane_folder(src.as_str()) && matches!(files::info(src.as_str(), vol), Ok(i) if i.kind == Kind::Folder) {
            return bad!(out, "{}: won't move {}", typed, p);
        }
        if fs::is_mount(src.as_str()) || fs::is_mount(dst.as_str()) {
            return fail(out, typed, Error::Protected, p);
        }
        match files::rename(src.as_str(), dst.as_str(), vol) {
            Ok(()) => Ok(()),
            Err(Error::Exists) => fail(out, typed, Error::Exists, name),
            Err(e @ (Error::BadName | Error::TooLong)) => fail(out, typed, e, name),
            Err(e) => fail(out, typed, e, p),
        }
    }

    /// The account's name and the disk, for jfetch. The account file is
    /// read here, never shown: only the name leaves this function.
    fn jfetch<D: Disk>(&self, vol: &mut Volume<'_, D>) -> jfetch::Local {
        let mut file = [0u8; account::FILE_MAX + 1];
        let account = vol.read(account::PATH, 0, &mut file).ok().and_then(|n| account::parse(&file[..n]).ok());
        let u = vol.usage();
        let sector = jfs::SECTOR as u64;
        let name = account.as_ref().map(|a| a.name());
        jfetch::Local::new(name, u.used as u64 * sector, u.sectors as u64 * sector, self.memory_only)
    }

    fn disk<D: Disk>(&self, vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        let u = vol.usage();
        sayln!(
            out,
            "disk: {} KiB, {} KiB used, {} file{|s}, {} folder{|s}",
            u.sectors / 2,
            u.used.div_ceil(2),
            u.files,
            u.folders
        )?;
        if self.memory_only {
            out.write_str(t!("files are kept in memory only\n"))?;
        }
        Ok(())
    }
}

/// Finds the program `p` from folder `cwd`: a plain name is first one of
/// /arcane/system/programs, so nothing put in the user's folders passes for a
/// program of arcane; then the path as given. Each as it is, then with `.jx`
/// added. Its header is checked.
pub fn find_program<D: Disk>(cwd: &Path, p: &str, vol: &mut Volume<'_, D>) -> Result<Program, RunError> {
    {
        let mut first_error = None;
        for k in 0..4 {
            let mut t = Text::new();
            let built = match k {
                0 if !p.contains('/') => write!(t, "{}/{}", fs::PROGRAMS_FOLDER, p),
                1 if !p.contains('/') => write!(t, "{}/{}.jx", fs::PROGRAMS_FOLDER, p),
                2 => t.write_str(p),
                3 => write!(t, "{}.jx", p),
                _ => continue,
            };
            if built.is_err() {
                continue;
            }
            let path = fs::resolve(cwd, t.as_str()).map_err(|FsError::TooLong| RunError::Fs(Error::TooLong))?;
            // Never what jfs may hold under /arcane/usb: the loader reads
            // through the sticks there.
            if fs::is_media(path.as_str()) {
                continue;
            }
            match vol.info(path.as_str()) {
                Ok(info) if info.kind == Kind::Folder => return Err(RunError::Fs(Error::IsAFolder)),
                Ok(info) => {
                    let mut head = [0u8; 4096];
                    let n = vol.read(path.as_str(), 0, &mut head).map_err(RunError::Fs)?;
                    let program = |header, linux| Program { path, header, linux, args: [0; MAX_ARGS], args_len: 0 };
                    if crate::linux::elf::is_elf(&head[..n]) {
                        let none = jx::Header { entry: 0, image_size: 0, zero_size: 0, stack_size: 0, code_size: 0 };
                        let img = crate::linux::elf::parse(&head[..n], info.size as u64).map_err(RunError::Linux)?;
                        if let Some((off, len)) = img.interp {
                            // Its loader (ld.so) must be there.
                            let mut name = [0u8; crate::linux::elf::INTERP_MAX as usize];
                            let name = &mut name[..len as usize];
                            let found = vol.read(path.as_str(), off as u32, name).ok() == Some(name.len())
                                && name.iter().position(|&b| b == 0).is_some_and(|end| {
                                    matches!(crate::linux::abi::path(cwd, &name[..end]),
                                        Ok(crate::linux::abi::Target::Arcane(p)) if vol.info(p.as_str()).is_ok_and(|i| i.kind != Kind::Folder))
                                });
                            if !found {
                                return Err(RunError::Linux(crate::linux::elf::ElfError::Dynamic));
                            }
                        }
                        return Ok(program(none, Some(img)));
                    }
                    let head = &head[..n.min(jx::HEADER_SIZE)];
                    return match jx::parse_header(head, info.size as usize) {
                        Ok(header) => Ok(program(header, None)),
                        Err(_) => Err(RunError::NotAProgram),
                    };
                }
                Err(e @ (Error::NotFound | Error::NotAFolder)) => {
                    first_error.get_or_insert(e);
                }
                Err(e) => return Err(RunError::Fs(e)),
            }
        }
        Err(RunError::Fs(first_error.unwrap_or(Error::NotFound)))
    }
}

impl Shell {

    /// Tab: completes the word before the cursor (a command, or a path).
    pub fn complete<D: Disk>(&self, before_cursor: &str, vol: &Volume<'_, D>, out: &mut [u8]) -> Completion {
        let mut found = [("", false); MAX_MATCHES];
        let Some((prefix, n)) = self.candidates(before_cursor, vol, &mut found) else {
            return Completion::None;
        };
        let mut names = [""; MAX_MATCHES];
        for (slot, (name, _)) in names.iter_mut().zip(found[..n].iter()) {
            *slot = name;
        }
        let result = complete(prefix, &names[..n], out);
        if let Completion::Unique(len) = result {
            // A folder completes with '/' so the next name can follow.
            let rest = core::str::from_utf8(&out[..len - 1]).unwrap_or("");
            let is_folder = found[..n]
                .iter()
                .any(|(name, folder)| *folder && name.starts_with(prefix) && &name[prefix.len()..] == rest);
            if is_folder {
                out[len - 1] = b'/';
            }
        }
        result
    }

    /// Second Tab: writes every match for the word before the cursor, then a newline.
    pub fn list_matches<D: Disk>(&self, before_cursor: &str, vol: &Volume<'_, D>, out: &mut impl Write) {
        let mut found = [("", false); MAX_MATCHES];
        let Some((prefix, n)) = self.candidates(before_cursor, vol, &mut found) else {
            return;
        };
        let mut row = self.row();
        for (name, folder) in found[..n].iter().filter(|(c, _)| c.starts_with(prefix)) {
            let _ = row.add(out, name, *folder);
        }
        let _ = out.write_str("\n");
    }

    /// The word being completed, and its candidates (name, is a folder).
    fn candidates<'a, 'v, D: Disk>(
        &self,
        before_cursor: &'a str,
        vol: &'v Volume<'_, D>,
        found: &mut [(&'v str, bool); MAX_MATCHES],
    ) -> Option<(&'a str, usize)> {
        let word_start = before_cursor.rfind(' ').map_or(0, |i| i + 1);
        let word = &before_cursor[word_start..];
        // A command after nothing, or after `|`, `&&`, `||`, `;` or `&`.
        let first = before_cursor[..word_start].trim_end();
        if !word.contains('/') && (first.is_empty() || first.ends_with(['|', '&', ';'])) {
            let names = COMMANDS.iter().copied().chain(OTHER_NAMES.iter().map(|(n, _)| *n));
            let mut n = 0;
            for c in names.filter(|c| c.starts_with(word)) {
                if n < MAX_MATCHES {
                    found[n] = (c, false);
                    n += 1;
                }
            }
            let mut programs = [("", Kind::File); MAX_MATCHES];
            let m = vol.names(fs::PROGRAMS_FOLDER, &mut programs).unwrap_or(0);
            for name in programs[..m].iter().filter_map(|(p, _)| p.strip_suffix(".jx")).chain([SETTINGS]) {
                if n < MAX_MATCHES && name.starts_with(word) && !found[..n].iter().any(|(f, _)| *f == name) {
                    found[n] = (name, false);
                    n += 1;
                }
            }
            return Some((word, n));
        }
        let (dir, prefix) = match word.rfind('/') {
            Some(i) => (&word[..=i], &word[i + 1..]),
            None => (".", word),
        };
        let folder = fs::resolve(&self.cwd, dir).ok()?;
        let mut names = [("", Kind::File); MAX_MATCHES];
        let mut n = vol.names(folder.as_str(), &mut names).ok()?;
        for (slot, (name, kind)) in found.iter_mut().zip(names[..n].iter()) {
            *slot = (name, *kind == Kind::Folder);
        }
        // "run <name>" also completes the programs in /arcane/system/programs,
        // "start <name>" and "stop <name>" the services.
        let extra = match before_cursor[..word_start].rsplit(['|', '&', ';']).next().unwrap_or("").trim() {
            "run" | "go" => Some((fs::PROGRAMS_FOLDER, ".jx")),
            "start" | "stop" => Some((fs::SERVICES_FOLDER, ".txt")),
            _ => None,
        };
        if let (Some((folder, suffix)), ".") = (extra, dir) {
            if suffix == ".txt" {
                n = 0; // a service is never a file here
            }
            let mut programs = [("", Kind::File); MAX_MATCHES];
            let m = vol.names(folder, &mut programs).unwrap_or(0);
            for (p, _) in programs[..m].iter() {
                let Some(name) = p.strip_suffix(suffix) else { continue };
                if n < MAX_MATCHES && !found[..n].iter().any(|(f, _)| *f == name) {
                    found[n] = (name, false);
                    n += 1;
                }
            }
            if suffix == ".jx" && n < MAX_MATCHES {
                found[n] = (SETTINGS, false);
                n += 1;
            }
        }
        Some((prefix, n))
    }
}

pub enum RunError {
    Fs(Error),
    NotAProgram,
    Linux(crate::linux::elf::ElfError),
}

fn fail(out: &mut (impl Write + ?Sized), cmd: &str, e: Error, path: &str) -> core::fmt::Result {
    let what = match e {
        Error::NotFound => t!("not found"),
        Error::NotAFolder => t!("not a folder"),
        Error::IsAFolder => return bad!(out, "{}: {} is a folder", cmd, path),
        Error::Exists => t!("already exists"),
        Error::BadName => t!("bad name"),
        Error::TooLong => t!("path too long"),
        Error::NotEmpty => t!("folder not empty"),
        Error::Protected => return bad!(out, "{}: can't change {}", cmd, path),
        Error::DiskFull => return bad!(out, "{}: disk full", cmd),
        Error::TableFull => return bad!(out, "{}: too many files", cmd),
        Error::IntoItself => return bad!(out, "{}: can't move a folder into itself", cmd),
        Error::Io | Error::NotJfs | Error::BadTable | Error::OldRoot => return bad!(out, "{}: disk error", cmd),
    };
    bad!(out, "{}: {}: {}", cmd, what, path)
}

/// Says what went wrong; after Ctrl+C the end of the line does.
fn failed(out: &mut (impl Write + ?Sized), cmd: &str, f: files::Failed) {
    let _ = match f {
        files::Failed::At(e, path) => fail(out, cmd, e, path.as_str()),
        files::Failed::Changed(path) => bad!(out, "{}: {} was changed meanwhile: it is still there", cmd, path.as_str()),
        files::Failed::Stopped => Ok(()),
    };
}

mod files;
mod line;
pub mod text;
mod tools;
mod vars;

pub use line::ERR;

/// None, once what went wrong was said.
fn said<T>(_: core::fmt::Result) -> Option<T> {
    None
}

#[cfg(test)]
mod tests;
