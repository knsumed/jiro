//! What installed applications add to the arcane menu: a small file in
//! `/arcane/menu` for each `.desktop` file they export (`jinxed::launchers`
//! reads it), with its name in the user's language, its picture and the
//! types of files it opens. `run flat open NAME [FILE]` starts one as its
//! `.desktop` file says.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use jinxed::latin;
use jinxed::launchers::{valid_id, FOLDER, ICON};
use jinxed::region::{self, Region};

use crate::repo::{in_use, Host, FLAT};
use crate::run::value;

/// The user's languages, in the order of `region::LANGUAGES`: what
/// applications call it, and its locale.
const LANGUAGES: [(&str, &str); 5] =
    [("en", "C.UTF-8"), ("fr", "fr_FR.UTF-8"), ("es", "es_ES.UTF-8"), ("de", "de_DE.UTF-8"), ("ja", "ja_JP.UTF-8")];

/// The most types of files an entry keeps, in bytes: with the picture before
/// them it is no longer than jinxed and files read.
const TYPES: usize = 5 << 10;

/// The user's language (`fr`), and its locale.
pub fn language(host: &mut dyn Host) -> (&'static str, &'static str) {
    let r = Region::parse(&host.read(region::PATH).unwrap_or_default());
    LANGUAGES.get(r.language).copied().unwrap_or(LANGUAGES[0])
}

/// Can arcane's font show all of it?
pub fn shows(s: &str) -> bool {
    s.chars().all(|c| latin::code(c).is_some())
}

/// The `.desktop` files of application `id`, in the folder of its version.
fn exported(host: &mut dyn Host, id: &str, version: &str) -> Vec<String> {
    let all = host.list(&format!("{version}/export/share/applications")).unwrap_or_default();
    let its = |n: &str| n.strip_prefix(id).is_some_and(|r| r.is_empty() || r.starts_with(['.', '-', '_']));
    all.iter().filter_map(|n| n.strip_suffix(".desktop")).filter(|n| its(n) && valid_id(n)).map(String::from).collect()
}

fn version(host: &mut dyn Host, id: &str) -> Option<String> {
    let at = format!("{FLAT}/app/{id}");
    Some(format!("{at}/{}", &in_use(host, &at)?.0[..12]))
}

/// The application an entry of the menu is of.
pub fn owner(host: &mut dyn Host, entry: &str) -> Option<String> {
    let text = String::from_utf8(host.read(&format!("{FOLDER}/{entry}"))?).ok()?;
    text.lines().find_map(|l| l.strip_prefix("app ")).map(String::from)
}

/// Lists `id` in the menu as its version in use says; what an older one had
/// there goes. A menu that cannot be written does not undo an install.
pub fn write(host: &mut dyn Host, id: &str) {
    let Some(at) = version(host, id) else { return };
    let language = language(host).0;
    let mut kept = Vec::new();
    for entry in exported(host, id, &at) {
        let text = host.read(&format!("{at}/export/share/applications/{entry}.desktop"));
        let Some(text) = text.and_then(|t| listed(host, id, &entry, &at, language, &String::from_utf8_lossy(&t))) else { continue };
        let _ = host.make_folder(FOLDER);
        if host.write(&format!("{FOLDER}/{entry}"), text.as_bytes()) {
            kept.push(entry);
        }
    }
    forget(host, id, &kept);
}

/// Takes `id` out of the menu, but for the entries `kept`.
pub fn forget(host: &mut dyn Host, id: &str, kept: &[String]) {
    for entry in host.list(FOLDER).unwrap_or_default() {
        if !kept.contains(&entry) && owner(host, &entry).is_some_and(|o| o == id) {
            let _ = host.delete(&format!("{FOLDER}/{entry}"));
        }
    }
}

/// An entry's file; None: the application does not want to be listed.
fn listed(host: &mut dyn Host, id: &str, entry: &str, at: &str, language: &str, desktop: &str) -> Option<String> {
    let get = |key: &str| value(desktop, "Desktop Entry", key).filter(|v| !v.is_empty());
    let yes = |key| get(key) == Some("true");
    if get("Type") != Some("Application") || yes("NoDisplay") || yes("Hidden") || yes("Terminal") {
        return None;
    }
    let name = get(&format!("Name[{language}]")).filter(|n| shows(n)).or(get("Name")).unwrap_or(id);
    let mut out = format!("menu 1\napp {id}\nname {name}\nrun flat open {entry}\n");
    if let Some(px) = icon(host, id, get("Icon").unwrap_or(entry), at) {
        out.push_str("icon\n");
        for row in px.chunks_exact(ICON) {
            row.iter().for_each(|p| out.push_str(&format!("{p:08x}")));
            out.push('\n');
        }
    }
    let mut types = String::from("opens");
    for t in get("MimeType").unwrap_or("").split(';').map(str::trim).filter(|t| t.contains('/') && !t.contains(' ')) {
        if types.len() + t.len() < TYPES {
            types.push(' ');
            types.push_str(t);
        }
    }
    if types.contains(' ') {
        out.push_str(&types);
        out.push('\n');
    }
    Some(out)
}

/// The picture called `name`, for the menu. Applications whose own is a
/// drawing (SVG) come with PNG pictures of it too, made when they were
/// built for software catalogues: they show all of it, where arcane does
/// not know all of SVG.
fn icon(host: &mut dyn Host, id: &str, name: &str, at: &str) -> Option<Vec<u32>> {
    if name.contains('/') {
        return None;
    }
    // From the best to scale down.
    for size in ["48x48", "64x64", "128x128", "256x256", "32x32", "512x512", "24x24"] {
        for path in [
            format!("{at}/export/share/icons/hicolor/{size}/apps/{name}.png"),
            format!("{at}/files/share/app-info/icons/flatpak/{size}/{name}.png"),
            format!("{at}/files/share/app-info/icons/flatpak/{size}/{id}.png"),
        ] {
            if let Some(px) = host.read(&path).and_then(|png| scaled(&png, ICON)) {
                return Some(px);
            }
        }
    }
    if let Some(px) = host.read(&format!("{at}/export/share/icons/hicolor/scalable/apps/{name}.svg")).and_then(|svg| scaled(&svg, ICON)) {
        return Some(px);
    }
    // As the repository's list shows it, if store got that one.
    host.read(&format!("{}/{id}", crate::catalogue::ICONS)).and_then(|png| scaled(&png, ICON))
}

/// A picture made `n` x `n`, premultiplied.
pub fn scaled(file: &[u8], n: usize) -> Option<Vec<u32>> {
    use jinxed::image::{cover, decode, info_filling, over};
    let i = info_filling(file, n as u32, n as u32).ok().filter(|i| i.w <= 1024 && i.h <= 1024)?;
    let (mut scratch, mut px) = (alloc::vec![0; i.scratch], alloc::vec![0; (i.w * i.h) as usize]);
    decode(file, &i, &mut scratch, &mut px).ok()?;
    px.iter_mut().for_each(|p| *p = *p & 0xFF << 24 | over(*p, 0));
    let mut out = alloc::vec![0; n * n];
    cover(&px, i.w, i.h, &mut out, n as u32, n as u32);
    Some(out)
}

/// How `entry` starts: its application, the program in it (None: the one its
/// metadata names) and the arguments, `file` in its place.
pub fn how(host: &mut dyn Host, entry: &str, file: Option<&str>) -> Option<(String, Option<String>, Vec<String>)> {
    let id = owner(host, entry)?;
    let at = version(host, &id)?;
    let text = host.read(&format!("{at}/export/share/applications/{entry}.desktop"))?;
    let text = String::from_utf8_lossy(&text);
    let (command, args) = exec(value(&text, "Desktop Entry", "Exec").unwrap_or(""), &id, file);
    Some((id, command, args))
}

/// Reads an `Exec` line as Flatpak writes it: `/usr/bin/flatpak run
/// --command=NAME ... ID ARGUMENTS`, its codes (`%f`) and marks (`@@`) out.
pub fn exec(line: &str, id: &str, file: Option<&str>) -> (Option<String>, Vec<String>) {
    let mut words = split(line).into_iter();
    let mut command = None;
    let mut args = Vec::new();
    let mut file = file.map(String::from);
    if words.by_ref().take_while(|w| w != id).fold(false, |found, w| {
        command = w.strip_prefix("--command=").map(String::from).or(command.take());
        found || w == "run"
    }) {
        for w in words {
            match w.as_str() {
                "@@" | "@@u" => {}
                "%f" | "%F" | "%u" | "%U" => args.extend(file.take()),
                "%i" | "%c" | "%k" => {}
                _ => args.push(w.replace("%%", "%")),
            }
        }
    }
    args.extend(file);
    (command, args)
}

/// Words between spaces; `"` keeps spaces, `\` the character after it.
fn split(line: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted) = (Vec::new(), None::<String>, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' => word.get_or_insert_default().extend(chars.next()),
            ' ' if !quoted => out.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}
