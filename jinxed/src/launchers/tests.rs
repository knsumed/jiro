use super::*;

/// What a launcher's file says, with an icon of one colour.
pub(crate) fn file(name: &str, run: &str) -> String {
    let row = "ff102030".repeat(ICON) + "\n";
    format!("menu 1\nname {name}\nrun {run}\nopens text/plain\nicon\n{}", row.repeat(ICON))
}

/// Reloads from these (file name, text).
pub(crate) fn load(files: &[(&str, &str)]) {
    load_pinned("", files);
}

fn load_pinned(pinned: &str, files: &[(&str, &str)]) {
    reload(
        |id| id == pinned,
        |each| files.iter().for_each(|f| each(f.0)),
        |path, buf| {
            let name = path.strip_prefix("/arcane/menu/").unwrap();
            let text = files.iter().find(|f| f.0 == name)?.1.as_bytes();
            let n = text.len().min(buf.len());
            buf[..n].copy_from_slice(&text[..n]);
            Some(n)
        },
    );
}

/// Nor may one bear a name of the menu's own rows, as they are shown.
#[test]
fn the_menus_own_names_are_not_given() {
    let one = |name: &str| {
        load(&[("org.a.A", &file(name, "flat run org.a.A"))]);
        String::from(super::name(find("org.a.A").unwrap()).unwrap())
    };
    assert_eq!((one("Settings"), one("Alpha")), ("org.a.A".into(), "Alpha".into()));
    lang::set(1);
    let french = lang::tr("settings");
    let capital: String = french.chars().flat_map(char::to_uppercase).collect();
    let said = (one(french), one(&capital), one("Settings"));
    lang::set(0);
    assert_ne!(french, "settings");
    assert_eq!(said, ("org.a.A".into(), "org.a.A".into(), "org.a.A".into()));
}

#[test]
fn launchers_are_read_sorted_and_keep_their_places() {
    let b = file("Beta", "flat run org.b.B");
    let a = file("alpha", "flat run org.a.A  --new");
    load(&[("org.b.B", &b)]);
    let beta = find("org.b.B").unwrap();
    assert_eq!(run(beta), Some(("/arcane/system/programs/flat.jx", "run org.b.B")));
    assert_eq!(icon(beta).unwrap()[ICON * ICON - 1], 0xff102030);
    load(&[("org.a.A", &a), ("org.b.B", &b)]);
    assert_eq!(find("org.b.B"), Some(beta), "its place stays");
    let names: Vec<_> = order().iter().map(|&i| name(i).unwrap()).collect();
    assert_eq!(names, ["alpha", "Beta"]);
    load(&[("org.a.A", &a)]);
    assert_eq!((find("org.b.B"), name(beta), run(beta)), (None, None, None));
    assert_eq!(order().len(), 1);
}

/// With more files than places, what is on the taskbar or listed already
/// stays, wherever its file is in the folder.
#[test]
fn new_launchers_do_not_push_others_out() {
    let x = file("x", "flat run x");
    let names: Vec<_> = (0..FILES).map(|i| format!("org.n{i}")).collect();
    let mut all: Vec<_> = names.iter().map(|n| (n.as_str(), x.as_str())).collect();
    all.push(("org.last", &x));
    // At the start: from the taskbar's file.
    load_pinned("org.last", &all);
    assert_eq!(order().len(), MAX);
    let last = find("org.last").unwrap();
    load(&all);
    assert_eq!(find("org.last"), Some(last));
    // Files that are not launchers take no place.
    let notes: Vec<_> = (0..MAX).map(|i| format!("note{i}.txt")).collect();
    let mut all: Vec<_> = notes.iter().map(|n| (n.as_str(), "hello")).collect();
    all.push(("org.new", &x));
    load(&all);
    assert!(find("org.new").is_some() && order().len() == 1);
}

#[test]
fn a_window_belongs_to_the_launcher_its_program_was_started_from() {
    load(&[("org.a.A", &file("a", "flat run org.a.A")), ("org.a.AB", &file("b", "flat run org.a.AB"))]);
    let (a, ab) = (find("org.a.A").unwrap(), find("org.a.AB").unwrap());
    started("/arcane/system/programs/flat.jx", "run org.a.AB", 7);
    started("/arcane/system/programs/flat.jx", "run org.a.A /arcane/home/x.txt", 9);
    started("/arcane/system/programs/other.jx", "run org.a.A", 11);
    assert_eq!((of_group(7), of_group(9), of_group(11), of_group(0)), (Some(ab), Some(a), None, None));
    // Still so when its file is written again (an update).
    load(&[("org.a.A", &file("a2", "flat run org.a.A"))]);
    assert_eq!((of_group(9), of_group(7)), (Some(a), None));
}

#[test]
fn hostile_files_list_nothing() {
    let good = file("x", "flat run x");
    let icon_short = good.replacen("ff102030", "ff1020", 1);
    let icon_sign = good.replacen("ff102030", "+f102030", 1);
    let cut = &good[..good.len() - 400];
    let long = file("x", &format!("flat {}", "y".repeat(400)));
    let huge = format!("{good}{}", " ".repeat(FILE_MAX));
    let bad = [
        "", "menu 2\nname x\nrun x\n", "menu 1\nname x\n", "menu 1\nrun ../x\n", "menu 1\nrun /arcane/home/x\n", "menu 1\nrun x\x1b[1m y\n",
        icon_short.as_str(), icon_sign.as_str(), cut, long.as_str(), huge.as_str(), "menu 1\nrun x\nicon\n",
    ];
    for text in bad {
        load(&[("org.x", text)]);
        assert!(order().is_empty(), "{:?}", &text[..text.len().min(60)]);
    }
    for id in ["files", "..", ".hidden.x", "a b.c", "a/b.c", &format!("a.{}", "b".repeat(ID_MAX))] {
        assert!(!valid_id(id), "{id}");
    }
    // A name that would pass for arcane's own is not shown.
    load(&[("org.x", "menu 1\nname Settings\nrun x\n"), ("org.y", "menu 1\nrun y\nname a\u{202e}\x07b\n")]);
    assert_eq!((name(0), name(1)), (Some("org.x"), Some("org.y")));
    // More than fit, and names longer than their place.
    let many: Vec<_> = (0..MAX + 5).map(|i| (format!("org.n{i}"), format!("menu 1\nname {}\nrun x\n", "é".repeat(i + 1)))).collect();
    load(&many.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect::<Vec<_>>());
    assert_eq!(order().len(), MAX);
    assert!(order().iter().all(|&i| name(i).unwrap().len() <= NAME_MAX));
}
