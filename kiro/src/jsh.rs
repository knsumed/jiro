//! jsh — the jiro shell. Plain-word commands over the jiro file system (jfs).
//! Output goes to any `core::fmt::Write`; the screen side lives in jyu.

use core::fmt::Write;

use jfs::{Disk, Error, Kind, Volume};

use crate::account;
use crate::fs::{self, FsError, Path};
use crate::jfetch;
use crate::jyu::complete::{complete, Completion};
use crate::jyu::history::History;
use crate::services::Name;

pub const COMMANDS: [&str; 27] = [
    "help", "ls", "cat", "cd", "where", "run", "go", "tasks", "stop", "services", "start", "write", "add", "make",
    "delete", "move", "copy", "rename", "echo", "touch", "disk", "volume", "net", "clear", "about", "jfetch", "history",
];

/// The names Linux and Windows give jsh's commands, and the command each
/// is: typed, they do what they do there.
pub const OTHER_NAMES: [(&str, &str); 25] = [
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
const WINDOWS: [&str; 13] = ["dir", "type", "copy", "xcopy", "del", "erase", "md", "rd", "ren", "move", "tasklist", "taskkill", "chdir"];

/// Most words read from a line.
const MAX_WORDS: usize = 32;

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

/// Longest argument text given to a program.
pub const MAX_ARGS: usize = 80;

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

/// What the screen side must do after a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    ClearScreen,
    /// Run a program and wait for it to end.
    Run(Program),
    /// Start a program and come back to the prompt at once.
    Go(Program),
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
    /// Show jfetch: what jsh found, and what kiro knows.
    Jfetch(jfetch::Local),
}

pub struct Shell {
    cwd: Path,
    memory_only: bool,
}

const HELP: &str = "commands:
  help                 this list
  ls [path]            names in a folder (folders end with /)
  cat <file>           show a file
  cd [path]            change folder (no path: /jiro/home)
  where                show the current folder
  run <program>        run a program and wait for it (Ctrl+C stops it)
  go <program>         start a program and keep typing while it runs
  tasks                programs running now
  stop <task|service>  stop a program (its number in tasks) or a service
  services             services and what they are doing
  start <service>      start a service (files in /jiro/system/services)
  write <file> <text>  make the file hold this line
  add <file> <text>    add a line at the end of the file
  make <folder>        make a folder
  delete <path>        delete a file or an empty folder
  move <from> <to>     move or rename (into <to> if it is a folder; between
                       a stick and the disk, copied, then deleted)
  copy <from> <to>     copy a file, or a folder and all it holds
  rename <path> <name> give a new name, in the same folder
  echo <text>          show text; echo <text> > <file> writes it (>> adds)
  touch <file>         make an empty file, if there is none
  disk                 disk size and use
  volume [0-100]       show or set the sound volume
  net                  the network card and addresses (run ping, run get)
  clear                clear the screen
  about                about jiro
  jfetch               this jiro at a glance (also neofetch, fastfetch)
  history              commands typed so far
Linux and Windows names work too, with their options:
  pwd cp mv rm mkdir rmdir ps kill df uname    (cp -r, rm -r, rm -f, mkdir -p)
  dir type copy xcopy del erase md rd ren cls tasklist taskkill ver  (rd /s)
\"quotes\" keep spaces in a name; \\ works as / in paths
";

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

fn private(out: &mut impl Write, cmd: &str) -> core::fmt::Result {
    writeln!(out, "{}: the account file is private", cmd)
}

impl Default for Shell {
    fn default() -> Self {
        Shell::new()
    }
}

impl Shell {
    /// A shell in `/jiro/home`.
    pub fn new() -> Shell {
        Shell { cwd: Path::from_str(fs::HOME).unwrap_or(Path::root()), memory_only: false }
    }

    /// Tells `disk` that files are lost at power off.
    pub fn set_memory_only(&mut self, yes: bool) {
        self.memory_only = yes;
    }

    pub fn cwd(&self) -> &str {
        self.cwd.as_str()
    }

    /// Runs one command line.
    pub fn run<D: Disk>(
        &mut self,
        line: &str,
        history: &History,
        vol: &mut Volume<'_, D>,
        out: &mut impl Write,
    ) -> Effect {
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
        // Lines whose text is taken as typed: only the words before it
        // count.
        let raw = matches!(cmd, "write" | "add" | "run" | "go");
        if over && !raw {
            let _ = writeln!(out, "{}: too many words", typed);
            return Effect::None;
        }
        if all[..if raw { n.min(2) } else { n }].iter().any(|w| w.glued) {
            let _ = writeln!(out, "{}: quotes go around a whole name", typed);
            return Effect::None;
        }
        // Options, for the commands that take them; the rest are arguments.
        let takes = matches!(cmd, "ls" | "copy" | "move" | "delete" | "rmdir" | "make");
        let mut opts = Options::default();
        let mut args = [""; MAX_WORDS];
        let mut ends = [0usize; MAX_WORDS];
        let mut k = 0;
        for w in &all[1..n] {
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
            ("help", ..) => out.write_str(HELP),
            ("ls", ..) => self.ls(arg.unwrap_or("."), vol, out),
            ("cat", None, _) => out.write_str("usage: cat <file>\n"),
            ("cat", Some(p), _) => self.cat(p, vol, out),
            ("cd", ..) => self.cd(arg.unwrap_or(fs::HOME), vol, out),
            ("where", ..) => writeln!(out, "{}", self.cwd()),
            ("run" | "go", None, _) => writeln!(out, "usage: {} <program>", cmd),
            ("run" | "go", Some(p), _) => match find_program(&self.cwd, p, vol) {
                Ok(mut program) => {
                    let args = rest(1);
                    let n = args.len().min(MAX_ARGS);
                    program.set_args(&args[..args.floor_char_boundary(n)]);
                    return if cmd == "run" { Effect::Run(program) } else { Effect::Go(program) };
                }
                Err(RunError::Fs(e)) => fail(out, cmd, e, p),
                Err(RunError::NotAProgram) => writeln!(out, "{}: not a program: {}", cmd, p),
                Err(RunError::Linux(e)) => writeln!(out, "{}: {}: {}", cmd, p, e.message()),
            },
            ("tasks", ..) => return Effect::Tasks,
            ("stop", None, _) => out.write_str("usage: stop <task|service>\n"),
            // taskkill /pid 3, kill -9 3: the number.
            ("stop", Some(_), _) if args.iter().any(|a| a.parse::<u32>().is_ok()) => {
                return Effect::Stop(args.iter().find_map(|a| a.parse::<u32>().ok()).unwrap_or(0))
            }
            ("stop", Some(n), _) => match (n.parse::<u32>(), Name::new(n)) {
                (Ok(id), _) => return Effect::Stop(id),
                (_, Some(name)) => return Effect::StopService(name),
                _ => writeln!(out, "stop: no such task or service: {}", n),
            },
            ("services", ..) => return Effect::Services,
            ("start", None, _) => out.write_str("usage: start <service>\n"),
            ("start", Some(n), _) => match Name::new(n) {
                Some(name) => return Effect::Start(name),
                None => writeln!(out, "start: no such service: {}", n),
            },
            ("write" | "add", Some(p), Some(_)) => self.write(cmd, p, rest(1), vol, out),
            ("write", ..) => out.write_str("usage: write <file> <text>\n"),
            ("add", ..) => out.write_str("usage: add <file> <text>\n"),
            ("make", None, _) => writeln!(out, "usage: {} <folder>", typed),
            ("make", ..) => {
                for p in args {
                    self.make(typed, p, opts, vol, out);
                }
                Ok(())
            }
            ("delete" | "rmdir", None, _) => writeln!(out, "usage: {} <path>", typed),
            ("delete" | "rmdir", ..) => {
                for p in args {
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
                        if cmd == "move" {
                            self.move_(typed, f, to, vol, out);
                        } else {
                            self.copy(typed, f, to, opts.all || low != "cp", vol, out);
                        }
                    }
                    Ok(())
                }
            }
            ("move" | "copy", ..) => writeln!(out, "usage: {} <from> <to>", typed),
            ("rename", Some(p), Some(name)) => self.rename(typed, p, name, vol, out),
            ("rename", ..) => writeln!(out, "usage: {} <path> <new name>", typed),
            ("echo", ..) => self.echo(&all[1..n], vol, out),
            ("touch", None, _) => out.write_str("usage: touch <file>\n"),
            ("touch", ..) => {
                for p in args {
                    self.touch(p, vol, out);
                }
                Ok(())
            }
            ("disk", ..) => self.disk(vol, out),
            ("volume", None, _) => return Effect::Volume(None),
            ("volume", Some(v), None) => match v.parse::<u8>() {
                Ok(v) if v <= 100 => return Effect::Volume(Some(v)),
                _ => out.write_str("usage: volume [0-100]\n"),
            },
            ("volume", ..) => out.write_str("usage: volume [0-100]\n"),
            ("net", None, _) => return Effect::Net,
            ("net", ..) => out.write_str("usage: net\n"),
            ("clear", ..) => return Effect::ClearScreen,
            ("jfetch", ..) => return Effect::Jfetch(self.jfetch(vol)),
            ("about", ..) => out.write_str("jiro 0.1 - kiro micro-kernel, jyu terminal, jsh shell, jfs disk\n"),
            ("history", ..) => {
                for i in 0..history.len() {
                    let _ = writeln!(out, "{:>4}  {}", i + 1, history.get(i).unwrap_or(""));
                }
                Ok(())
            }
            _ => writeln!(out, "unknown command: {} - type help", typed),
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

    fn ls<D: Disk>(&self, p: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        let path = match self.path(p) {
            Ok(path) => path,
            Err(e) => return fail(out, "ls", e, p),
        };
        let mounted = fs::mounted();
        let info = match mounted.and_then(|m| (m.info)(path.as_str())) {
            Some(r) => r,
            None => vol.info(path.as_str()),
        };
        match info {
            Err(e) => fail(out, "ls", e, p),
            Ok(info) if info.kind == Kind::File => writeln!(out, "{}", jfs::name(path.as_str())),
            Ok(_) => {
                let mut first = true;
                let mut show = |name: &str, folder: bool| {
                    let sep = if first { "" } else { "  " };
                    let _ = write!(out, "{}{}{}", sep, name, if folder { "/" } else { "" });
                    first = false;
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
                out.write_str(if first { "(empty)\n" } else { "\n" })
            }
        }
    }

    fn cat<D: Disk>(&self, p: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        let path = match self.path(p) {
            Ok(path) => path,
            Err(e) => return fail(out, "cat", e, p),
        };
        if fs::is_private(path.as_str()) {
            return private(out, "cat");
        }
        let mut chunk = [0u8; 512];
        let mut offset = 0u32;
        let mut last = b'\n';
        loop {
            let read = match fs::mounted().and_then(|m| (m.read)(path.as_str(), offset, &mut chunk)) {
                Some(r) => r,
                None => vol.read(path.as_str(), offset, &mut chunk),
            };
            let n = match read {
                Ok(n) => n,
                Err(e) => return fail(out, "cat", e, p),
            };
            if offset == 0 && chunk[..n].starts_with(b"JX\x01") {
                return writeln!(out, "cat: {} is a program", p);
            }
            if offset == 0 && chunk[..n].contains(&0) {
                return writeln!(out, "cat: {} is not text", p);
            }
            if n == 0 {
                break;
            }
            for b in chunk[..n].iter_mut() {
                if !(*b == b'\n' || *b == b'\t' || (0x20..0x7F).contains(b)) {
                    *b = b'?';
                }
            }
            out.write_str(core::str::from_utf8(&chunk[..n]).unwrap_or(""))?;
            last = chunk[n - 1];
            offset += n as u32;
        }
        if last != b'\n' {
            out.write_str("\n")?;
        }
        Ok(())
    }

    fn cd<D: Disk>(&mut self, p: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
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
            return writeln!(out, "{}: line too long", cmd);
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

    /// `echo text`, `echo text > file`, `echo text >> file`.
    fn echo<D: Disk>(&self, all: &[Word<'_>], vol: &mut Volume<'_, D>, out: &mut impl Write) -> core::fmt::Result {
        let mut line = Text::new();
        let mut target = None;
        let mut i = 0;
        while i < all.len() {
            let w = all[i];
            if !w.quoted && w.text.starts_with('>') {
                let add = w.text.starts_with(">>");
                let rest = &w.text[if add { 2 } else { 1 }..];
                let file = if rest.is_empty() { all.get(i + 1).map(|w| w.text) } else { Some(rest) };
                target = Some((file, add));
                break;
            }
            let sep = if i == 0 { "" } else { " " };
            if write!(line, "{}{}", sep, w.text).is_err() {
                return out.write_str("echo: line too long\n");
            }
            i += 1;
        }
        match target {
            None => writeln!(out, "{}", line.as_str()),
            Some((None, _)) => out.write_str("usage: echo <text> > <file>\n"),
            Some((Some(file), add)) => self.write(if add { "add" } else { "write" }, file, line.as_str(), vol, out),
        }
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
                // Never jiro's own folders (/, /jiro, /jiro/home, ...),
                // nor where sticks are, with all they hold.
                if fs::is_jiro_folder(path.as_str()) || fs::is_mount(path.as_str()) {
                    let _ = writeln!(out, "{}: won't delete {} and all it holds", typed, p);
                    return;
                }
                match files::delete_tree(&path, vol) {
                    Ok(()) => Ok(()),
                    Err((e, at)) => {
                let _ = fail(out, typed, e, at.as_str());
                return;
            }
                }
            }
            Kind::Folder if typed.eq_ignore_ascii_case("rm") => {
                let _ = writeln!(out, "{}: {} is a folder (rm -r deletes it and all it holds)", typed, p);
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
        // `/` and `/jiro` hold the account file too.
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
        // account file, or a folder named usb moved into /jiro.
        if fs::is_private(dst.as_str()) || fs::holds_private(dst.as_str()) {
            return said(private(out, typed));
        }
        if fs::is_mount(dst.as_str()) {
            return said(fail(out, typed, Error::Protected, to));
        }
        if info.kind == Kind::Folder && fs::is_within(dst.as_str(), src.as_str()) && !fs::same_path(dst.as_str(), src.as_str()) {
            let verb = if typed.eq_ignore_ascii_case("mv") || typed.eq_ignore_ascii_case("move") { "move" } else { "copy" };
            return said(writeln!(out, "{}: can't {} a folder into itself", typed, verb));
        }
        Some((src, dst, info))
    }

    /// `copy`, `cp [-r]`, `xcopy`.
    fn copy<D: Disk>(&self, typed: &str, from: &str, to: &str, folders: bool, vol: &mut Volume<'_, D>, out: &mut impl Write) {
        let Some((src, dst, info)) = self.target(typed, from, to, vol, out) else { return };
        if fs::same_path(src.as_str(), dst.as_str()) {
            let _ = writeln!(out, "{}: {} and {} are the same file", typed, from, to);
            return;
        }
        let r = if info.kind == Kind::Folder {
            if !folders {
                let _ = writeln!(out, "{}: {} is a folder (cp -r copies it and all it holds)", typed, from);
                return;
            }
            if files::info(dst.as_str(), vol).is_ok() {
                let _ = fail(out, typed, Error::Exists, dst.as_str());
                return;
            }
            files::copy_tree(&src, &dst, vol)
        } else {
            if matches!(files::info(dst.as_str(), vol), Ok(i) if i.kind == Kind::Folder) {
                let _ = fail(out, typed, Error::IsAFolder, dst.as_str());
                return;
            }
            files::copy_file(&src, &dst, vol)
        };
        if let Err((e, at)) = r {
            let _ = fail(out, typed, e, at.as_str());
        }
    }

    /// `move`, `mv`: a rename on one disk; between disks (jfs and a stick,
    /// or two sticks), a copy, then the original deleted.
    fn move_<D: Disk>(&self, typed: &str, from: &str, to: &str, vol: &mut Volume<'_, D>, out: &mut impl Write) {
        let Some((src, dst, info)) = self.target(typed, from, to, vol, out) else { return };
        if info.kind == Kind::Folder && fs::is_jiro_folder(src.as_str()) {
            let _ = writeln!(out, "{}: won't move {}", typed, from);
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
        let copied = if info.kind == Kind::Folder { files::copy_tree(&src, &dst, vol) } else { files::copy_file(&src, &dst, vol) };
        let r = match copied {
            Err(e) => Err(e),
            Ok(()) if info.kind == Kind::Folder => files::delete_tree(&src, vol),
            Ok(()) => files::delete(src.as_str(), vol).map_err(|e| (e, src)),
        };
        if let Err((e, at)) = r {
            let _ = fail(out, typed, e, at.as_str());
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
        if fs::is_jiro_folder(src.as_str()) && matches!(files::info(src.as_str(), vol), Ok(i) if i.kind == Kind::Folder) {
            return writeln!(out, "{}: won't move {}", typed, p);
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
        writeln!(
            out,
            "disk: {} KiB, {} KiB used, {} files, {} folders",
            u.sectors / 2,
            u.used.div_ceil(2),
            u.files,
            u.folders
        )?;
        if self.memory_only {
            out.write_str("files are kept in memory only\n")?;
        }
        Ok(())
    }
}

/// Finds the program `p` from folder `cwd`: the path as given, with `.jx`
/// added, then the same in /jiro/system/programs. Its header is checked.
pub fn find_program<D: Disk>(cwd: &Path, p: &str, vol: &mut Volume<'_, D>) -> Result<Program, RunError> {
    {
        let mut first_error = None;
        for k in 0..4 {
            let mut t = Text::new();
            let built = match k {
                0 => t.write_str(p),
                1 => write!(t, "{}.jx", p),
                2 if !p.contains('/') => write!(t, "{}/{}", fs::PROGRAMS_FOLDER, p),
                3 if !p.contains('/') => write!(t, "{}/{}.jx", fs::PROGRAMS_FOLDER, p),
                _ => continue,
            };
            if built.is_err() {
                continue;
            }
            let path = fs::resolve(cwd, t.as_str()).map_err(|FsError::TooLong| RunError::Fs(Error::TooLong))?;
            // Never what jfs may hold under /jiro/usb: the loader reads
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
                        let none = jx::Header { entry: 0, image_size: 0, zero_size: 0, stack_size: 0 };
                        let img = crate::linux::elf::parse(&head[..n], info.size as u64).map_err(RunError::Linux)?;
                        if let Some((off, len)) = img.interp {
                            // Its loader (ld.so) must be there.
                            let mut name = [0u8; crate::linux::elf::INTERP_MAX as usize];
                            let name = &mut name[..len as usize];
                            let found = vol.read(path.as_str(), off as u32, name).ok() == Some(name.len())
                                && name.iter().position(|&b| b == 0).is_some_and(|end| {
                                    matches!(crate::linux::abi::path(cwd, &name[..end]),
                                        Ok(crate::linux::abi::Target::Jiro(p)) if vol.info(p.as_str()).is_ok_and(|i| i.kind != Kind::Folder))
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
        let mut first = true;
        for (name, folder) in found[..n].iter().filter(|(c, _)| c.starts_with(prefix)) {
            let _ = write!(out, "{}{}{}", if first { "" } else { "  " }, name, if *folder { "/" } else { "" });
            first = false;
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
        if before_cursor[..word_start].trim().is_empty() {
            let names = COMMANDS.iter().copied().chain(OTHER_NAMES.iter().map(|(n, _)| *n));
            let mut n = 0;
            for c in names.filter(|c| c.starts_with(word)) {
                if n < MAX_MATCHES {
                    found[n] = (c, false);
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
        // "run <name>" also completes the programs in /jiro/system/programs,
        // "start <name>" and "stop <name>" the services.
        let extra = match before_cursor[..word_start].trim() {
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
        }
        Some((prefix, n))
    }
}

pub enum RunError {
    Fs(Error),
    NotAProgram,
    Linux(crate::linux::elf::ElfError),
}

fn fail(out: &mut impl Write, cmd: &str, e: Error, path: &str) -> core::fmt::Result {
    let what = match e {
        Error::NotFound => "not found",
        Error::NotAFolder => "not a folder",
        Error::IsAFolder => return writeln!(out, "{}: {} is a folder", cmd, path),
        Error::Exists => "already exists",
        Error::BadName => "bad name",
        Error::TooLong => "path too long",
        Error::NotEmpty => "folder not empty",
        Error::Protected => return writeln!(out, "{}: can't change {}", cmd, path),
        Error::DiskFull => return writeln!(out, "{}: disk full", cmd),
        Error::TableFull => return writeln!(out, "{}: too many files", cmd),
        Error::IntoItself => return writeln!(out, "{}: can't move a folder into itself", cmd),
        Error::Io | Error::NotJfs | Error::BadTable => return writeln!(out, "{}: disk error", cmd),
    };
    writeln!(out, "{}: {}: {}", cmd, what, path)
}

mod files;

/// None, once what went wrong was said.
fn said<T>(_: core::fmt::Result) -> Option<T> {
    None
}

#[cfg(test)]
mod tests;
