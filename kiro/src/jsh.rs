//! jsh — the jiro shell. Plain-word commands over the jiro file tree.
//! Output goes to any `core::fmt::Write`; the screen side lives in jyu.

use core::fmt::Write;

use crate::fs::{self, FsError, Kind, Path};
use crate::jyu::complete::{complete, Completion};
use crate::jyu::history::History;

pub const COMMANDS: [&str; 9] = ["help", "ls", "cat", "cd", "where", "run", "clear", "about", "history"];

/// What the screen side must do after a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    ClearScreen,
}

pub struct Shell {
    cwd: Path,
}

const HELP: &str = "commands:
  help            this list
  ls [path]       names in a folder (folders end with /)
  cat <file>      show a file
  cd [path]       change folder (no path: /jiro/home)
  where           show the current folder
  run <program>   run a program (arrives in M4)
  clear           clear the screen
  about           about jiro
  history         commands typed so far
";

/// Most names offered by one completion.
const MAX_MATCHES: usize = 32;

impl Shell {
    /// A shell in `/jiro/home`.
    pub fn new() -> Shell {
        Shell { cwd: Path::from_str(fs::HOME).unwrap_or(Path::root()) }
    }

    pub fn cwd(&self) -> &str {
        self.cwd.as_str()
    }

    /// Runs one command line.
    pub fn run(&mut self, line: &str, history: &History, out: &mut impl Write) -> Effect {
        let mut words = line.split_whitespace();
        let Some(cmd) = words.next() else { return Effect::None };
        let arg = words.next();
        let _ = match cmd {
            "help" => out.write_str(HELP),
            "ls" => self.ls(arg.unwrap_or("."), out),
            "cat" => match arg {
                None => out.write_str("usage: cat <file>\n"),
                Some(p) => self.cat(p, out),
            },
            "cd" => self.cd(arg.unwrap_or(fs::HOME), out),
            "where" => writeln!(out, "{}", self.cwd()),
            "run" => match arg {
                None => out.write_str("usage: run <program>\n"),
                Some(p) => match fs::resolve(&self.cwd, p) {
                    Ok(_) => out.write_str("run: programs arrive in M4\n"),
                    Err(e) => error(out, "run", e, p),
                },
            },
            "clear" => return Effect::ClearScreen,
            "about" => out.write_str("jiro 0.1 - kiro micro-kernel, jyu terminal, jsh shell\n"),
            "history" => {
                for i in 0..history.len() {
                    let _ = writeln!(out, "{:>4}  {}", i + 1, history.get(i).unwrap_or(""));
                }
                Ok(())
            }
            other => writeln!(out, "unknown command: {} - type help", other),
        };
        Effect::None
    }

    fn ls(&self, path: &str, out: &mut impl Write) -> core::fmt::Result {
        let (_, entry) = match fs::resolve(&self.cwd, path) {
            Ok(r) => r,
            Err(e) => return error(out, "ls", e, path),
        };
        match entry.kind {
            Kind::File(_) => writeln!(out, "{}", entry.name),
            Kind::Folder(children) if children.is_empty() => out.write_str("(empty)\n"),
            Kind::Folder(children) => {
                for (i, c) in children.iter().enumerate() {
                    let sep = if i == 0 { "" } else { "  " };
                    write!(out, "{}{}{}", sep, c.name, if c.is_folder() { "/" } else { "" })?;
                }
                out.write_str("\n")
            }
        }
    }

    fn cat(&self, path: &str, out: &mut impl Write) -> core::fmt::Result {
        match fs::resolve(&self.cwd, path) {
            Ok((_, entry)) => match entry.kind {
                Kind::File(text) => {
                    out.write_str(text)?;
                    if !text.ends_with('\n') {
                        out.write_str("\n")?;
                    }
                    Ok(())
                }
                Kind::Folder(_) => writeln!(out, "cat: {} is a folder", path),
            },
            Err(e) => error(out, "cat", e, path),
        }
    }

    fn cd(&mut self, path: &str, out: &mut impl Write) -> core::fmt::Result {
        match fs::resolve(&self.cwd, path) {
            Ok((p, entry)) if entry.is_folder() => {
                self.cwd = p;
                Ok(())
            }
            Ok(_) => error(out, "cd", FsError::NotAFolder, path),
            Err(e) => error(out, "cd", e, path),
        }
    }

    /// Tab: completes the word before the cursor (a command, or a path).
    pub fn complete(&self, before_cursor: &str, out: &mut [u8]) -> Completion {
        let mut names: [&str; MAX_MATCHES] = [""; MAX_MATCHES];
        let Some((prefix, n, folder_of)) = self.candidates(before_cursor, &mut names) else {
            return Completion::None;
        };
        let result = complete(prefix, &names[..n], out);
        if let Completion::Unique(len) = result {
            // A folder completes with '/' so the next name can follow.
            let rest = core::str::from_utf8(&out[..len - 1]).unwrap_or("");
            // The completed name is `prefix` followed by `rest`.
            let is_folder = folder_of.map_or(false, |dir| {
                dir.children().iter().any(|e| {
                    e.is_folder() && e.name.starts_with(prefix) && &e.name[prefix.len()..] == rest
                })
            });
            if is_folder {
                out[len - 1] = b'/';
            }
        }
        result
    }

    /// Second Tab: writes every match for the word before the cursor, then a newline.
    pub fn list_matches(&self, before_cursor: &str, out: &mut impl Write) {
        let mut names: [&str; MAX_MATCHES] = [""; MAX_MATCHES];
        let Some((prefix, n, folder_of)) = self.candidates(before_cursor, &mut names) else {
            return;
        };
        let mut first = true;
        for name in names[..n].iter().filter(|c| c.starts_with(prefix)) {
            let slash = folder_of
                .map_or(false, |d| d.children().iter().any(|e| e.name == *name && e.is_folder()));
            let _ = write!(out, "{}{}{}", if first { "" } else { "  " }, name, if slash { "/" } else { "" });
            first = false;
        }
        let _ = out.write_str("\n");
    }

    /// The word being completed, its candidate names, and the folder they
    /// come from (`None` for command names).
    fn candidates<'a>(
        &self,
        before_cursor: &'a str,
        names: &mut [&'static str; MAX_MATCHES],
    ) -> Option<(&'a str, usize, Option<&'static fs::Entry>)> {
        let word_start = before_cursor.rfind(' ').map_or(0, |i| i + 1);
        let word = &before_cursor[word_start..];
        if before_cursor[..word_start].trim().is_empty() {
            for (slot, c) in names.iter_mut().zip(COMMANDS.iter()) {
                *slot = c;
            }
            return Some((word, COMMANDS.len(), None));
        }
        let (dir, prefix) = match word.rfind('/') {
            Some(i) => (&word[..=i], &word[i + 1..]),
            None => (".", word),
        };
        let (_, folder) = fs::resolve(&self.cwd, dir).ok()?;
        if !folder.is_folder() {
            return None;
        }
        let mut n = 0;
        for e in folder.children().iter().take(MAX_MATCHES) {
            names[n] = e.name;
            n += 1;
        }
        Some((prefix, n, Some(folder)))
    }
}

fn error(out: &mut impl Write, cmd: &str, e: FsError, path: &str) -> core::fmt::Result {
    let what = match e {
        FsError::NotFound => "not found",
        FsError::NotAFolder => "not a folder",
        FsError::TooLong => "path too long",
    };
    writeln!(out, "{}: {}: {}", cmd, what, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(cmds: &[&str]) -> (Shell, String) {
        let mut s = Shell::new();
        let h = Box::new(History::new());
        let mut out = String::new();
        for c in cmds {
            s.run(c, &h, &mut out);
        }
        (s, out)
    }

    fn tab(s: &Shell, before: &str) -> (Completion, String) {
        let mut buf = [0u8; 80];
        let c = s.complete(before, &mut buf);
        let n = match c {
            Completion::Unique(n) | Completion::Prefix(n) => n,
            _ => 0,
        };
        (c, String::from_utf8(buf[..n].to_vec()).unwrap())
    }

    #[test]
    fn help_lists_commands() {
        let (_, out) = sh(&["help"]);
        for c in COMMANDS {
            assert!(out.contains(&format!("  {c}")), "help lacks {c}: {out}");
        }
    }

    #[test]
    fn ls_home() {
        assert_eq!(sh(&["ls"]).1, "welcome.txt  notes.txt\n");
    }

    #[test]
    fn ls_root_and_folder_marks() {
        assert_eq!(sh(&["ls /"]).1, "jiro/\n");
        assert_eq!(sh(&["ls /jiro"]).1, "home/  system/\n");
        assert_eq!(sh(&["ls /jiro/system"]).1, "about.txt  version.txt  programs/\n");
        assert_eq!(sh(&["ls /jiro/system/programs"]).1, "(empty)\n");
        assert_eq!(sh(&["ls notes.txt"]).1, "notes.txt\n");
        assert_eq!(sh(&["ls nope"]).1, "ls: not found: nope\n");
    }

    #[test]
    fn cat_file() {
        assert_eq!(sh(&["cat /jiro/system/version.txt"]).1, "jiro 0.1\n");
        assert!(sh(&["cat welcome.txt"]).1.starts_with("Welcome to jiro 0.1.\n"));
    }

    #[test]
    fn cat_errors() {
        assert_eq!(sh(&["cat"]).1, "usage: cat <file>\n");
        assert_eq!(sh(&["cat /jiro"]).1, "cat: /jiro is a folder\n");
        assert_eq!(sh(&["cat x.txt"]).1, "cat: not found: x.txt\n");
        assert_eq!(sh(&["cat notes.txt/x"]).1, "cat: not a folder: notes.txt/x\n");
    }

    #[test]
    fn cd_and_where() {
        let (s, out) = sh(&["where", "cd ..", "where", "cd system", "where", "cd", "where"]);
        assert_eq!(out, "/jiro/home\n/jiro\n/jiro/system\n/jiro/home\n");
        assert_eq!(s.cwd(), "/jiro/home");
    }

    #[test]
    fn cd_to_file_fails() {
        let (s, out) = sh(&["cd notes.txt", "cd nowhere"]);
        assert_eq!(out, "cd: not a folder: notes.txt\ncd: not found: nowhere\n");
        assert_eq!(s.cwd(), "/jiro/home");
    }

    #[test]
    fn run_says_m4() {
        assert_eq!(sh(&["run"]).1, "usage: run <program>\n");
        assert_eq!(sh(&["run hello.jx"]).1, "run: not found: hello.jx\n");
        assert_eq!(sh(&["run notes.txt"]).1, "run: programs arrive in M4\n");
    }

    #[test]
    fn unknown_command() {
        assert_eq!(sh(&["pwd"]).1, "unknown command: pwd - type help\n");
        assert_eq!(sh(&["", "   "]).1, "");
    }

    #[test]
    fn clear_asks_the_screen() {
        let mut s = Shell::new();
        let h = Box::new(History::new());
        let mut out = String::new();
        assert_eq!(s.run("clear", &h, &mut out), Effect::ClearScreen);
        assert_eq!(s.run("where", &h, &mut out), Effect::None);
    }

    #[test]
    fn extra_spaces_are_ignored() {
        assert_eq!(sh(&["   ls    /jiro   "]).1, "home/  system/\n");
    }

    #[test]
    fn completes_command() {
        let s = Shell::new();
        assert_eq!(tab(&s, "he"), (Completion::Unique(3), "lp ".into()));
        assert_eq!(tab(&s, "h").0, Completion::Ambiguous);
        assert_eq!(tab(&s, "zz").0, Completion::None);
    }

    #[test]
    fn completes_path() {
        let s = Shell::new();
        assert_eq!(tab(&s, "cat wel"), (Completion::Unique(9), "come.txt ".into()));
        assert_eq!(tab(&s, "cat /jiro/system/v"), (Completion::Unique(11), "ersion.txt ".into()));
        assert_eq!(tab(&s, "cat /nope/x").0, Completion::None);
    }

    #[test]
    fn folder_completes_with_slash() {
        let s = Shell::new();
        assert_eq!(tab(&s, "cd /jiro/sys"), (Completion::Unique(4), "tem/".into()));
        assert_eq!(tab(&s, "cd ../h"), (Completion::Unique(4), "ome/".into()));
    }

    #[test]
    fn lists_ambiguous_paths() {
        let s = Shell::new();
        assert_eq!(tab(&s, "ls /jiro/").0, Completion::Ambiguous);
        let mut out = String::new();
        s.list_matches("ls /jiro/", &mut out);
        assert_eq!(out, "home/  system/\n");
        let mut out = String::new();
        s.list_matches("h", &mut out);
        assert_eq!(out, "help  history\n");
    }
}
