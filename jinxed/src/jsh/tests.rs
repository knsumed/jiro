use std::boxed::Box;
use std::string::String;

use jfs::mem::MemDisk;
use jfs::{Table, DEFAULT_SECTORS};

use super::*;

/// A volume like the one tools/build.sh makes from root/ (names in order),
/// with one small program.
fn volume() -> Volume<'static, MemDisk> {
    let t = Table::leaked(1024);
    let mut v = Volume::format(MemDisk::new(DEFAULT_SECTORS), t).unwrap();
    v.make_folder("/arcane/home").unwrap();
    v.write("/arcane/home/notes.txt", include_bytes!("../../../root/arcane/home/notes.txt")).unwrap();
    v.write("/arcane/home/welcome.txt", include_bytes!("../../../root/arcane/home/welcome.txt")).unwrap();
    v.make_folder("/arcane/system").unwrap();
    v.write("/arcane/system/about.txt", include_bytes!("../../../root/arcane/system/about.txt")).unwrap();
    v.make_folder("/arcane/system/programs").unwrap();
    let h = jx::Header { entry: 0, image_size: 4, zero_size: 0, stack_size: 0, code_size: 0 };
    let mut hello = h.to_bytes().to_vec();
    hello.extend_from_slice(&[0x0F, 0x0B, 0x90, 0x90]);
    v.write("/arcane/system/programs/hello.jx", &hello).unwrap();
    v.write("/arcane/system/version.txt", include_bytes!("../../../root/arcane/system/version.txt")).unwrap();
    v.make_folder("/arcane/system/services").unwrap();
    v.write("/arcane/system/services/clock.txt", b"run clock\n").unwrap();
    v
}

struct Sh {
    shell: Shell,
    vol: Volume<'static, MemDisk>,
    history: Box<History>,
    pipes: Box<Pipes>,
}

impl Sh {
    fn new() -> Sh {
        Sh { shell: Shell::new(), vol: volume(), history: Box::new(History::new()), // SAFETY: all zeros is ready to use.
            pipes: unsafe { Box::new_zeroed().assume_init() } }
    }

    /// The line's output, and the last thing asked of the screen side.
    fn run(&mut self, line: &str) -> (Effect, String) {
        let mut out = String::new();
        let mut last = Effect::None;
        // As jyu does: the line is kept before it runs.
        self.history.push(line);
        self.shell.run_line(line, &mut self.history, &mut self.vol, &mut self.pipes, &mut out, &mut |e, _, _, _, _| {
            last = e;
            true
        });
        (last, out)
    }

    fn out(&mut self, lines: &[&str]) -> String {
        lines.iter().map(|l| self.run(l).1).collect()
    }

    fn tab(&self, before: &str) -> (Completion, String) {
        let mut buf = [0u8; 80];
        let c = self.shell.complete(before, &self.vol, &mut buf);
        let n = match c {
            Completion::Unique(n) | Completion::Prefix(n) => n,
            _ => 0,
        };
        (c, String::from_utf8(buf[..n].to_vec()).unwrap())
    }
}

fn sh(lines: &[&str]) -> String {
    Sh::new().out(lines)
}

#[test]
fn help_lists_commands() {
    let out = sh(&["help"]);
    for c in COMMANDS {
        assert!(out.contains(&format!("  {c}")), "help lacks {c}: {out}");
    }
}

#[test]
fn ls_home() {
    assert_eq!(sh(&["ls"]), "notes.txt  welcome.txt\n");
}

#[test]
fn names_are_not_cut_at_the_end_of_a_row() {
    let show = |width, names: &[(&str, bool)]| {
        let (mut row, mut out) = (Row { used: 0, width }, String::new());
        names.iter().for_each(|n| row.add(&mut out, n.0, n.1).unwrap());
        out
    };
    let names = [("été", false), ("a", true), ("a-long-name", false), ("b", false)];
    assert_eq!(show(7, &names), "été  a/\na-long-name\nb");
    assert_eq!(show(6, &names[..2]), "été\na/");
    assert_eq!(show(0, &names[1..]), "a/\na-long-name\nb");
}

#[test]
fn ls_root_and_folder_marks() {
    assert_eq!(sh(&["ls /"]), "arcane/\n");
    assert_eq!(sh(&["ls /arcane"]), "home/  system/\n");
    assert_eq!(sh(&["ls /arcane/system"]), "about.txt  programs/  services/  version.txt\n");
    assert_eq!(sh(&["ls notes.txt"]), "notes.txt\n");
    assert_eq!(sh(&["ls nope"]), "ls: not found: nope\n");
}

#[test]
fn cat_file() {
    assert_eq!(sh(&["cat /arcane/system/version.txt"]), "arcane 0.1\n");
    assert!(sh(&["cat welcome.txt"]).starts_with("Welcome to arcane 0.1.\n"));
}

#[test]
fn cat_errors() {
    assert_eq!(sh(&["cat"]), "usage: cat <file>\n");
    assert_eq!(sh(&["cat /arcane"]), "cat: /arcane is a folder\n");
    assert_eq!(sh(&["cat x.txt"]), "cat: not found: x.txt\n");
    assert_eq!(sh(&["cat notes.txt/x"]), "cat: not a folder: notes.txt/x\n");
    assert_eq!(sh(&["cat /arcane/system/programs/hello.jx"]), "cat: /arcane/system/programs/hello.jx is a program\n");
}

#[test]
fn cat_long_file_and_no_final_newline() {
    let mut s = Sh::new();
    let long: String = (0..300).map(|i| format!("line {i}\n")).collect();
    s.vol.write("/arcane/home/long.txt", long.as_bytes()).unwrap();
    assert_eq!(s.run("cat long.txt").1, long);
    s.vol.write("/arcane/home/bin", &[1, 0, 2]).unwrap();
    assert_eq!(s.run("cat bin").1, "cat: bin is not text\n");
    s.vol.write("/arcane/home/x", b"no newline\x01").unwrap();
    assert_eq!(s.run("cat x").1, "no newline?\n");
    s.vol.write("/arcane/home/empty", b"").unwrap();
    assert_eq!(s.run("cat empty").1, "");
}

#[test]
fn cd_and_where() {
    let mut s = Sh::new();
    let out = s.out(&["where", "cd ..", "where", "cd system", "where", "cd", "where"]);
    assert_eq!(out, "/arcane/home\n/arcane\n/arcane/system\n/arcane/home\n");
    assert_eq!(s.shell.cwd(), "/arcane/home");
}

#[test]
fn cd_to_file_fails() {
    let mut s = Sh::new();
    let out = s.out(&["cd notes.txt", "cd nowhere"]);
    assert_eq!(out, "cd: not a folder: notes.txt\ncd: not found: nowhere\n");
    assert_eq!(s.shell.cwd(), "/arcane/home");
}

#[test]
fn run_errors() {
    assert_eq!(sh(&["run"]), "usage: run <program>\n");
    assert_eq!(sh(&["run nothing-here"]), "run: not found: nothing-here\n");
    assert_eq!(sh(&["run notes.txt"]), "run: not a program: notes.txt\n");
    assert_eq!(sh(&["run /arcane"]), "run: /arcane is a folder\n");
    assert_eq!(sh(&["run /arcane/nothing"]), "run: not found: /arcane/nothing\n");
}

#[test]
fn run_finds_programs() {
    let mut s = Sh::new();
    let want = Path::from_str("/arcane/system/programs/hello.jx").unwrap();
    for line in ["run hello", "run hello.jx", "run /arcane/system/programs/hello", "run ../system/programs/hello.jx"] {
        match s.run(line) {
            (Effect::Run(p), _) => {
                assert_eq!(p.path, want, "{line}");
                assert_eq!(p.header.image_size, 4);
            }
            other => panic!("{line}: {other:?}"),
        }
    }
    // A broken program is not run.
    s.vol.write("/arcane/home/bad.jx", b"JX\x01\x00short").unwrap();
    assert_eq!(s.run("run bad").1, "run: not a program: bad\n");
}

#[test]
fn run_passes_arguments() {
    let mut s = Sh::new();
    match s.run("run hello  a.jl   b.jx ") {
        (Effect::Run(p), _) => assert_eq!(p.args(), "a.jl   b.jx "),
        other => panic!("{other:?}"),
    }
    match s.run("run hello") {
        (Effect::Run(p), _) => assert_eq!(p.args(), ""),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_program_runs_by_its_name() {
    let mut s = Sh::new();
    for (line, args) in [("hello", ""), ("hello.jx a", "a"), ("hello  a \"b\"c  d", "a \"b\"c  d"), ("../system/programs/hello x", "x")] {
        match s.run(line) {
            (Effect::Run(p), _) => assert_eq!((p.path.as_str(), p.args()), ("/arcane/system/programs/hello.jx", args), "{line}"),
            other => panic!("{line}: {other:?}"),
        }
    }
    let long = ["hello"].into_iter().chain([" 1"; 40]).collect::<String>();
    assert!(matches!(s.run(&long).0, Effect::Run(_)));
    assert!(matches!(s.run("settings").0, Effect::Settings));
    // What lies in the folder here is only run by a path.
    let mut hello = vec![0; s.vol.info("/arcane/system/programs/hello.jx").unwrap().size as usize];
    s.vol.read("/arcane/system/programs/hello.jx", 0, &mut hello).unwrap();
    s.vol.write("/arcane/home/mine.jx", &hello).unwrap();
    assert_eq!(s.run("mine").1, "unknown command: mine - type help\n");
    assert!(matches!(s.run("./mine").0, Effect::Run(_)));
    // And no name leads out of the programs' folder.
    for name in ["notes.txt", ".", ".."] {
        assert_eq!(s.run(name).1, format!("unknown command: {name} - type help\n"));
    }
    assert_eq!(s.run("./notes.txt").1, "run: not a program: ./notes.txt\n");
    assert_eq!(s.run("./nothing").1, "run: not found: ./nothing\n");
    // jsh's own commands come first.
    s.vol.write("/arcane/system/programs/count.jx", &hello).unwrap();
    assert!(!matches!(s.run("count notes.txt").0, Effect::Run(_)));
    assert_eq!(s.tab("hell"), (Completion::Unique(2), "o ".into()));
    assert_eq!(s.tab("./min"), (Completion::Unique(5), "e.jx ".into()));
}

#[test]
fn run_completes_program_names() {
    let s = Sh::new();
    assert_eq!(s.tab("run hel"), (Completion::Unique(3), "lo ".into()));
    assert_eq!(s.tab("cat hel").0, Completion::None);
}

#[test]
fn write_then_cat() {
    assert_eq!(sh(&["write a.txt hello  world", "cat a.txt"]), "hello  world\n");
    assert_eq!(sh(&["write a.txt one", "write a.txt two", "cat a.txt"]), "two\n");
}

#[test]
fn add_appends() {
    assert_eq!(sh(&["add log.txt one", "add log.txt two", "cat log.txt"]), "one\ntwo\n");
}

#[test]
fn make_cd_ls() {
    assert_eq!(sh(&["make box", "cd box", "ls", "where"]), "(empty)\n/arcane/home/box\n");
    assert_eq!(sh(&["make box", "make box"]), "make: already exists: box\n");
    assert_eq!(sh(&["make a/b"]), "make: not found: a/b\n");
}

#[test]
fn delete_and_move() {
    let out = sh(&[
        "write a.txt hi",
        "move a.txt b.txt",
        "cat a.txt",
        "cat b.txt",
        "delete b.txt",
        "cat b.txt",
        "delete /arcane/home",
    ]);
    assert_eq!(
        out,
        "cat: not found: a.txt\nhi\ncat: not found: b.txt\ndelete: folder not empty: /arcane/home\n"
    );
}

#[test]
fn move_into_folder_keeps_the_name() {
    assert_eq!(sh(&["make box", "move notes.txt box", "ls box", "ls"]), "notes.txt\nbox/  welcome.txt\n");
    assert_eq!(sh(&["make box", "move box box/x"]), "move: can't move a folder into itself\n");
    assert_eq!(sh(&["move notes.txt welcome.txt"]), "move: already exists: /arcane/home/welcome.txt\n");
}

#[test]
fn the_account_file_is_private() {
    let mut sh = Sh::new();
    sh.run("write /arcane/system/x.txt hi");
    let p = "/arcane/system/account.txt";
    assert_eq!(sh.out(&[&format!("write {} hi", p)]), "write: this file is private\n");
    assert_eq!(sh.out(&[&format!("add {} hi", p)]), "add: this file is private\n");
    assert_eq!(sh.out(&[&format!("cat {}", p)]), "cat: this file is private\n");
    assert_eq!(sh.out(&["cat /arcane/system/wifi.txt"]), "cat: this file is private\n");
    assert_eq!(sh.out(&["cd /arcane/system", "cat ../system/./account.txt"]), "cat: this file is private\n");
    assert_eq!(sh.out(&[&format!("delete {}", p)]), "delete: this file is private\n");
    assert_eq!(sh.out(&[&format!("move {} /arcane/home/a.txt", p)]), "move: this file is private\n");
    assert_eq!(sh.out(&[&format!("move /arcane/system/x.txt {}", p)]), "move: this file is private\n");
    assert_eq!(sh.out(&["move /arcane/system /arcane/home/s"]), "move: this file is private\n");
    assert_eq!(sh.out(&["delete /arcane/system"]), "delete: this file is private\n");
    assert_eq!(sh.out(&["cat /arcane/system/x.txt"]), "hi\n");
}

#[test]
fn no_account_file_moved_into_place() {
    let mut sh = Sh::new();
    sh.run("write /arcane/home/account.txt arcane account 1");
    assert_eq!(sh.out(&["move /arcane/home/account.txt /arcane/system"]), "move: this file is private\n");
    assert_eq!(sh.out(&["cat /arcane/home/account.txt"]), "arcane account 1\n");
    assert_eq!(sh.out(&["ls /arcane/system"]).contains("account.txt"), false);
}

#[test]
fn jfetch_and_its_other_names() {
    let mut sh = Sh::new();
    for cmd in ["jfetch", "neofetch", "fastfetch", "jfetch extra words"] {
        let (e, out) = sh.run(cmd);
        assert_eq!(out, "", "{cmd}: jinxed writes it, not jsh");
        let Effect::Jfetch(local) = e else { panic!("{cmd}: {e:?}") };
        assert_eq!(local.name(), None, "no account");
        let u = sh.vol.usage();
        assert_eq!(local.disk_total, u.sectors as u64 * 512);
        assert_eq!(local.disk_used, u.used as u64 * 512);
        assert!(!local.disk_in_memory);
    }
    sh.shell.set_memory_only(true);
    let (Effect::Jfetch(local), _) = sh.run("jfetch") else { panic!() };
    assert!(local.disk_in_memory);
}

#[test]
fn jfetch_takes_only_the_name_from_the_account_file() {
    let mut sh = Sh::new();
    let a = crate::account::make_with("ari", b"secret", [7; 16], crate::account::MIN_ROUNDS).unwrap();
    let mut file = [0u8; crate::account::FILE_MAX];
    let n = crate::account::write(&a, &mut file);
    sh.vol.write(crate::account::PATH, &file[..n]).unwrap();
    let (Effect::Jfetch(local), out) = sh.run("neofetch") else { panic!() };
    assert_eq!((local.name(), out.as_str()), (Some("ari"), ""));
    // Its salt and hash are in no field of what jsh hands on.
    let shown = format!("{local:?}");
    assert!(!shown.contains("hash") && !shown.contains("salt"), "{shown}");
    assert_eq!(sh.run("cat /arcane/system/account.txt").1, "cat: this file is private\n");
    // A damaged file: no name.
    sh.vol.write(crate::account::PATH, b"arcane account 1\nname ari\n").unwrap();
    let (Effect::Jfetch(local), _) = sh.run("fastfetch") else { panic!() };
    assert_eq!(local.name(), None);
}

#[test]
fn protected_paths() {
    assert_eq!(sh(&["delete /arcane"]), "delete: can't change /arcane\n");
    assert_eq!(sh(&["delete /"]), "delete: can't change /\n");
    assert_eq!(sh(&["move / x"]), "move: this file is private\n");
    assert_eq!(sh(&["write /x.txt hi"]), "write: can't change /x.txt\n");
}

#[test]
fn bad_names_and_full_disk() {
    assert_eq!(sh(&["make ."]), "make: already exists: .\n");
    assert_eq!(sh(&["write .. x"]), "write: .. is a folder\n");
    assert_eq!(sh(&["make a\u{7f}b"]), "make: bad name: a\u{7f}b\n");
    assert_eq!(sh(&["make caf\u{e9}", "ls caf\u{e9}"]), "(empty)\n");
    let long = "n".repeat(250);
    assert_eq!(sh(&[&format!("make {long}")]), format!("make: path too long: {long}\n"));
}

#[test]
fn disk_line() {
    let mut s = Sh::new();
    assert!(s.run("disk").1.starts_with("disk: 16384 KiB, "), "{}", s.run("disk").1);
    assert!(s.run("disk").1.ends_with(" 6 files, 5 folders\n"), "{}", s.run("disk").1);
    s.shell.set_memory_only(true);
    assert!(s.run("disk").1.ends_with("files are kept in memory only\n"));
}

#[test]
fn usage_lines() {
    assert_eq!(sh(&["write"]), "usage: write <file> <text>\n");
    assert_eq!(sh(&["write a.txt"]), "usage: write <file> <text>\n");
    assert_eq!(sh(&["add"]), "usage: add <file> <text>\n");
    assert_eq!(sh(&["make"]), "usage: make <folder>\n");
    assert_eq!(sh(&["delete"]), "usage: delete <path>\n");
    assert_eq!(sh(&["move a"]), "usage: move <from> <to>\n");
}

#[test]
fn unknown_command() {
    assert_eq!(sh(&["frobnicate"]), "unknown command: frobnicate - type help\n");
    assert_eq!(sh(&["", "   "]), "");
}

#[test]
fn clear_asks_the_screen() {
    let mut s = Sh::new();
    assert_eq!(s.run("clear").0, Effect::ClearScreen);
    assert_eq!(s.run("where").0, Effect::None);
}

#[test]
fn extra_spaces_are_ignored() {
    assert_eq!(sh(&["   ls    /arcane   "]), "home/  system/\n");
}

#[test]
fn completes_command() {
    let s = Sh::new();
    assert_eq!(s.tab("abo"), (Completion::Unique(3), "ut ".into()));
    assert_eq!(s.tab("h").0, Completion::Ambiguous);
    assert_eq!(s.tab("zz").0, Completion::None);
}

#[test]
fn completes_path() {
    let s = Sh::new();
    assert_eq!(s.tab("cat wel"), (Completion::Unique(9), "come.txt ".into()));
    assert_eq!(s.tab("cat /arcane/system/v"), (Completion::Unique(11), "ersion.txt ".into()));
    assert_eq!(s.tab("cat /nope/x").0, Completion::None);
}

#[test]
fn folder_completes_with_slash() {
    let s = Sh::new();
    assert_eq!(s.tab("cd /arcane/sys"), (Completion::Unique(4), "tem/".into()));
    assert_eq!(s.tab("cd ../h"), (Completion::Unique(4), "ome/".into()));
}

#[test]
fn lists_ambiguous_paths() {
    let s = Sh::new();
    assert_eq!(s.tab("ls /arcane/").0, Completion::Ambiguous);
    let mut out = String::new();
    s.shell.list_matches("ls /arcane/", &s.vol, &mut out);
    assert_eq!(out, "home/  system/\n");
    let mut out = String::new();
    s.shell.list_matches("h", &s.vol, &mut out);
    assert_eq!(out, "help  hostname  history  head  hello\n");
    let mut out = String::new();
    s.shell.list_matches("ls | se", &s.vol, &mut out);
    assert_eq!(out, "services  search  set  settings\n");
}

#[test]
fn go_tasks_and_stop() {
    let mut s = Sh::new();
    match s.run("go hello a b") {
        (Effect::Go(p), out) => {
            assert_eq!(p.args(), "a b");
            assert_eq!(p.name(), "hello");
            assert_eq!(out, "");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(s.run("tasks").0, Effect::Tasks);
    assert_eq!(s.run("stop 12").0, Effect::Stop(12));
    assert_eq!(s.run("stop"), (Effect::None, "usage: stop <task|service>\n".into()));
    assert_eq!(s.run("go"), (Effect::None, "usage: go <program>\n".into()));
    assert_eq!(s.run("go nope"), (Effect::None, "go: not found: nope\n".into()));
    assert_eq!(s.tab("go hel"), (Completion::Unique(3), "lo ".into()));
    // The settings are no program, but open like one.
    assert_eq!([s.run("go settings").0, s.run("run settings").0], [Effect::Settings; 2]);
    assert_eq!(s.tab("go sett"), (Completion::Unique(5), "ings ".into()));
}

#[test]
fn programs_are_found_from_any_folder() {
    let mut v = volume();
    let cwd = Path::from_str("/arcane/system").unwrap();
    let p = find_program(&cwd, "hello", &mut v).ok().unwrap();
    assert_eq!(p.path.as_str(), "/arcane/system/programs/hello.jx");
    let p = find_program(&cwd, "programs/hello", &mut v).ok().unwrap();
    assert_eq!(p.name(), "hello");
    // One of the same name, put in the user's folder, does not pass for it.
    let mut hello = vec![0; v.info("/arcane/system/programs/hello.jx").unwrap().size as usize];
    v.read("/arcane/system/programs/hello.jx", 0, &mut hello).unwrap();
    for name in ["hello", "hello.jx", "mine.jx"] {
        v.write(&format!("/arcane/home/{name}"), &hello).unwrap();
    }
    let home = Path::from_str(fs::HOME).unwrap();
    for (name, path) in [("hello", "/arcane/system/programs/hello.jx"), ("./hello", "/arcane/home/hello"), ("mine", "/arcane/home/mine.jx")] {
        assert_eq!(find_program(&home, name, &mut v).ok().unwrap().path.as_str(), path);
    }
    assert!(matches!(find_program(&cwd, "about.txt", &mut v), Err(RunError::NotAProgram)));
}

#[test]
fn linux_programs_are_found_and_checked() {
    let mut v = volume();
    // An ELF header for x86_64, linked where jinxed is (ET_EXEC), its one load
    // at 1 MiB.
    let mut elf = vec![0u8; 120];
    for (at, v) in [(32, 64), (54, 56), (56, 1), (64, 1), (80, 0x10_0000), (96, 120), (104, 120)] {
        elf[at..at + 4].copy_from_slice(&u32::to_le_bytes(v));
    }
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    elf[16] = 2;
    elf[18] = 62;
    v.write("/arcane/home/fixed", &elf).unwrap();
    let cwd = Path::from_str("/arcane/home").unwrap();
    let Err(RunError::Linux(e)) = find_program(&cwd, "fixed", &mut v) else { panic!("not refused") };
    assert_eq!(e, crate::linux::elf::ElfError::FixedAddress);
    let mut s = Sh::new();
    s.vol.write("/arcane/home/fixed", &elf).unwrap();
    assert_eq!(s.run("run fixed").1, "run: fixed: this program wants a fixed address arcane does not have (build it with -static-pie)\n");
}

#[test]
fn dynamic_programs_need_their_loader() {
    // ET_DYN with one load and a PT_INTERP naming musl's loader.
    let mut elf = vec![0u8; 0x200];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    elf[16] = 3;
    elf[18] = 62;
    elf[24..32].copy_from_slice(&0x100u64.to_le_bytes());
    elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    elf[54] = 56;
    elf[56] = 2;
    let ph = |e: &mut Vec<u8>, i: usize, t: u32, off: u64, size: u64| {
        let p = &mut e[64 + i * 56..64 + (i + 1) * 56];
        p[0..4].copy_from_slice(&t.to_le_bytes());
        p[4..8].copy_from_slice(&5u32.to_le_bytes());
        p[8..16].copy_from_slice(&off.to_le_bytes());
        p[16..24].copy_from_slice(&off.to_le_bytes());
        p[32..40].copy_from_slice(&size.to_le_bytes());
        p[40..48].copy_from_slice(&size.to_le_bytes());
    };
    ph(&mut elf, 0, 1, 0, 0x200);
    let name = b"/lib/ld-musl-x86_64.so.1\0";
    ph(&mut elf, 1, 3, 0x180, name.len() as u64);
    elf[0x180..0x180 + name.len()].copy_from_slice(name);
    let mut s = Sh::new();
    s.vol.write("/arcane/home/dyn", &elf).unwrap();
    assert_eq!(s.run("run dyn").1, "run: dyn: the loader this program needs is not on arcane\n");
    s.vol.make_folder("/arcane/linux").unwrap();
    s.vol.make_folder("/arcane/linux/lib").unwrap();
    s.vol.write("/arcane/linux/lib/ld-musl-x86_64.so.1", b"loader").unwrap();
    let Effect::Run(p) = s.run("run dyn").0 else { panic!("not run") };
    assert!(p.linux.unwrap().interp.is_some());
}

#[test]
fn arguments_have_a_limit() {
    let mut s = Sh::new();
    let (e, _) = s.run("run hello");
    let Effect::Run(mut p) = e else { panic!() };
    assert!(p.set_args(&"x".repeat(MAX_ARGS)));
    assert!(!p.set_args(&"x".repeat(MAX_ARGS + 1)));
    assert_eq!(p.args().len(), MAX_ARGS);
    let (e, out) = s.run(&format!("run hello {}", "x".repeat(MAX_ARGS + 1)));
    assert!(matches!(e, Effect::None));
    assert_eq!(out, "run: arguments too long (287 characters at most)\n");
}

#[test]
fn services_start_and_stop() {
    let mut s = Sh::new();
    let clock = crate::services::Name::new("clock").unwrap();
    assert_eq!(s.run("services").0, Effect::Services);
    assert_eq!(s.run("start clock").0, Effect::Start(clock));
    assert_eq!(s.run("stop clock").0, Effect::StopService(clock));
    assert_eq!(s.run("stop 4").0, Effect::Stop(4));
    assert_eq!(s.run("start"), (Effect::None, "usage: start <service>\n".into()));
    let long = "x".repeat(30);
    assert_eq!(s.run(&format!("start {long}")), (Effect::None, format!("start: no such service: {long}\n")));
    assert_eq!(s.run(&format!("stop {long}")), (Effect::None, format!("stop: no such task or service: {long}\n")));
    assert_eq!(s.tab("start cl"), (Completion::Unique(4), "ock ".into()));
    assert_eq!(s.tab("stop cl"), (Completion::Unique(4), "ock ".into()));
    s.vol.write("/arcane/system/services/notes", b"not a service\n").unwrap();
    assert_eq!(s.tab("start no").0, Completion::None, "only .txt files are services, not home files");
}

#[test]
fn firewall_command() {
    let mut s = Sh::new();
    for (line, ask) in [("firewall", Ask::Show), ("firewall off", Ask::On(false)), ("firewall on", Ask::On(true)), ("firewall allow 22", Ask::Allow(22)), ("firewall close 65535", Ask::Close(65535))] {
        assert_eq!(s.run(line).0, Effect::Firewall(ask));
    }
    for bad in ["allow", "allow 0", "allow 65536", "allow 80 81", "allow web", "close", "80", "on 80"] {
        let (e, said) = s.run(&["firewall ", bad].concat());
        assert_eq!(e, Effect::None);
        assert!(said.starts_with("usage: firewall"), "{said}");
    }
}

#[test]
fn net_command() {
    let mut s = Sh::new();
    assert_eq!(s.run("net").0, Effect::Net);
    assert_eq!(s.run("net now"), (Effect::None, "usage: net\n".into()));
    use crate::bt::host::Order;
    assert_eq!(s.run("bluetooth").0, Effect::Bluetooth(None));
    assert_eq!(s.run("bluetooth scan").0, Effect::Bluetooth(Some(Order::Search)));
    assert_eq!(s.run("bluetooth pair 12").0, Effect::Bluetooth(Some(Order::Pair(12))));
    for bad in ["bluetooth what", "bluetooth pair", "bluetooth pair 1 2", "bluetooth pair -1", "bluetooth on 1", "bluetooth forget 65536"] {
        assert!(s.run(bad).1.starts_with("usage: bluetooth"), "{bad}");
    }
    assert_eq!(s.run("battery").0, Effect::Battery);
    assert_eq!(s.run("report").0, Effect::Report);
    assert_eq!(s.run("suspend").0, Effect::Suspend);
    assert_eq!(s.run("suspend now"), (Effect::None, "usage: suspend\n".into()));
    assert_eq!(s.run("battery 5"), (Effect::None, "usage: battery\n".into()));
}

#[test]
fn wifi_command() {
    let mut s = Sh::new();
    let join = |n: &str, p: &str, hidden| {
        let (name, secret) = (wifi::Name::new(n.as_bytes()).unwrap(), wifi::Secret::new(p.as_bytes()).unwrap());
        Effect::Wifi(Wifi::Join(Network { name, secret, only_wpa3: false, hidden }))
    };
    assert_eq!(s.run("wifi").0, Effect::Wifi(Wifi::Show));
    assert_eq!(s.run("wifi off").0, Effect::Wifi(Wifi::On(false)));
    assert_eq!(s.run("wifi join home").0, join("home", "", false));
    assert_eq!(s.run("wifi join \"my home\" \"pass word\"").0, join("my home", "pass word", false));
    assert_eq!(s.run("wifi hidden x 12345678").0, join("x", "12345678", true));
    assert_eq!(s.run("wifi join home short").1, "wifi: a password has 8 to 63 characters\n");
    assert_eq!(s.run(&format!("wifi join {}", "x".repeat(33))).1, "wifi: a name has 1 to 32 bytes\n");
    for bad in ["wifi join", "wifi forget", "wifi join a b c", "wifi x"] {
        assert!(s.run(bad).1.starts_with("usage: wifi"));
    }
    assert_eq!(kept("net; wifi  join home password"), "net; wifi  join");
    assert_eq!(kept("a&&WIFI hidden home password"), "a&&WIFI hidden");
    for l in ["wifi forget home", "echo join wifi", "", "wifi"] {
        assert_eq!(kept(l), l);
    }
}

#[test]
fn notify_command() {
    let mut s = Sh::new();
    let is = |e, a: &str, b: &str, u| matches!(e, Effect::Notify { title, text, urgent } if title.as_str() == a && text.as_str() == b && urgent == u);
    assert!(is(s.run("notify hello").0, "hello", "", false));
    assert!(is(s.run("notify \"the build\" is  done").0, "the build", "is done", false));
    assert!(is(s.run("notify -u fire").0, "fire", "", true));
    for bad in ["notify", "notify -u", "notify \"\""] {
        assert_eq!(s.run(bad), (Effect::None, "usage: notify [-u] <title> [text]\n".into()));
    }
}

#[test]
fn volume_command() {
    let mut s = Sh::new();
    assert_eq!(s.run("volume").0, Effect::Volume(None));
    assert_eq!(s.run("volume 0").0, Effect::Volume(Some(0)));
    assert_eq!(s.run("volume 100").0, Effect::Volume(Some(100)));
    for bad in ["volume 101", "volume -1", "volume loud", "volume 5 6"] {
        assert_eq!(s.run(bad), (Effect::None, "usage: volume [0-100]\n".into()), "{bad}");
    }
}

#[test]
fn nothing_is_made_or_moved_under_arcane_usb() {
    let out = sh(&[
        "make /arcane/usb",
        "write /arcane/usb/x hi",
        "make usb",
        "make usb/usb0",
        "move usb /arcane",
        "move usb /arcane/usb",
        "ls /arcane",
        "run /arcane/usb/usb0/x",
    ]);
    assert_eq!(
        out,
        "make: can't change /arcane/usb\nwrite: can't change /arcane/usb/x\nmove: can't change /arcane\nmove: can't change /arcane/usb\nhome/  system/\nrun: not found: /arcane/usb/usb0/x\n"
    );
}

#[test]
fn quotes_keep_spaces_in_names() {
    let mut sh = Sh::new();
    let out = sh.out(&[
        "make \"my folder\"",
        "echo hi   there > \"my folder/a b.txt\"",
        "cat 'my folder/a b.txt'",
        "ls \"my folder\"",
        "write \"my folder/c d.txt\" one  two",
        "cat \"my folder/c d.txt\"",
        "echo \"keep  this\"",
    ]);
    assert_eq!(out, "hi there\na b.txt\none  two\nkeep  this\n");
}

#[test]
fn linux_names_and_options() {
    let mut sh = Sh::new();
    let out = sh.out(&[
        "pwd",
        "mkdir -p a/b/c",
        "touch a/b/c/f",
        "echo text > a/b/t.txt",
        "echo more >> a/b/t.txt",
        "cp -r a z",
        "ls z/b",
        "cat z/b/t.txt",
        "cp a y",
        "rm a",
        "rmdir a",
        "rm -r a",
        "ls",
        "rm -f missing",
        "rm missing",
        "mv z/b/t.txt t2.txt",
        "cat t2.txt",
        "cp t2.txt notes.txt z",
        "ls z",
        "cp t2.txt notes.txt t2.txt",
        "cp t2.txt t2.txt",
        "cp -r z z/b/in",
        "mv z z/b",
        "rm -r /arcane/home",
        "rm -rf /arcane",
        "mkdir x x2",
        "rmdir x x2",
        "touch t2.txt",
        "cat t2.txt",
    ]);
    assert_eq!(
        out,
        "/arcane/home\n\
         c/  t.txt\n\
         text\nmore\n\
         cp: a is a folder (cp -r copies it and all it holds)\n\
         rm: a is a folder (rm -r deletes it and all it holds)\n\
         rmdir: folder not empty: a\n\
         notes.txt  welcome.txt  z/\n\
         rm: not found: missing\n\
         text\nmore\n\
         b/  notes.txt  t2.txt\n\
         cp: not a folder: t2.txt\n\
         cp: t2.txt and t2.txt are the same file\n\
         cp: can't copy a folder into itself\n\
         mv: can't move a folder into itself\n\
         rm: won't delete /arcane/home and all it holds\n\
         rm: won't delete /arcane and all it holds\n\
         text\nmore\n"
    );
}

#[test]
fn windows_names_and_options() {
    let mut sh = Sh::new();
    let out = sh.out(&[
        "md x",
        "copy notes.txt x",
        "DIR x",
        "ren x\\notes.txt n.txt",
        "type x\\n.txt",
        "md x\\sub",
        "xcopy x y",
        "dir y",
        "rd x",
        "rd /s x",
        "del y\\n.txt",
        "dir y",
        "erase /q y\\nothing",
        "ren y/sub ../z",
        "chdir y",
        "cd",
    ]);
    let notes = std::str::from_utf8(include_bytes!("../../../root/arcane/home/notes.txt")).unwrap();
    assert_eq!(
        out,
        format!(
            "notes.txt\n{notes}{}n.txt  sub/\nrd: folder not empty: x\nsub/\nren: bad name: ../z\n",
            if notes.ends_with('\n') { "" } else { "\n" }
        )
    );
    assert_eq!(sh.run("cls").0, Effect::ClearScreen);
    assert_eq!(sh.run("tasklist").0, Effect::Tasks);
    assert_eq!(sh.run("ps").0, Effect::Tasks);
    assert_eq!(sh.run("taskkill /pid 3").0, Effect::Stop(3));
    assert_eq!(sh.run("kill -9 4").0, Effect::Stop(4));
    assert_eq!(sh.run("ver").1, sh.run("about").1);
}

#[test]
fn copies_are_whole_and_private_files_stay() {
    let mut sh = Sh::new();
    let big: Vec<u8> = (0..20000u32).map(|i| b'a' + (i % 26) as u8).collect();
    sh.vol.write("/arcane/home/big.txt", &big).unwrap();
    sh.vol.write("/arcane/system/account.txt", b"secret").unwrap();
    assert_eq!(sh.out(&["cp big.txt big2.txt", "copy big2.txt /arcane/system"]), "");
    let mut got = vec![0u8; 30000];
    let n = sh.vol.read("/arcane/system/big2.txt", 0, &mut got).unwrap();
    assert_eq!(&got[..n], &big[..]);
    let out = sh.out(&[
        "cp /arcane/system/account.txt a.txt",
        "cp -r /arcane/system s",
        "cp a.txt /arcane/system/account.txt",
        "rm -r /arcane/system",
        "mv /arcane/system/account.txt x",
    ]);
    assert_eq!(out, "cp: this file is private\n".repeat(3) + "rm: this file is private\nmv: this file is private\n");
}

#[test]
fn other_names_complete() {
    let sh = Sh::new();
    assert_eq!(sh.tab("xco"), (Completion::Unique(3), "py ".to_string()));
    assert_eq!(sh.tab("tasklis"), (Completion::Unique(2), "t ".to_string()));
}

#[test]
fn nothing_holding_the_account_file_is_copied_or_moved() {
    let mut sh = Sh::new();
    sh.vol.write(crate::account::PATH, b"secret").unwrap();
    let out = sh.out(&[
        "cp -r / x",
        "cp -r /arcane x",
        "cd /arcane",
        "cp -r .. x",
        "mv / /arcane/home/x",
        "mv /arcane/home /arcane/h",
        "ren /arcane/home h",
        "rm -r /arcane/system/programs",
        "mv /arcane/system/programs /arcane/home",
    ]);
    assert_eq!(
        out,
        "cp: this file is private\n".repeat(3)
            + "mv: this file is private\nmv: won't move /arcane/home\nren: won't move /arcane/home\n\
               rm: won't delete /arcane/system/programs and all it holds\nmv: won't move /arcane/system/programs\n"
    );
    assert!(sh.vol.info("/arcane/x").is_err() && sh.vol.info("/arcane/home/x").is_err());
}

#[test]
fn unclear_lines_are_refused() {
    let mut sh = Sh::new();
    sh.run("make \"old stuff\"");
    let many = format!("rm {}", "a ".repeat(40));
    let out = sh.out(&[
        "rm -r \"old stuff\"_bak",
        "rm my\" \"file",
        "echo x >\"a b\"",
        &many,
        "write w.txt it's \"fine",
        "cat w.txt",
    ]);
    assert_eq!(
        out,
        "rm: quotes go around a whole name\nrm: quotes go around a whole name\nrm: too many words\nit's \"fine\n"
    );
    assert!(sh.vol.info("/arcane/home/old stuff").is_ok(), "not deleted");
}

#[test]
fn pipes_take_what_a_command_shows() {
    let mut sh = Sh::new();
    sh.vol.write("/arcane/home/fruit.txt", b"pear\napple\nfig\napple\nPlum\n").unwrap();
    assert_eq!(sh.out(&["cat fruit.txt | search apple"]), "apple\napple\n");
    assert_eq!(sh.out(&["cat fruit.txt | grep -i plum"]), "Plum\n");
    assert_eq!(sh.out(&["type fruit.txt | findstr /v /i p"]), "fig\n");
    assert_eq!(sh.out(&["grep -n apple fruit.txt"]), "2:apple\n4:apple\n");
    assert_eq!(sh.out(&["grep -c apple fruit.txt"]), "2\n");
    assert_eq!(sh.out(&["sort fruit.txt"]), "Plum\napple\napple\nfig\npear\n");
    assert_eq!(sh.out(&["sort -f -u fruit.txt"]), "apple\nfig\npear\nPlum\n");
    assert_eq!(sh.out(&["cat fruit.txt | sort | uniq -c"]), "      1 Plum\n      2 apple\n      1 fig\n      1 pear\n");
    assert_eq!(sh.out(&["sort /r fruit.txt | head -n 2"]), "pear\nfig\n");
    assert_eq!(sh.out(&["tail -2 fruit.txt"]), "apple\nPlum\n");
    assert_eq!(sh.out(&["wc fruit.txt"]), "      5       5      26 fruit.txt\n");
    assert_eq!(sh.out(&["cat fruit.txt | wc -l"]), "      5\n");
    assert_eq!(sh.out(&["ls | search fruit"]), "fruit.txt\n");
    assert_eq!(sh.out(&["dir | find /c \".txt\""]), "3\n");
    assert_eq!(sh.out(&["echo b a | sort"]), "b a\n");
    assert_eq!(sh.out(&["head -n 1 notes.txt welcome.txt"]), format!("==> notes.txt <==\n{}\n\n==> welcome.txt <==\nWelcome to arcane 0.1.\n", sh.out(&["cat notes.txt"]).trim_end()));
}

#[test]
fn and_or_and_one_after_the_other() {
    let mut sh = Sh::new();
    assert_eq!(sh.out(&["echo a && echo b"]), "a\nb\n");
    assert_eq!(sh.out(&["cat nothing && echo b"]), "cat: not found: nothing\n");
    assert_eq!(sh.out(&["cat nothing || echo b"]), "cat: not found: nothing\nb\n");
    assert_eq!(sh.out(&["echo a; echo b & echo c"]), "a\nb\nc\n");
    assert_eq!(sh.out(&["search zzz notes.txt && echo found || echo none"]), "none\n");
    assert_eq!(sh.out(&["make d && cd d && where"]), "/arcane/home/d\n");
    assert_eq!(sh.out(&["cd /nowhere; where"]), "cd: not found: /nowhere\n/arcane/home/d\n");
    assert_eq!(sh.out(&["echo \"a | b; c && d\""]), "a | b; c && d\n");
}

#[test]
fn output_goes_to_files() {
    let mut sh = Sh::new();
    // Written once the command is done: the file is not in its list.
    assert_eq!(sh.out(&["ls > list.txt", "cat list.txt"]), "notes.txt\nwelcome.txt\n");
    assert_eq!(sh.out(&["echo one > n.txt", "echo two >> n.txt", "sort -r < n.txt"]), "two\none\n");
    assert_eq!(sh.out(&["dir>d.txt", "type d.txt | find \"n.txt\""]), "n.txt\n");
    // What went wrong is shown, not written.
    assert_eq!(sh.out(&["cat nothing > e.txt", "cat e.txt"]), "cat: not found: nothing\n");
    assert_eq!(sh.out(&["cat nothing | search x"]), "cat: not found: nothing\n");
    // Never the account file, and a line that is not clear does nothing.
    sh.vol.write(crate::account::PATH, b"secret").unwrap();
    assert_eq!(sh.out(&["echo x > /arcane/system/account.txt"]), "jsh: this file is private\n");
    assert_eq!(sh.out(&["sort < /arcane/system/account.txt"]), "jsh: this file is private\n");
    assert_eq!(sh.out(&["search s /arcane/system/account.txt"]), "search: this file is private\n");
    assert_eq!(sh.out(&["ls |"]), "jsh: a command is missing next to |\n");
    assert_eq!(sh.out(&["echo a > b > c"]), "jsh: one > (or >>) and one <, each with one file, after the command\n");
    assert_eq!(sh.out(&["echo a >"]), "jsh: no file after >\n");
    assert_eq!(sh.out(&["ls b"]), "ls: not found: b\n");
}

#[test]
fn pipes_hold_so_much() {
    let mut sh = Sh::new();
    let big: Vec<u8> = (0..30000u32).flat_map(|i| format!("line {i}\n").into_bytes()).collect();
    sh.vol.write("/arcane/home/big.txt", &big).unwrap();
    assert_eq!(sh.out(&["wc -l big.txt"]), "  30000 big.txt\n");
    assert_eq!(sh.out(&["tail -n 1 big.txt"]), "line 29999\n");
    let out = sh.out(&["cat big.txt | tail -n 1"]);
    assert!(out.starts_with("jsh: more than 256 KiB went through |"), "{out}");
    assert_eq!(sh.out(&["sort big.txt"]), "sort: more than 256 KiB or 16384 lines\n");
    assert_eq!(sh.out(&["echo x | run hello"]), "run: an arcane program can't read from | or <\n");
    assert_eq!(sh.out(&["go hello > f.txt"]), "go: use run: go keeps nothing of what a program shows\n");
    assert!(matches!(sh.run("run hello | count").0, Effect::Run(_)));
}

#[test]
fn stars_stand_for_names() {
    let mut sh = Sh::new();
    sh.vol.write("/arcane/home/a.log", b"1\n").unwrap();
    sh.vol.write("/arcane/home/b.log", b"2\n").unwrap();
    sh.vol.write("/arcane/home/.hidden.log", b"3\n").unwrap();
    assert_eq!(sh.out(&["ls *.log"]), "a.log  b.log\n");
    assert_eq!(sh.out(&["cat *.log"]), "1\n2\n");
    assert_eq!(sh.out(&["ls .*.log"]), ".hidden.log\n");
    assert_eq!(sh.out(&["ls \"*.log\""]), "ls: not found: *.log\n");
    assert_eq!(sh.out(&["mkdir logs", "mv *.log logs", "ls logs"]), "a.log  b.log\n");
    assert_eq!(sh.out(&["del logs\\?.log", "ls logs"]), "(empty)\n");
    assert_eq!(sh.out(&["ls *.nothing"]), "ls: not found: *.nothing\n");
    assert_eq!(sh.out(&["grep \"*\" notes.txt"]), "");
    // Not the account file.
    sh.vol.write(crate::account::PATH, b"secret").unwrap();
    assert!(!sh.out(&["ls /arcane/system/*"]).contains("account"));
    assert_eq!(sh.out(&["cat /arcane/system/acc*"]), "cat: not found: /arcane/system/acc*\n");
    assert_eq!(sh.out(&["ls /arcane/system/account.txt", "ls /arcane/system/account.txt notes.txt"]), "ls: this file is private\n".repeat(2) + "notes.txt\n");
    // A name holding `\` is never a path out of its folder.
    sh.vol.make_folder("/arcane/home/d").unwrap();
    sh.vol.write("/arcane/home/d/x\\..\\..\\notes.txt", b"x").unwrap();
    assert_eq!(sh.out(&["cd d", "rm *", "cat ../notes.txt"]), "rm: not found: *\n".to_string() + &sh.out(&["cat /arcane/home/notes.txt"]));
}

#[test]
fn find_names() {
    let mut sh = Sh::new();
    sh.vol.write(crate::account::PATH, b"secret").unwrap();
    assert_eq!(sh.out(&["find /arcane/system -name \"*.txt\""]), "/arcane/system/about.txt\n/arcane/system/services/clock.txt\n/arcane/system/version.txt\n");
    assert_eq!(sh.out(&["cd /arcane", "find . -type d"]), ".\n./home\n./system\n./system/programs\n./system/services\n");
    assert!(!sh.out(&["find /"]).contains("account"));
    assert_eq!(sh.out(&["find nothing"]), "find: not found: nothing\n");
}

#[test]
fn variables_like_linux_and_windows() {
    let mut sh = Sh::new();
    sh.vol.write(crate::account::PATH, b"name=mika\n").unwrap();
    assert_eq!(sh.out(&["echo $HOME %USERPROFILE% ~/x $PWD"]), "/arcane/home /arcane/home /arcane/home/x /arcane/home\n");
    assert_eq!(sh.out(&["NAME=arcane", "echo hi $NAME, ${NAME}s"]), "hi arcane, arcanes\n");
    assert_eq!(sh.out(&["set greeting=good morning", "echo %GREETING%!"]), "good morning!\n");
    assert_eq!(sh.out(&["export P=\"a b\"", "make \"$P\"", "ls"]).contains("a b/"), true);
    assert_eq!(sh.out(&["echo '$NAME' %NONE% [$NONE]"]), "$NAME %NONE% []\n");
    assert_eq!(sh.out(&["unset NAME", "echo [$NAME]", "set greeting=", "echo %greeting%"]), "[]\n%greeting%\n");
    assert_eq!(sh.out(&["set"]), "HOME=/arcane/home\nPATH=/arcane/system/programs\nPWD=/arcane/home\nSHELL=jsh\nP=a b\n");
    assert_eq!(sh.out(&["cat nothing", "echo $?", "echo %ERRORLEVEL%"]), "cat: not found: nothing\n1\n0\n");
    // Values never become part of the line's own words.
    assert_eq!(sh.out(&["set X=\"a; rm -r /arcane/home\""]), "set: a value holds at most 127 characters, none of | & ; < > \\ or quotes\n");
    assert_eq!(sh.out(&["1X=a"]), "unknown command: 1X=a - type help\n");
    assert_eq!(sh.out(&["whoami", "hostname"]), "arcane\narcane\n");
    assert_eq!(sh.out(&["printenv HOME", "export P", "set NOPE"]), "/arcane/home\nP=a b\nset: no variable NOPE\n");
    assert_eq!(sh.out(&["X=system", "ls /arcane/$X", "!!"]), "about.txt  programs/  services/  version.txt\nls /arcane/$X\nabout.txt  programs/  services/  version.txt\n");
}

#[test]
fn back_again_and_the_line_before() {
    let mut sh = Sh::new();
    assert_eq!(sh.out(&["cd /arcane/system", "cd -", "cd -"]), "/arcane/home\n/arcane/system\n");
    assert_eq!(sh.out(&["echo hi", "!!"]), "hi\necho hi\nhi\n");
    // The line `!!` made is kept, so `!!` again runs it once more.
    assert_eq!(sh.out(&["echo hi", "!!", "!!"]), "hi\necho hi\nhi\necho hi\nhi\n");
    // `LANG=C ls` is not a variable holding "C ls"; Windows' `set` keeps spaces.
    assert_eq!(sh.out(&["LANG=C ls", "echo $LANG."]), "LANG: a value with spaces goes in quotes (NAME=\"a b\"); a command after NAME=value is not run yet\n.\n");
    assert_eq!(sh.out(&["set W=a b", "echo $W"]), "a b\n");
    // A folder on a stick named with `;` is never run as a command.
    sh.vol.make_folder("/arcane/home/a;b").unwrap();
    assert_eq!(sh.out(&["cd \"/arcane/home/a;b\"", "echo $PWD"]), "jsh: $PWD holds a sign the line would read as its own: type it instead\n");
    // Nor split into words: `x ..` would be `..`, the folder above.
    sh.vol.make_folder("/arcane/home/x ..").unwrap();
    assert_eq!(sh.out(&["cd \"/arcane/home/x ..\"", "cd /arcane", "rm -r $OLDPWD", "ls /arcane"]), "jsh: $OLDPWD holds a sign the line would read as its own: type it instead\nhome/  system/\n");
    assert_eq!(sh.run("date").0, Effect::Clock { date: true, time: true });
    assert_eq!(sh.run("time /t").0, Effect::Clock { date: false, time: true });
    assert_eq!(sh.run("date /t").0, Effect::Clock { date: true, time: false });
}

/// A stick of `room` bytes at `/arcane/usb/usb0`, for one test's thread, and
/// after how many looks Ctrl+C comes there (0: never).
#[derive(Default)]
struct Usb {
    files: std::collections::BTreeMap<String, Vec<u8>>,
    room: usize,
    changes: usize,
}

std::thread_local! {
    static USB: std::cell::RefCell<Option<Usb>> = const { std::cell::RefCell::new(None) };
    static STOP_IN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// What a program deletes on the stick, at which look.
    /// A program changes a file at this look.
    static TOUCH_IN: std::cell::Cell<Option<(usize, &'static str)>> = const { std::cell::Cell::new(None) };
    static GONE_IN: std::cell::Cell<Option<(usize, &'static str)>> = const { std::cell::Cell::new(None) };
}

fn with_usb<T>(path: &str, f: impl FnOnce(&mut Usb) -> T) -> Option<T> {
    USB.with_borrow_mut(|u| u.as_mut().filter(|_| fs::is_media(path)).map(f))
}

fn plug(room: usize) {
    static STICK: fs::Mounted = fs::Mounted {
        info: |p| {
            with_usb(p, |u| match u.files.get(p) {
                Some(f) => Ok(jfs::Info { kind: Kind::File, size: f.len() as u32 }),
                None if fs::is_mount(p) || u.files.keys().any(|k| k.starts_with(&format!("{p}/"))) => Ok(jfs::Info { kind: Kind::Folder, size: 0 }),
                None => Err(Error::NotFound),
            })
        },
        list: |p, f| with_usb(p, |u| {
            u.files.keys().filter_map(|k| k.strip_prefix(p)?.strip_prefix('/')).for_each(|n| f(n, false));
            Ok(())
        }),
        read: |p, at, buf| {
            with_usb(p, |u| {
                let f = u.files.get(p).ok_or(Error::NotFound)?;
                let left = &f[f.len().min(at as usize)..];
                let n = left.len().min(buf.len());
                buf[..n].copy_from_slice(&left[..n]);
                Ok(n)
            })
        },
        more: |_, _| {},
        change: |c| {
            use crate::fat::Change;
            with_usb(c.path(), |u| {
                u.changes += 1;
                let used: usize = u.files.values().map(Vec::len).sum();
                match c {
                    Change::Write(_, d) | Change::Append(_, d) if used + d.len() > u.room => return Err(Error::DiskFull),
                    Change::Write(p, d) => drop(u.files.insert(p.into(), d.to_vec())),
                    Change::Append(p, d) => u.files.entry(p.into()).or_default().extend_from_slice(d),
                    Change::Delete(p) => drop(u.files.remove(p).ok_or(Error::NotFound)?),
                    Change::Rename(a, _) if !u.files.contains_key(a) => return Err(Error::NotFound),
                    Change::Rename(_, b) if u.files.contains_key(b) => return Err(Error::Exists),
                    Change::Rename(a, b) => {
                        let d = u.files.remove(a).unwrap_or_default();
                        u.files.insert(b.into(), d);
                    }
                    _ => return Err(Error::Protected),
                }
                Ok(())
            })
        },
    };
    fs::set_mounted(&STICK);
    USB.set(Some(Usb { room, ..Usb::default() }));
}

fn on_usb(name: &str) -> Option<Vec<u8>> {
    USB.with_borrow(|u| u.as_ref().and_then(|u| u.files.get(&format!("/arcane/usb/usb0/{name}")).cloned()))
}

/// Ctrl+C comes at the `n`-th look, and stays until the line ends.
fn stop_in(n: usize) {
    static PAUSE: fs::Pause = fs::Pause(|| {
        LOOKS.set(LOOKS.get() + 1);
        if let Some((n, path)) = GONE_IN.get().filter(|g| g.0 == LOOKS.get()) {
            GONE_IN.set(None);
            USB.with_borrow_mut(|u| u.as_mut().unwrap().files.remove(path)).unwrap_or_else(|| panic!("no {path} at {n}"));
        }
        STOP_IN.get() != 0 && LOOKS.get() >= STOP_IN.get()
    });
    static PAUSE_AND_TOUCH: fs::Pause = fs::Pause(|| {
        if let Some((n, path)) = TOUCH_IN.get().filter(|g| g.0 == LOOKS.get() + 1) {
            TOUCH_IN.set(None);
            assert_ne!(n, 0);
            fs::touched(path);
        }
        (PAUSE.0)()
    });
    fs::set_pause(&PAUSE_AND_TOUCH);
    LOOKS.set(0);
    STOP_IN.set(n);
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| b'a' + (i / 7 % 26) as u8).collect()
}

#[test]
fn a_copy_on_the_disk_takes_no_room_and_is_its_own() {
    let mut s = Sh::new();
    let big = bytes(300_000);
    s.vol.write("/arcane/home/big", &big).unwrap();
    let used = s.vol.usage().used;
    assert_eq!(s.out(&["cp big big2", "cp big notes.txt", "touch none", "cp none none2"]), "");
    assert!(s.vol.usage().used <= used, "the sectors are shared, and those of the old notes.txt free");
    assert_eq!(s.out(&["add big2 more", "echo x > notes.txt", "rm big2", "ls"]), "big  none  none2  notes.txt  welcome.txt\n");
    let mut got = vec![0; 300_010];
    assert_eq!(s.vol.read("/arcane/home/big", 0, &mut got), Ok(300_000));
    assert!(got[..300_000] == big, "not changed through its copy");
}

#[test]
fn a_copy_of_a_folder_with_a_name_no_path_holds_says_so() {
    let mut s = Sh::new();
    plug(1 << 20);
    let put = |n: &str| USB.with_borrow_mut(|u| u.as_mut().unwrap().files.insert(format!("/arcane/usb/usb0/d/{n}"), vec![1]));
    put("a");
    assert_eq!(s.out(&["cp -r /arcane/usb/usb0/d all", "ls all"]), "a\n");
    put(&"\u{65E5}".repeat(90));
    let said = s.out(&["cp -r /arcane/usb/usb0/d more"]);
    assert!(said.contains("cp: ") && said.contains("too long"), "{said:?}");
}

#[test]
fn a_copy_to_a_stick_goes_in_large_pieces() {
    let mut s = Sh::new();
    plug(1 << 20);
    let big = bytes(300_000);
    s.vol.write("/arcane/home/big", &big).unwrap();
    assert_eq!(s.out(&["cp big /arcane/usb/usb0"]), "");
    assert!(on_usb("big") == Some(big.clone()));
    assert_eq!(USB.with_borrow(|u| u.as_ref().unwrap().changes), 5, "300000 bytes by 65536");
    assert_eq!(s.out(&["mv /arcane/usb/usb0/big back"]), "");
    assert_eq!(on_usb("big"), None);
    let mut got = vec![0; 300_010];
    assert_eq!(s.vol.read("/arcane/home/back", 0, &mut got), Ok(300_000));
    assert!(got[..300_000] == big);
}

#[test]
fn a_copy_that_fails_leaves_what_was_there() {
    let mut s = Sh::new();
    plug(200_000);
    s.vol.write("/arcane/home/big", &bytes(300_000)).unwrap();
    // One the user has: never taken for the copy's own.
    assert_eq!(s.out(&["echo mine > /arcane/usb/usb0/~copy1", "echo old > /arcane/usb/usb0/big"]), "");
    assert_eq!(s.out(&["cp big /arcane/usb/usb0"]), "cp: disk full\n");
    assert_eq!(s.out(&["cp big /arcane/usb/usb0/new", "mv big /arcane/usb/usb0/new"]), "cp: disk full\nmv: disk full\n");
    let names: Vec<String> = USB.with_borrow(|u| u.as_ref().unwrap().files.keys().cloned().collect());
    assert_eq!(names, ["/arcane/usb/usb0/big", "/arcane/usb/usb0/~copy1"]);
    assert_eq!((on_usb("big"), on_usb("~copy1")), (Some(b"old\n".to_vec()), Some(b"mine\n".to_vec())));
    assert!(s.vol.info("/arcane/home/big").is_ok());
    // One that fits replaces it.
    assert_eq!(s.out(&["cp notes.txt /arcane/usb/usb0/big"]), "");
    assert!(on_usb("big").unwrap().starts_with(include_bytes!("../../../root/arcane/home/notes.txt")));
}

#[test]
fn ctrl_c_stops_long_commands_and_their_line() {
    let mut s = Sh::new();
    plug(1 << 20);
    s.vol.write("/arcane/home/big", &bytes(300_000)).unwrap();
    let mut stopped = |n: usize, line: &str| {
        stop_in(n);
        let out = s.run(line).1;
        stop_in(0);
        assert!(out.ends_with("jsh: stopped\n") && !out.contains("not here"), "{line}: {}", &out[out.len().saturating_sub(100)..]);
        assert_eq!(s.run("echo $?").1, "1\n", "{line}");
        out.len()
    };
    assert!(stopped(3, "cat big; echo not here") < 10_000);
    for line in ["search zzz big", "count big", "last big", "sort big", "unique big", "first -n 9 big", "find /arcane"] {
        stopped(2, &format!("{line} || echo not here"));
    }
    // A copy leaves no part of the file, a move keeps the first one.
    stopped(3, "cp big /arcane/usb/usb0/part");
    stopped(3, "mv big /arcane/usb/usb0/part");
    assert_eq!(on_usb("part"), None);
    s.out(&["mkdir many", "cp notes.txt many/a", "cp notes.txt many/b", "cp notes.txt many/c"]);
    stop_in(4);
    s.run("rm -r many");
    stop_in(0);
    assert_eq!(s.out(&["ls many", "ls"]), "c\nbig  many/  notes.txt  welcome.txt\n");
    assert_eq!(s.out(&["rm -r many", "ls"]), "big  notes.txt  welcome.txt\n");
}

#[test]
fn a_file_deleted_while_it_is_copied_is_not_made_without_its_start() {
    let mut s = Sh::new();
    plug(1 << 20);
    s.vol.write("/arcane/home/big", &bytes(300_000)).unwrap();
    stop_in(0);
    GONE_IN.set(Some((2, "/arcane/usb/usb0/big")));
    assert_eq!(s.out(&["mv big /arcane/usb/usb0"]), "mv: not found: /arcane/usb/usb0/big\n");
    assert_eq!(on_usb("big"), None);
    assert_eq!(s.vol.info("/arcane/home/big").map(|i| i.size), Ok(300_000), "the first one is kept");
    // Exactly as many bytes as go at a time.
    s.vol.write("/arcane/home/even", &bytes(2 * COPY)).unwrap();
    assert_eq!(s.out(&["cp even /arcane/usb/usb0"]), "");
    assert!(on_usb("even") == Some(bytes(2 * COPY)));
}

#[test]
fn a_move_keeps_a_file_a_program_changes_meanwhile() {
    let mut s = Sh::new();
    plug(1 << 20);
    s.vol.write("/arcane/home/big", &bytes(300_000)).unwrap();
    stop_in(0);
    TOUCH_IN.set(Some((2, "/arcane/home/big")));
    assert_eq!(s.out(&["mv big /arcane/usb/usb0"]), "mv: /arcane/home/big was changed meanwhile: it is still there\n");
    assert!(s.vol.info("/arcane/home/big").is_ok() && on_usb("big").is_some());
    s.out(&["mkdir from", "cp big from/a", "cp big from/b"]);
    stop_in(0);
    TOUCH_IN.set(Some((3, "/arcane/home/other")));
    assert_eq!(s.out(&["mv big /arcane/usb/usb0/two"]), "", "another file");
    assert!(s.vol.info("/arcane/home/big").is_err());
}

#[test]
fn a_file_moved_from_a_stick_is_on_the_disk_before_the_stick_loses_it() {
    let mut s = Sh::new();
    plug(1 << 20);
    USB.with_borrow_mut(|u| u.as_mut().unwrap().files.insert("/arcane/usb/usb0/big".into(), bytes(300_000)));
    assert_eq!(s.out(&["mv /arcane/usb/usb0/big ."]), "");
    // Power is cut: only what the disk has counts.
    let mut sector = [0; jfs::SECTOR];
    let count = s.vol.disk().sectors();
    let mut raw = MemDisk::new(count as u32);
    for lba in 0..count {
        s.vol.disk().read(lba, &mut sector).unwrap();
        raw.write(lba, &sector).unwrap();
    }
    let again = Volume::mount(raw, jfs::Table::leaked(1024)).unwrap();
    assert_eq!(again.info("/arcane/home/big").map(|i| i.size), Ok(300_000));
}

#[test]
fn a_move_keeps_what_came_since_its_copy() {
    let mut s = Sh::new();
    s.out(&["mkdir from", "mkdir from/in", "echo a > from/in/a", "echo b > from/b", "mkdir to", "mkdir to/in", "echo a > to/in/a", "echo b > to/b"]);
    s.out(&["echo new > from/in/new"]);
    let path = |p| Path::from_str(p).unwrap();
    let (from, to) = (path("/arcane/home/from"), path("/arcane/home/to"));
    assert!(matches!(files::delete_tree(&from, Some(&to), &mut s.vol), Err(files::Failed::Changed(p)) if p == path("/arcane/home/from/in/new")));
    assert_eq!(s.out(&["cat from/in/new", "echo new > to/in/new"]), "new\n");
    assert!(files::delete_tree(&from, Some(&to), &mut s.vol).is_ok());
    assert_eq!(s.out(&["ls"]), "notes.txt  to/  welcome.txt\n");
}

#[test]
fn names_that_go_during_a_walk_hide_no_others() {
    let mut s = Sh::new();
    s.out(&["mkdir w", "mkdir w/b", "echo x > w/a", "echo x > w/b/x", "echo x > w/c", "echo x > w/d"]);
    let mut batch = files::Batch::new();
    let w = Path::from_str("/arcane/home/w").unwrap();
    batch.fill(&w, None, &mut s.vol).unwrap();
    assert_eq!((batch.get(0), batch.get(1)), (Some(("a", false)), Some(("b", true))));
    s.out(&["rm w/a"]);
    batch.fill(&w, Path::from_str("/arcane/home/w/b").as_ref(), &mut s.vol).unwrap();
    assert_eq!((batch.get(0), batch.get(1), batch.get(2)), (Some(("c", false)), Some(("d", false)), None));
    s.out(&["rm -r w/b"]);
    assert!(matches!(batch.fill(&w, Path::from_str("/arcane/home/w/b").as_ref(), &mut s.vol), Err(files::Failed::Changed(_))));
}

#[test]
fn it_speaks_the_language_chosen() {
    let mut sh = Sh::new();
    lang::set(1);
    assert_eq!(sh.out(&["cat nothing"]), "cat : introuvable : nothing\n");
    assert_eq!(sh.out(&["nonsense"]), "commande inconnue : nonsense - tapez help\n");
    assert_eq!(sh.out(&["cat"]), "usage : cat <fichier>\n");
    assert!(sh.out(&["help"]).starts_with("commandes :\n"));
    // The commands and what they keep stay the same.
    assert_eq!(sh.out(&["echo été > e.txt", "cat e.txt"]), "été\n");
    lang::set(3);
    assert_eq!(sh.out(&["cat nothing"]), "cat: nicht gefunden: nothing\n");
}
