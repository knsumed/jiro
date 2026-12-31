//! `run flat run ID`: starts an installed application, kept apart from the
//! rest of arcane by jinxed (`jinxed::linux::view`). It sees its own files as
//! `/app`, its runtime as `/usr`, a folder of its own as the rest, and of
//! the user's files only what its metadata asks for, and those named on the
//! line.
//!
//! Its folder, `/arcane/flat/data/ID`, stays when the application is removed.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use desk::make_folders;
use jinxed::launchers::BROWSER;
use desk::serve::{serve, App};
use jrt::sys;

use crate::menu;
use crate::repo::{self, folders, in_use, Host, FLAT};
use crate::wants;

pub const HOME: &str = "/arcane/home";
pub const STICKS: &str = "/arcane/usb";
/// `flatpak-spawn` asks Flatpak's service on D-Bus to start a program kept
/// further apart (GNOME's image loaders, which come as programs). There is
/// no service here: it runs in the application's own place.
const SPAWN: &str = "#!/bin/sh
while [ \"${1#--}\" != \"$1\" ]; do shift; done
exec \"$@\"
";

type Done<T> = Result<T, String>;

/// The value of `key` in a section of a metadata file.
pub fn value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    pairs(text, section).find(|(k, _)| *k == key).map(|(_, v)| v)
}

fn pairs<'a>(text: &'a str, section: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut on = false;
    let section = String::from(section);
    text.lines().filter_map(move |l| {
        if let Some(name) = l.strip_prefix('[') {
            on = name.trim_end().strip_suffix(']') == Some(section.as_str());
        }
        l.split_once('=').filter(|_| on).map(|(k, v)| (k.trim(), v.trim()))
    })
}

/// The translations that go with an application or a runtime (`name`, as
/// the repository calls it): their name there, and the folder of `name`'s
/// files each language's folder goes in.
pub fn locales<'a>(name: &str, metadata: &'a str) -> Vec<(String, &'a str)> {
    let sections = metadata.lines().filter_map(|l| l.strip_prefix("[Extension ")?.trim_end().strip_suffix(']'));
    let branch = name.rsplit('/').next().unwrap_or("");
    let each = |s: &&'a str| {
        let section = format!("Extension {s}");
        let folder = value(metadata, &section, "directory").filter(|d| !d.split('/').any(|n| matches!(n, "" | "." | "..")) && !d.contains('\t'))?;
        Some((format!("runtime/{s}/x86_64/{}", value(metadata, &section, "version").unwrap_or(branch)), folder))
    };
    sections.filter(|s| s.ends_with(".Locale")).filter_map(|s| each(&s)).collect()
}

pub fn has(list: &str, what: &str) -> bool {
    list.split(';').any(|w| w == what)
}

/// An installed application by its whole name, or by the last part of it
/// (`mousepad`).
fn called(host: &mut dyn Host, id: &str) -> Option<String> {
    let mut all = folders(host, &format!("{FLAT}/app"));
    all.retain(|a| in_use(host, &format!("{FLAT}/app/{a}")).is_some());
    let like = |a: &&String| a.rsplit('.').next().is_some_and(|l| l.eq_ignore_ascii_case(id));
    if let Some(a) = all.iter().find(|a| *a == id) {
        return Some(a.clone());
    }
    let mut like = all.iter().filter(like);
    like.next().filter(|_| like.next().is_none()).cloned()
}

/// The folder of the version in use in `folder`, and its metadata.
pub fn version(host: &mut dyn Host, folder: &str) -> Option<(String, String)> {
    let at = format!("{folder}/{}", &in_use(host, folder)?.0[..12]);
    let metadata = String::from_utf8(host.read(&format!("{at}/metadata"))?).ok()?;
    Some((at, metadata))
}

/// The user's folders the application asks for, as `(folder, it may write)`.
pub fn asked(filesystems: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for f in filesystems.split(';') {
        let (name, how) = f.split_once(':').unwrap_or((f, "rw"));
        let to = match name {
            "home" => HOME.into(),
            "host" => {
                out.push((STICKS.into(), how != "ro"));
                HOME.into()
            }
            _ => {
                let (top, rest) = name.split_once('/').map_or((name, ""), |(t, r)| (t, r));
                let top = match top {
                    "~" => "",
                    "xdg-desktop" => "/desktop",
                    "xdg-documents" => "/documents",
                    "xdg-download" => "/downloads",
                    "xdg-music" => "/music",
                    "xdg-pictures" => "/pictures",
                    "xdg-videos" => "/videos",
                    // The rest is not something arcane has.
                    _ => continue,
                };
                if rest.split('/').any(|n| n == "..") {
                    continue;
                }
                format!("{HOME}{top}/{rest}").trim_end_matches('/').into()
            }
        };
        out.push((to, how != "ro"));
    }
    out
}

/// Starts what `plan` says, and answers for the desktop until all of it
/// ended; its exit code, None if it did not start.
pub fn start(plan: &str) -> Option<i64> {
    // Its own folder has its name; what it says of itself is not shown.
    let root = plan.lines().next()?.strip_prefix("root\t")?;
    let id = root.rsplit('/').next()?;
    if sys::alone() && sys::unused(FLAT) {
        // Questions of one that was stopped.
        for f in sys::list(FLAT).unwrap_or_default().iter().filter(|f| f.starts_with("ask-")) {
            let _ = sys::delete(&format!("{FLAT}/{f}"));
        }
    }
    let task = sys::run_apart(plan)?;
    let net = plan.lines().any(|l| l == "net");
    serve(&App { id: id.into(), root: Some(root.into()), questions: format!("{FLAT}/ask-{task}-"), net });
    Some(sys::wait(task))
}

/// The first profile of Zen, with arcane's look, in its folder.
fn zen(host: &mut dyn Host, folder: &str) -> Done<()> {
    if host.read(&format!("{folder}/profiles.ini")).is_some() {
        return Ok(());
    }
    make_folders(&format!("{folder}/arcane/chrome"), |p| host.make_folder(p))?;
    let files: [(&str, &[u8]); 3] = [
        ("arcane/user.js", include_bytes!("zen/user.js")),
        ("arcane/chrome/userChrome.css", include_bytes!("zen/userChrome.css")),
        // Last: with it, all of it is there.
        ("profiles.ini", b"[Profile0]\nName=arcane\nIsRelative=1\nPath=arcane\nDefault=1\n\n[General]\nStartWithLastProfile=1\nVersion=2\n"),
    ];
    match files.iter().all(|(name, text)| host.write(&format!("{folder}/{name}"), text)) {
        true => Ok(()),
        false => Err(t!("the disk is full").into()),
    }
}

/// Gets `id` ready to start, and says how: what jinxed reads
/// (`jrt::sys::run_apart`). `full` gives a file's whole path.
pub fn plan(host: &mut dyn Host, id: &str, args: &[&str], full: &dyn Fn(&str) -> Option<String>) -> Done<String> {
    plan_of(host, id, None, args, full)
}

/// The same for `entry` of the menu, with the `file` the user chose. Of what
/// its `.desktop` file says nothing else is shown to it, though it may name
/// a file: its author wrote that, not the user.
pub fn plan_open(host: &mut dyn Host, entry: &str, file: Option<&str>, full: &dyn Fn(&str) -> Option<String>) -> Done<String> {
    let (id, command, args) = menu::how(host, entry, file).ok_or_else(|| text!("{} is not in the arcane menu", entry))?;
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    plan_of(host, &id, command.as_deref(), &args, &|a| full(a).filter(|_| file == Some(a)))
}

/// `command`: another of its programs than the one its metadata names.
fn plan_of(host: &mut dyn Host, id: &str, command: Option<&str>, args: &[&str], full: &dyn Fn(&str) -> Option<String>) -> Done<String> {
    let id = called(host, id).ok_or_else(|| text!("{} is not installed: try 'run flat list'", id))?;
    let damaged = || text!("{} is damaged: remove it, then install it again", id);
    let (app, its) = version(host, &format!("{FLAT}/app/{id}")).ok_or_else(damaged)?;
    let name = repo::runtime_of(&its).ok_or_else(damaged)?;
    let (runtime, base) = repo::folder(&name).and_then(|f| version(host, &f)).ok_or_else(damaged)?;
    let context = |key| value(&its, "Context", key).unwrap_or("");
    let sockets = context("sockets");
    if let Some(why) = wants::cannot_run(&its) {
        return Err(text!("{} does not start: {}", id, why));
    }

    // Its folder, and what programs look for in it.
    let root = format!("{FLAT}/data/{id}");
    for f in ["app", "usr", "tmp", "etc", "run/host", "dev/shm", "run/user/1000", "var/data", "var/config", "var/cache", "var/state", "var/tmp", "arcane/home"] {
        make_folders(&format!("{root}/{f}"), |p| host.make_folder(p))?;
    }
    make_folders(&format!("{root}/run/user/1000/app/{id}"), |p| host.make_folder(p))?;
    // Where jinxed keeps a deleted file that is still open.
    make_folders("/arcane/linux/tmp", |p| host.make_folder(p))?;
    for name in ["bin", "lib", "lib64", "sbin"] {
        let _ = host.make_link(&format!("{root}/{name}"), &format!("usr/{name}"));
    }
    for name in host.list(&format!("{runtime}/files/etc")).unwrap_or_default() {
        let name = name.trim_end_matches('/');
        let _ = host.make_link(&format!("{root}/etc/{name}"), &format!("/usr/etc/{name}"));
    }
    let net = has(context("shared"), "network");
    let info = format!(
        "[Application]\nname={id}\nruntime={name}\n\n[Instance]\napp-path=/app\nruntime-path=/usr\nflatpak-version=1.16.0\n\n[Context]\nshared={}\nsockets={sockets}\nfilesystems={}\n",
        context("shared"),
        context("filesystems")
    );
    let files = [
        (".flatpak-info", info.as_str()),
        (".flatpak-spawn", SPAWN),
        ("etc/passwd", "arcane:x:1000:1000:arcane:/arcane/home:/bin/sh\n"),
        ("etc/group", "arcane:x:1000:\n"),
        // The runtime reads the system's fonts from what this names: none.
        ("run/host/font-dirs.xml", "<?xml version=\"1.0\"?>\n<fontconfig/>\n"),
        ("etc/machine-id", "6a69726f6a69726f6a69726f6a69726f\n"),
    ];
    for (name, text) in files {
        if !host.write(&format!("{root}/{name}"), text.as_bytes()) {
            return Err(t!("the disk is full").into());
        }
    }

    // GTK 3 does not read the portal's colour scheme. The application may
    // have changed this since.
    let gtk = format!("{root}/var/config/gtk-3.0");
    make_folders(&gtk, |p| host.make_folder(p))?;
    if host.read(&format!("{gtk}/settings.ini")).is_none() {
        host.write(&format!("{gtk}/settings.ini"), b"[Settings]\ngtk-application-prefer-dark-theme=1\n");
    }

    if id == BROWSER {
        zen(host, &format!("{root}/var/config/zen"))?;
    }

    // Where the user's folders are: by default they have a capital, and what
    // is saved there would only be the application's.
    let dirs: String = ["desktop", "documents", "downloads", "music", "pictures", "videos"]
        .iter()
        .map(|d| format!("XDG_{}_DIR=\"$HOME/{d}\"\n", if *d == "downloads" { "DOWNLOAD".into() } else { d.to_uppercase() }))
        .collect();
    host.write(&format!("{root}/var/config/user-dirs.dirs"), dirs.as_bytes());

    // The folders a thing shown is in are there too: a program looks at them,
    // and saves by way of a new file beside the old one.
    let around = |host: &mut dyn Host, path: &str| {
        let _ = make_folders(&format!("{root}{}", path.rsplit_once('/').map_or("", |(up, _)| up)), |p| host.make_folder(p));
    };
    let mut out = format!("root\t{root}\nsee\t/app\t{app}/files\nsee\t/usr\t{runtime}/files\nsee\t/usr/bin/flatpak-spawn\t{root}/.flatpak-spawn\n");
    let (language, locale) = menu::language(host);
    let mut spoken = false;
    let its_ref = format!("app/{id}/x86_64/stable");
    for (of, metadata, place) in [(&name, &base, "/usr"), (&its_ref, &its, "/app")] {
        for (extension, folder) in locales(of, metadata) {
            let at = repo::folder(&extension).and_then(|f| version(host, &f)).map(|(at, _)| format!("{at}/files/{language}"));
            if let Some(at) = at.filter(|at| host.list(at).is_some_and(|l| !l.is_empty())) {
                out.push_str(&format!("see\t{place}/{folder}/{language}\t{at}\n"));
                spoken |= place == "/usr";
            }
        }
    }
    let mut line = |parts: &[&str]| {
        out.push_str(&parts.join("\t"));
        out.push('\n');
    };
    if net {
        line(&["net"]);
    }
    // As Flatpak: who may use PulseAudio may use the sound card.
    if has(sockets, "pulseaudio") || has(context("devices"), "all") {
        line(&["sound"]);
    }
    if has(context("devices"), "all") {
        line(&["camera"]);
    }
    if has(context("devices"), "all") || has(context("devices"), "input") {
        // Gamepads.
        line(&["see", "/dev/input", "/arcane/linux/dev/input"]);
    }
    line(&["bus"]);
    if has(sockets, "wayland") {
        line(&["see", "/run/user/1000/wayland-0", "/arcane/run/wayland-0"]);
    }
    let mut open = Vec::new();
    for (folder, write) in asked(context("filesystems")) {
        if host.list(&folder).is_some() {
            around(host, &folder);
            line(&[if write { "open" } else { "see" }, &folder, &folder]);
            open.push(folder);
        }
    }
    let command = command.or(value(&its, "Application", "command")).ok_or_else(damaged)?;
    let places = [String::from("/app/bin"), "/usr/bin".into()];
    let command = match command.starts_with('/') {
        true => command.into(),
        false => {
            let real = [format!("{app}/files/bin"), format!("{runtime}/files/bin")];
            let at = (0..2).find(|&i| host.list(&real[i]).is_some_and(|l| l.iter().any(|n| n == command))).ok_or_else(damaged)?;
            format!("{}/{command}", places[at])
        }
    };
    line(&["run", &command]);
    for a in args {
        // A file is named by its whole path, and shown to it.
        let Some(path) = full(a) else {
            line(&["arg", a]);
            continue;
        };
        if !open.iter().any(|o| path.strip_prefix(o.as_str()).is_some_and(|r| r.starts_with('/'))) {
            around(host, &path);
            line(&["file", &path, &path]);
        }
        line(&["arg", &path]);
    }
    // The application's own come last: they win.
    let env = [
        ("HOME", HOME),
        ("USER", "arcane"),
        ("LOGNAME", "arcane"),
        ("SHELL", "/bin/sh"),
        // With no such locale, programs would not even know UTF-8.
        ("LANG", if spoken { locale } else { "C.UTF-8" }),
        ("PATH", "/app/bin:/usr/bin"),
        ("LD_LIBRARY_PATH", "/app/lib"),
        ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
        ("WAYLAND_DISPLAY", "wayland-0"),
        ("XDG_SESSION_TYPE", "wayland"),
        ("XDG_DATA_HOME", "/var/data"),
        ("XDG_CONFIG_HOME", "/var/config"),
        ("XDG_CACHE_HOME", "/var/cache"),
        ("XDG_STATE_HOME", "/var/state"),
        ("XDG_DATA_DIRS", "/app/share:/usr/share"),
        ("XDG_CONFIG_DIRS", "/app/etc/xdg:/etc/xdg"),
        ("container", "flatpak"),
        ("FLATPAK_ID", id.as_str()),
    ];
    let mut all: Vec<(&str, &str)> = env.into();
    if language != "en" {
        // The name alone still serves GLib, KDE and others.
        all.push(("LANGUAGE", language));
    }
    if id == BROWSER {
        // Its profile is the one made here.
        all.push(("MOZ_LEGACY_PROFILES", "1"));
    }
    for (k, v) in pairs(&base, "Environment").chain(pairs(&its, "Environment")) {
        all.retain(|(name, _)| *name != k);
        all.push((k, v));
    }
    for (k, v) in all.iter().filter(|(_, v)| !v.is_empty()) {
        line(&["env", &format!("{k}={v}")]);
    }
    Ok(out)
}
