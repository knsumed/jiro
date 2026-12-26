//! The settings window on the desktop: jinxed::settings draws it and says
//! what a click changes; here the change is made, saved, and shown.
//! Also the wallpaper picture: read, decoded and scaled to the screen; and
//! arcane's own pictures, unpacked and dithered once at the screen's size.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::account;
use jinxed::appearance::{self, Front, Look, Wall, PICTURES};
use jinxed::desktop::dither;
use jinxed::desktop::draw::liquid::{Kit, ICONS, ICON_NAMES, KEPT, PICTURE};
use jinxed::desktop::draw::Backdrop;
use jinxed::desktop::{Kind, Owner};
use jinxed::fs::Path;
use jinxed::gfx::{Canvas, Color, Rect};
use jinxed::glass::{self, Icon, ICON, ICON_FILE};
use jinxed::image;
use jinxed::keyboard::Key;
use jinxed::memory::PAGE;
use jinxed::printers::{self, Printer, Printers};
use jinxed::mouse::gestures::Taste;
use jinxed::settings::password::Ask;
use jinxed::storage::health::Health;
use lang::key;
use jinxed::settings::{self, Driver, Effect, Facts, Name, Open, Printing, Section, Service, Settings, View, MAX_OPEN, MAX_PICTURES, MAX_SERVICES, NAME_MAX};

use super::{act, Ui};
use crate::netdev::stack_now;
use crate::xhci::wifi;
use crate::{arch, disk, hajime, process, rtc, sched, sound};

/// The largest picture file read (bytes).
const PICTURE_FILE_MAX: u32 = 24 << 20;

/// What jinxed found at boot, for the drivers and about pages.
#[derive(Clone, Copy)]
pub struct Hardware {
    pub uefi: bool,
    pub ps2_mouse: bool,
    pub usb: bool,
    pub usb_mice: u32,
    /// The disk's driver ("ATA", "AHCI", "NVMe"); "" with no disk.
    pub disk_driver: &'static str,
    pub sound: bool,
    /// Where the files are: "sata0", "nvme0, partition 2", "in memory".
    pub disk: &'static str,
    /// The account's name ("" with none).
    pub user: Name,
}

static mut HARDWARE: Hardware =
    Hardware { uefi: false, ps2_mouse: false, usb: false, usb_mice: 0, disk_driver: "", sound: false, disk: "in memory", user: Name::EMPTY };

/// Called once at boot, when the devices are known.
pub fn set_hardware(h: Hardware) {
    unsafe { HARDWARE = h };
}

fn hardware() -> Hardware {
    unsafe { HARDWARE }
}

pub struct Prefs {
    pub win: Option<u32>,
    pub s: Settings,
    pub look: Look,
    pub muted: bool,
    /// The volume before mute.
    pub before: u8,
    pictures: [Name; MAX_PICTURES],
    n_pictures: usize,
    note: Option<&'static str>,
    printers: Printers,
    /// The screen-sized picture: (address, pages), and its size.
    picture: Option<(u64, u64)>,
    picture_size: (i32, i32),
    /// The screen-sized copy of arcane's dithered picture.
    backdrop: Option<(u64, u64)>,
    /// What the glass look works in: a screen-sized place too.
    glass: Option<(u64, u64)>,
}

impl Prefs {
    pub const fn new() -> Prefs {
        Prefs {
            win: None,
            s: Settings::new(),
            look: Look::new(),
            muted: false,
            before: 70,
            pictures: [Name::EMPTY; MAX_PICTURES],
            n_pictures: 0,
            note: None,
            printers: Printers::NONE,
            picture: None,
            picture_size: (0, 0),
            backdrop: None,
            glass: None,
        }
    }
}

/// At boot: the look of appearance.txt (the picture too, if it is one).
pub fn init(ui: &mut Ui) {
    let mut text = [0u8; printers::FILE_MAX];
    let n = disk::files().read(printers::PATH, 0, &mut text).unwrap_or(0);
    ui.prefs.printers = Printers::parse(&text[..n]);
    let mut text = [0u8; appearance::FILE_MAX];
    let n = disk::files().read(appearance::PATH, 0, &mut text).unwrap_or(0);
    let look = Look::parse(&text[..n]);
    ui.prefs.look = look;
    appearance::set_accent(look.accent);
    appearance::set_wall(look.wall);
    appearance::set_front(look.login);
    // Before what is as large as the screen is taken.
    if let Some((w, h)) = look.screen.filter(|s| crate::fb::modes().as_slice().contains(s)) {
        let _ = super::size::change(ui, w as i32, h as i32);
    }
    if look.glass {
        match load_kit(ui) {
            Ok(()) => ui.desktop.restyle(true),
            Err(why) => {
                let _ = writeln!(crate::serial::Serial, "glass: {}", why);
            }
        }
    }
    unpack_pictures(ui);
    if look.wall == Wall::Picture {
        let mut path = [0u8; appearance::PICTURE_MAX];
        let p = look.picture();
        path[..p.len()].copy_from_slice(p.as_bytes());
        let p = core::str::from_utf8(&path[..p.len()]).unwrap_or("");
        if let Err(why) = load_picture(ui, p) {
            log_picture(p, why);
            appearance::set_wall(Wall::Arcane);
        }
    }
    backdrop(ui);
}

/// The icons and the room the glass look needs, kept for good.
fn load_kit(ui: &mut Ui) -> Result<(), &'static str> {
    if ui.assets.kit.is_some() {
        return Ok(());
    }
    let no_room = "not enough memory for the glass look";
    let (w, h) = (jinxed::desktop::w(), jinxed::desktop::h());
    let one = ICON * ICON;
    let all = ICON_NAMES.len() * one;
    let room = Frames::take(glass_len(w, h) as u64 * 4).ok_or(no_room)?;
    let frames = Frames::take(all as u64 * 4).ok_or(no_room)?;
    let file = Frames::take(ICON_FILE as u64 + 1).ok_or(no_room)?;
    let mut rest = frames.colours(all);
    let mut icons = [None; ICON_NAMES.len()];
    for (icon, name) in icons.iter_mut().zip(ICON_NAMES) {
        let mut path = [0u8; 64];
        let mut p = PathBuf { b: &mut path, n: 0 };
        let _ = write!(p, "{}{}.icon", ICONS, name);
        let n = p.n;
        // One byte more than an icon has: a longer file is not one.
        let bytes = file.bytes(ICON_FILE + 1);
        let got = disk::files().read(core::str::from_utf8(&path[..n]).unwrap_or(""), 0, bytes).unwrap_or(0);
        let (px, after) = rest.split_at_mut(one);
        rest = after;
        *icon = Some(Icon::read(&bytes[..got], px).ok_or("an icon in /arcane/system/icons is missing or damaged")?);
    }
    let icons = icons.map(|i| i.unwrap_or_else(|| unreachable!()));
    let (scratch, kept) = room.colours(glass_len(w, h)).split_at_mut(glass::scratch_len(w, h));
    ui.assets.kit = Some(Kit::new(icons, scratch, kept));
    ui.prefs.glass = Some(room.keep());
    frames.keep();
    Ok(())
}

/// The pixels the glass look works in, on a screen of `w` x `h`.
fn glass_len(w: i32, h: i32) -> usize {
    glass::scratch_len(w, h) + KEPT * (w * h) as usize
}

/// All that is as large as the screen, for one of another size: taken before
/// anything changes. The places are empty where there was nothing.
pub(super) struct Room {
    glass: Option<Frames>,
    picture: Option<Frames>,
    backdrop: Option<Frames>,
}

impl Room {
    pub fn take(ui: &Ui, w: i32, h: i32) -> Result<Room, &'static str> {
        let p = &ui.prefs;
        let like = |old: Option<(u64, u64)>, n: usize| match old {
            Some(_) => Frames::take(n as u64 * 4).map(Some).ok_or(key!("not enough memory for that size")),
            None => Ok(None),
        };
        let n = (w * h) as usize;
        Ok(Room { glass: like(p.glass, glass_len(w, h))?, picture: like(p.picture, n)?, backdrop: like(p.backdrop, n)? })
    }
}

/// The screen has another size: what was as large as the old one goes.
pub(super) fn resized(ui: &mut Ui, room: Room) {
    let (w, h) = jinxed::desktop::size();
    let n = (w * h) as usize;
    if let (Some(new), Some(kit)) = (room.glass, &mut ui.assets.kit) {
        let (scratch, kept) = new.colours(glass_len(w, h)).split_at_mut(glass::scratch_len(w, h));
        kit.set_room(scratch, kept);
        drop(ui.prefs.glass.replace(new.keep()).map(Frames::of));
    }
    ui.assets.backdrop = None;
    if let Some(new) = room.backdrop {
        drop(ui.prefs.backdrop.replace(new.keep()).map(Frames::of));
    }
    if let Some(new) = room.picture {
        let mut path = [0u8; appearance::PICTURE_MAX];
        let p = ui.prefs.look.picture();
        path[..p.len()].copy_from_slice(p.as_bytes());
        let path = core::str::from_utf8(&path[..p.len()]).unwrap_or("");
        // Its file may be gone, or memory short: what showed is stretched.
        if let (Err(why), Some(old)) = (decode(path, new.colours(n)), ui.assets.picture) {
            log_picture(path, why);
            let (ow, oh) = ui.prefs.picture_size;
            image::cover(old, ow as u32, oh as u32, new.colours(n), w as u32, h as u32);
        }
        ui.assets.picture = ui.assets.picture.map(|_| &*new.colours(n));
        ui.prefs.picture_size = (w, h);
        drop(ui.prefs.picture.replace(new.keep()).map(Frames::of));
    }
    backdrop(ui);
}

/// The size the user keeps: for the next start too.
pub(super) fn keep_size(ui: &mut Ui, size: (u16, u16)) {
    let mut look = ui.prefs.look;
    look.screen = Some(size);
    set_look(ui, look);
    redraw(ui);
}

/// Says why something did not happen, in the settings' window.
pub(super) fn note(ui: &mut Ui, why: &'static str) {
    ui.prefs.note = Some(why);
    redraw(ui);
}

/// arcane's own pictures, unpacked into frames kept for good.
fn unpack_pictures(ui: &mut Ui) {
    let ((lw, lh), (ww, wh)) = (dither::size(dither::LOGIN), dither::size(dither::WALL));
    let Some(f) = Frames::take((lw * lh + ww * wh) as u64) else { return };
    let f = core::mem::ManuallyDrop::new(f);
    let (login, wall) = f.bytes(lw * lh + ww * wh).split_at_mut(lw * lh);
    ui.assets.login_grey = dither::unpack(dither::LOGIN, login);
    ui.assets.wall_grey = dither::unpack(dither::WALL, wall);
}

/// Dithers the picture the screen shows (the login's, or the arcane
/// wallpaper) once into its screen-sized copy, in the accent now.
pub fn backdrop(ui: &mut Ui) {
    let glass = appearance::glass();
    if glass && ui.assets.backdrop.is_some_and(|b| b.smooth) {
        return;
    }
    ui.assets.backdrop = None;
    let login = matches!(ui.gate, Some(super::Gate::Login(..)));
    let shown = if login { appearance::front() == Front::Arcane } else { appearance::wall() == Wall::Arcane };
    if !shown {
        return;
    }
    let (sw, sh) = (jinxed::desktop::w(), jinxed::desktop::h());
    let n = sw as usize * sh as usize;
    let f = match ui.prefs.backdrop {
        Some((at, pages)) => Frames { at, pages },
        None => match Frames::take(n as u64 * 4) {
            Some(f) => {
                ui.prefs.backdrop = Some((f.at, f.pages));
                f
            }
            None => return,
        },
    };
    let f = core::mem::ManuallyDrop::new(f);
    if glass {
        match decode(PICTURE, f.colours(n)) {
            Ok(()) => {
                ui.assets.backdrop = Some(Backdrop { login, accent: appearance::accent(), smooth: true, px: f.colours(n) });
                return;
            }
            Err(why) => log_picture(PICTURE, why),
        }
    }
    let mut c = Canvas::new(f.colours(n), sw as usize, sh as usize);
    if login {
        jinxed::login::backdrop(&mut c, &ui.assets);
    } else {
        jinxed::desktop::draw::paint_wall(&mut c, &ui.assets, Wall::Arcane, Rect::new(0, 0, sw, sh));
    }
    ui.assets.backdrop = Some(Backdrop { login, accent: appearance::accent(), smooth: false, px: f.colours(n) });
}

fn log_picture(path: &str, why: &str) {
    let mut log = crate::serial::Serial;
    let _ = writeln!(log, "wallpaper: {}: {}", path, why);
}

/// Opens the window at `section` (or brings it up).
pub fn open(ui: &mut Ui, section: Option<Section>) {
    if let Some(s) = section {
        ui.prefs.s.open(s);
        if s == Section::Printers {
            find_printers();
        }
    }
    ui.prefs.note = None;
    find_pictures(ui);
    match ui.prefs.win {
        Some(id) => {
            ui.desktop.raise(id);
            redraw(ui);
        }
        None => {
            ui.prefs.win = ui.desktop.add(Owner::Jyu, Kind::Settings, "settings", settings::W, settings::H);
            crate::serial::write_str("settings: open\n");
        }
    }
}

pub fn closed(ui: &mut Ui, id: u32) -> bool {
    if ui.prefs.win != Some(id) {
        return false;
    }
    ui.desktop.remove(id);
    ui.prefs.win = None;
    ui.prefs.s.password.done("");
    ui.prefs.s.wifi.clear();
    true
}

/// Each second: the networks near come and go.
pub fn each_second(ui: &mut Ui) {
    if matches!(ui.prefs.s.section, Section::WiFi | Section::Printers) {
        redraw(ui);
    }
}

fn redraw(ui: &mut Ui) {
    if let Some(id) = ui.prefs.win {
        ui.desktop.content_changed(id, Rect::new(0, 0, settings::W, settings::H));
    }
}

/// The keys go to the password field of the account page, or of Wi-Fi.
pub fn has_keys(ui: &Ui) -> bool {
    ui.prefs.win.is_some()
        && ui.prefs.win == ui.desktop.focused()
        && match ui.prefs.s.section {
            Section::Account => !hardware().user.as_str().is_empty(),
            Section::WiFi => ui.prefs.s.wifi.asks_secret(),
            Section::Printers => true,
            _ => false,
        }
}

/// A key for the password field of the account page, when the window has
/// the focus. Ctrl+C stays with jsh. True if the key was for it.
pub fn key(ui: &mut Ui, k: Key) -> bool {
    if k == Key::CtrlC || !has_keys(ui) {
        return false;
    }
    if ui.prefs.s.section == Section::WiFi {
        if let Some(e) = ui.prefs.s.wifi.key(k) {
            apply(ui, e);
        }
        return true;
    }
    if ui.prefs.s.section == Section::Printers {
        let e = ui.prefs.s.address_key(k);
        apply(ui, e);
        return true;
    }
    let p = &mut ui.prefs.s.password;
    match p.key(k, sched::now_ms()) {
        Ask::None => {}
        Ask::Check => {
            let right = matches!(crate::read_account(false), Some(Ok(a)) if account::check(&a, p.typed()));
            p.checked(right, sched::now_ms());
        }
        Ask::Change => {
            let changed = change_password(p.typed());
            p.done(if changed { key!("changed") } else { key!("not changed: the disk said no") });
            let _ = writeln!(crate::serial::Serial, "settings: password {}", if changed { "changed" } else { "not changed" });
        }
    }
    redraw(ui);
    true
}

fn find_printers() {
    if let Some((s, now)) = stack_now() {
        s.find_printers(now);
    }
}

/// A button of the printers' page.
fn printing(ui: &mut Ui, what: Printing) {
    let mut kept = ui.prefs.printers;
    let found = |i: usize| {
        let (s, now) = stack_now()?;
        s.printers(now).0.iter().filter(|p| !kept.has(p)).nth(i.checked_sub(kept.list().len())?).copied()
    };
    let new = match what {
        Printing::Search => return find_printers(),
        Printing::Test => {
            crate::process::launch(printers::PRINT, "--tell --test");
            return;
        }
        Printing::Use(i) => {
            kept.first(i);
            None
        }
        Printing::Remove(i) => {
            kept.remove(i);
            None
        }
        Printing::Add(i) => found(i),
        Printing::Typed => {
            let p = Printer::typed(ui.prefs.s.address.get());
            if p.is_none() {
                ui.prefs.note = Some(key!("this is no printer's address"));
                return;
            }
            p
        }
    };
    if new.is_some_and(|p| !kept.add(p)) {
        ui.prefs.note = Some(key!("too many printers: remove one"));
        return;
    }
    let mut text = Buf::<{ printers::FILE_MAX }>::new();
    let _ = kept.write(&mut text);
    if disk::files().write(printers::PATH, text.as_str().as_bytes()).is_err() {
        ui.prefs.note = Some(key!("not saved: the disk said no"));
        return;
    }
    ui.prefs.printers = kept;
    if what == Printing::Typed {
        ui.prefs.s.address.clear();
    }
    let _ = writeln!(crate::serial::Serial, "settings: {} printers, {} prints", kept.list().len(), kept.list().first().map_or("none", |p| p.uri()));
}

/// The same account with a new password. The file is replaced whole, so
/// it is the old one or the new one, whatever happens.
fn change_password(password: &[u8]) -> bool {
    let Some(Ok(old)) = crate::read_account(false) else { return false };
    let mut salt = [0u8; 16];
    crate::rng::bytes(&mut salt);
    let Ok(new) = account::make(old.name(), password, salt) else { return false };
    let mut out = [0u8; account::FILE_MAX];
    let n = account::write(&new, &mut out);
    // A disk that failed half way may have the new one all the same.
    disk::files().write(account::PATH, &out[..n]).is_ok()
        || matches!(crate::read_account(false), Some(Ok(a)) if account::check(&a, password))
}

fn mute(ui: &mut Ui, on: bool) {
    if on {
        ui.prefs.before = sound::volume();
        sound::set_volume(0);
    } else {
        sound::set_volume(ui.prefs.before);
    }
    ui.prefs.muted = on;
}

pub fn set_volume(ui: &mut Ui, v: u8) {
    ui.prefs.muted = false;
    sound::set_volume(v);
}

/// One of the keyboard's volume keys.
pub fn volume_key(ui: &mut Ui, k: Key) {
    const STEP: u8 = 5;
    if k == Key::Mute {
        mute(ui, !ui.prefs.muted);
        return;
    }
    if ui.prefs.muted {
        mute(ui, false);
    }
    let v = sound::volume();
    sound::set_volume(if k == Key::VolumeUp { v.saturating_add(STEP).min(100) } else { v.saturating_sub(STEP) });
}

/// A clock tick: the pages that show the time follow it.
pub fn tick(ui: &mut Ui) {
    if matches!(ui.prefs.s.section, Section::DateTime | Section::About) {
        redraw(ui);
    }
}

/// The battery or the temperature changed.
pub fn power_changed(ui: &mut Ui) {
    if ui.prefs.s.section == Section::Power {
        redraw(ui);
    }
}

pub fn bluetooth_changed(ui: &mut Ui) {
    if matches!(ui.prefs.s.section, Section::Bluetooth | Section::Sound) {
        redraw(ui);
    }
}

/// The user's pictures, by name.
fn find_pictures(ui: &mut Ui) {
    let mut names = [("", jfs::Kind::File); 64];
    let n = disk::files().names(PICTURES, &mut names).unwrap_or(0);
    let mut k = 0;
    for (name, kind) in &names[..n] {
        if *kind == jfs::Kind::File && image::is_picture(name) && k < MAX_PICTURES && name.len() <= settings::NAME_MAX {
            ui.prefs.pictures[k] = Name::new(name);
            k += 1;
        }
    }
    ui.prefs.n_pictures = k;
}

/// The drivers page's rows.
fn drivers(h: Hardware) -> [Driver; settings::MAX_DRIVERS] {
    let network = crate::netdev::driver();
    [
        (key!("display"), crate::fb::driver(), true),
        (key!("keyboard"), if h.usb { "PS/2 · USB HID" } else { "PS/2" }, true),
        (key!("mouse"), if h.usb_mice > 0 { "USB HID" } else { "PS/2" }, h.ps2_mouse || h.usb_mice > 0),
        (key!("usb"), "xHCI", h.usb),
        (key!("disk"), if h.disk_driver.is_empty() { "ATA" } else { h.disk_driver }, !h.disk_driver.is_empty()),
        (key!("sound"), sound::name().unwrap_or("HD Audio"), h.sound),
        (key!("network"), if network.is_empty() { "e1000" } else { network }, !network.is_empty()),
        (key!("nvidia gpu"), "", false),
        (key!("wi-fi"), "ath9k_htc", wifi::card().is_some()),
        (key!("bluetooth"), "USB (HCI)", crate::bluetooth::there()),
    ]
}

/// The services page's rows.
fn services(out: &mut [Service; MAX_SERVICES]) -> usize {
    hajime::rows(out)
}

/// What the firewall lets in: the first of it, and how much there is.
fn let_in(out: &mut [Open; MAX_OPEN]) -> usize {
    let mut n = 0;
    for (port, path) in crate::firewall::rules().each() {
        if let Some(o) = out.get_mut(n) {
            *o = Open { port, to: end_of(path) };
        }
        n += 1;
    }
    n
}

/// The end of a long path, which says more than its start.
fn end_of(path: &str) -> Name {
    let more = path.chars().count().saturating_sub(NAME_MAX - 3);
    let end = path.char_indices().nth(more).map_or("", |c| &path[c.0..]);
    let mut to = settings::draw::Buf::<{ 4 * NAME_MAX }>::new();
    let _ = write!(to, "{}{}", if more > 0 { "…" } else { "" }, end);
    Name::new(to.as_str())
}

/// What arcane's disk says of its health, asked again after a minute: the page
/// is drawn often.
fn health() -> Option<Health> {
    static mut KEPT: Option<(u64, Option<Health>)> = None;
    // SAFETY: only the desktop's task draws the settings.
    let kept = unsafe { &mut *addr_of_mut!(KEPT) };
    let now = sched::now_ms();
    match kept {
        Some((at, h)) if now - *at < 60_000 => *h,
        _ => kept.insert((now, disk::arcane_disk().and_then(|d| d.health()))).1,
    }
}

/// Builds the page's view of things and hands it to `f`.
fn with_view<R>(ui: &Ui, f: impl FnOnce(&Settings, &View) -> R) -> R {
    let h = hardware();
    let rows = drivers(h);
    let mut cpu = [0u8; 48];
    let cpu = arch::cpu_brand(&mut cpu);
    let frames = process::frames();
    let usage = disk::files().usage();
    let mut said = settings::draw::Buf::<96>::new();
    if let Some(h) = (ui.prefs.s.section == Section::Drivers).then(health).flatten() {
        let _ = h.line(&mut said);
    }
    let modes = crate::fb::modes();
    let monitor = crate::gpu::monitor();
    let facts = Facts {
        screen: (jinxed::desktop::w(), jinxed::desktop::h()),
        display: crate::fb::driver(),
        modes: modes.as_slice(),
        monitor: monitor.name(),
        hz: monitor.hz,
        uefi: h.uefi,
        drivers: &rows,
        sound: sound::name(),
        user: h.user.as_str(),
        cpu,
        memory_used: (frames.total_count() - frames.free_count()) * PAGE,
        memory_total: frames.total_count() * PAGE,
        disk: h.disk,
        health: said.as_str(),
        disk_used: usage.used as u64 * 512,
        disk_total: usage.sectors as u64 * 512,
        uptime_ms: sched::now_ms(),
        power: crate::power::state(),
        suspend: (crate::power::can_suspend(), crate::fb::comes_back()),
    };
    let mut svc = [Service { name: Name::EMPTY, running: false, at_boot: false, state: "" }; MAX_SERVICES];
    let n = services(&mut svc);
    let mut ports = [Open { port: 0, to: Name::EMPTY }; MAX_OPEN];
    let n_open = let_in(&mut ports);
    let mut seers = [Name::EMPTY; MAX_SERVICES];
    let n_seers = seers.iter_mut().zip(crate::camera::allowed()).map(|(s, path)| *s = end_of(path)).count();
    let now = stack_now();
    let (found, asking) = now.as_ref().map_or((&[][..], false), |(s, now)| s.printers(*now));
    let kept = &ui.prefs.printers;
    let mut printers = [Printer::EMPTY; MAX_SERVICES];
    let all = kept.list().iter().chain(found.iter().filter(|p| !kept.has(p)));
    let n_printers = printers.iter_mut().zip(all).map(|(to, p)| *to = *p).count();
    let bluetooth = crate::bluetooth::view();
    let p = &ui.prefs;
    wifi::with_air(|air| {
    let view = View {
        look: &p.look,
        bar: &ui.desktop.bar,
        region: jinxed::region::current(),
        volume: if p.muted { p.before } else { sound::volume() },
        muted: p.muted,
        now: rtc::now(),
        clock: crate::netdev::clock_state(),
        wall: crate::firewall::rules().on,
        open: &ports[..n_open.min(MAX_OPEN)],
        n_open,
        printers: &printers[..n_printers],
        chosen: kept.list().len().min(n_printers),
        asking,
        seers: &seers[..n_seers],
        pictures: &p.pictures[..p.n_pictures],
        services: &svc[..n],
        air: *air,
        facts: &facts,
        sleep: crate::suspend::settings(),
        touchpad: (crate::input::has_touchpad() || ui.mouse.is_touchpad()).then(Taste::now),
        bluetooth: bluetooth.as_ref(),
        note: p.note,
    };
    f(&p.s, &view)
    })
}

/// Draws the window's content at `o`.
pub fn draw(ui: &Ui, c: &mut Canvas, o: Rect) {
    with_view(ui, |s, v| settings::draw::draw(c, &ui.assets, s, v, o));
}

/// A click (`drag`: a move with the button down) in the window.
pub fn pointer(ui: &mut Ui, x: i32, y: i32, drag: bool) {
    // The view borrows ui; the settings themselves change after.
    let mut s = core::mem::replace(&mut ui.prefs.s, Settings::new());
    let was = s.section;
    let effect = with_view(ui, |_, v| if drag { s.drag(v, x) } else { s.click(v, x, y) });
    ui.prefs.s = s;
    if ui.prefs.s.section == Section::Printers && was != Section::Printers {
        find_printers();
    }
    if !drag {
        ui.prefs.note = None;
    }
    apply(ui, effect);
}

fn apply(ui: &mut Ui, e: Effect) {
    match e {
        Effect::None => return,
        Effect::Redraw => find_pictures(ui),
        Effect::Look(look) => set_look(ui, look),
        Effect::Picture(i) => {
            let Some(name) = ui.prefs.pictures.get(i).copied().filter(|_| i < ui.prefs.n_pictures) else { return };
            let mut path = [0u8; appearance::PICTURE_MAX];
            let mut w = PathBuf { b: &mut path, n: 0 };
            let _ = write!(w, "{}/{}", PICTURES, name.as_str());
            let n = w.n;
            let path = core::str::from_utf8(&path[..n]).unwrap_or("");
            let mut look = ui.prefs.look;
            if !look.set_picture(path) {
                ui.prefs.note = Some(key!("that name is too long for a wallpaper"));
            } else {
                match load_picture(ui, path) {
                    Ok(()) => set_look(ui, look),
                    Err(why) => {
                        log_picture(path, why);
                        ui.prefs.note = Some(why);
                    }
                }
            }
        }
        Effect::Bar(c) => {
            ui.desktop.set_bar(c);
            act(ui, jinxed::desktop::Action::TaskbarChanged);
        }
        Effect::Volume(v) => set_volume(ui, v),
        Effect::Mute(on) => mute(ui, on),
        Effect::Screen(w, h) => {
            if let Err(why) = super::size::try_out(ui, w, h) {
                ui.prefs.note = Some(why);
            }
        }
        Effect::TestSound => test_sound(),
        Effect::Region(r) => {
            if !super::apply_region(ui, &r) {
                ui.prefs.note = Some(key!("not saved: the disk said no"));
            }
            let mut log = crate::serial::Serial;
            let _ = writeln!(log, "settings: region {} {}", jinxed::keymap::name(r.keyboard), r.zone_name());
            ui.next_clock = 0;
        }
        Effect::Clock(on) => {
            if !crate::netdev::set_clock(on) {
                ui.prefs.note = Some(key!("not saved: the disk said no"));
            }
            let mut log = crate::serial::Serial;
            let _ = writeln!(log, "settings: clock from the network {}", if on { "on" } else { "off" });
            ui.next_clock = 0;
        }
        Effect::Sleep(s) => {
            if !crate::suspend::set(s) {
                ui.prefs.note = Some(key!("not saved: the disk said no"));
            }
        }
        Effect::Touchpad(t) => {
            if !crate::input::set_taste(t) {
                ui.prefs.note = Some(key!("not saved: the disk said no"));
            }
        }
        Effect::Suspend => crate::suspend::ask(),
        Effect::Wall(_) | Effect::Forbid(_) => {
            let kept = match e {
                Effect::Forbid(i) => crate::firewall::remove(i),
                _ => crate::firewall::set_on(matches!(e, Effect::Wall(true))),
            };
            if !kept {
                ui.prefs.note = Some(key!("not saved: the disk said no"));
            }
        }
        Effect::Printer(p) => printing(ui, p),
        Effect::Blind(i) => {
            if !crate::camera::forbid(i) {
                ui.prefs.note = Some(key!("not saved: the disk said no"));
            }
        }
        Effect::Bluetooth(o) => ui.prefs.note = crate::bluetooth::order(o).err(),
        Effect::Air(on) => wifi::turn(on),
        Effect::Join(net) => {
            wifi::connect(net);
        }
        Effect::Leave => wifi::disconnect(),
        Effect::Forget(name) => {
            wifi::forget(&name);
        }
        Effect::Restart => act(ui, jinxed::desktop::Action::Restart),
        Effect::ShutDown => act(ui, jinxed::desktop::Action::ShutDown),
        Effect::Start(name) | Effect::Stop(name) => {
            if let Some(n) = jinxed::services::Name::new(name.as_str()) {
                let mut sink = Sink;
                if matches!(e, Effect::Start(_)) {
                    hajime::start_command(n, &mut sink);
                } else {
                    hajime::stop_command(n, &mut sink);
                }
            }
        }
    }
    redraw(ui);
}

struct Sink;

impl Write for Sink {
    fn write_str(&mut self, _: &str) -> core::fmt::Result {
        Ok(())
    }
}

struct PathBuf<'a> {
    b: &'a mut [u8],
    n: usize,
}

impl Write for PathBuf<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let k = s.len().min(self.b.len() - self.n);
        self.b[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
        self.n += k;
        if k < s.len() { Err(core::fmt::Error) } else { Ok(()) }
    }
}

/// The new look: shown everywhere at once, and saved.
fn set_look(ui: &mut Ui, look: Look) {
    if look.wall == Wall::Picture && ui.assets.picture.is_none() {
        let mut path = [0u8; appearance::PICTURE_MAX];
        let p = look.picture();
        path[..p.len()].copy_from_slice(p.as_bytes());
        let p = core::str::from_utf8(&path[..p.len()]).unwrap_or("");
        if let Err(why) = load_picture(ui, p) {
            ui.prefs.note = Some(why);
            return;
        }
    }
    if look.glass != appearance::glass() {
        if look.glass {
            if let Err(why) = load_kit(ui) {
                ui.prefs.note = Some(why);
                return;
            }
        }
        ui.desktop.restyle(look.glass);
    }
    ui.prefs.look = look;
    appearance::set_accent(look.accent);
    appearance::set_wall(look.wall);
    appearance::set_front(look.login);
    backdrop(ui);
    let mut out = [0u8; appearance::FILE_MAX];
    let n = look.write(&mut out);
    if disk::files().write(appearance::PATH, &out[..n]).is_err() {
        ui.prefs.note = Some(key!("not saved: the disk said no"));
    }
    let mut log = crate::serial::Serial;
    let _ = writeln!(log, "settings: accent {:06x}, wallpaper {}", look.accent, match look.wall {
        Wall::Picture => look.picture(),
        w => appearance::WALLS.iter().find(|x| x.0 == w).map_or("?", |x| x.1),
    });
    ui.desktop.damage(Rect::new(0, 0, jinxed::desktop::w(), jinxed::desktop::h()));
}

/// Frames taken for a while, given back when dropped. High ones if there
/// are: only jinxed's own code looks at them.
pub(super) struct Frames {
    at: u64,
    pages: u64,
}

impl Frames {
    pub fn take(bytes: u64) -> Option<Frames> {
        let pages = bytes.div_ceil(PAGE).max(1);
        let at = process::frames().alloc_big(pages)?;
        Some(Frames { at, pages })
    }

    /// Those that were kept.
    fn of((at, pages): (u64, u64)) -> Frames {
        Frames { at, pages }
    }

    /// They stay: where, and how many.
    fn keep(self) -> (u64, u64) {
        let f = core::mem::ManuallyDrop::new(self);
        (f.at, f.pages)
    }

    fn start(&self) -> *mut u8 {
        (self.at + process::frames().user_offset(self.at)) as *mut u8
    }

    pub fn bytes(&self, n: usize) -> &'static mut [u8] {
        // SAFETY: our own frames, mapped, n within them.
        unsafe { core::slice::from_raw_parts_mut(self.start(), n.min((self.pages * PAGE) as usize)) }
    }

    fn colours(&self, n: usize) -> &'static mut [Color] {
        // SAFETY: as `bytes`; frames are page-aligned.
        unsafe { core::slice::from_raw_parts_mut(self.start().cast::<Color>(), n.min((self.pages * PAGE / 4) as usize)) }
    }
}

impl Drop for Frames {
    /// Given back in the reverse order of taking, the frames go back to
    /// their range whole, so the next picture can have them again.
    fn drop(&mut self) {
        process::frames().free_contiguous(self.at, self.pages);
    }
}

/// Reads, decodes and scales the picture at `path` to the screen.
fn load_picture(ui: &mut Ui, path: &str) -> Result<(), &'static str> {
    let no_room = "not enough memory for the picture";
    let n = jinxed::desktop::w() as usize * jinxed::desktop::h() as usize;
    // The screen-sized copy, kept while it is the wallpaper: taken first, as
    // it stays, so what `decode` gives back is the last taken.
    let screen = match ui.prefs.picture {
        Some((at, pages)) => Frames { at, pages },
        None => {
            let s = Frames::take(n as u64 * 4).ok_or(no_room)?;
            ui.prefs.picture = Some((s.at, s.pages));
            s
        }
    };
    let screen = core::mem::ManuallyDrop::new(screen);
    decode(path, screen.colours(n))?;
    ui.assets.picture = Some(screen.colours(n));
    ui.prefs.picture_size = jinxed::desktop::size();
    Ok(())
}

/// The free bytes `Frames` come from, low and high.
fn room() -> u64 {
    let f = process::frames();
    (f.free_count() + f.high_counts().0) * PAGE
}

/// The picture at `path`, scaled to the screen, in `screen`.
fn decode(path: &str, screen: &mut [Color]) -> Result<(), &'static str> {
    let files = disk::files();
    let size = files.info(path).map_err(|_| key!("no such picture"))?.size;
    if size == 0 || size > PICTURE_FILE_MAX {
        return Err(key!("the picture file is too big (24 MiB at most)"));
    }
    let no_room = key!("not enough memory for the picture");
    let (sw, sh) = (jinxed::desktop::w() as u32, jinxed::desktop::h() as u32);
    if size as u64 > room() / 2 {
        return Err(no_room);
    }
    // Dropped in reverse order: full, scratch, file.
    let file = Frames::take(size as u64).ok_or(no_room)?;
    let bytes = file.bytes(size as usize);
    let got = files.read(path, 0, bytes).map_err(|_| key!("the picture could not be read"))?;
    let bytes = &bytes[..got];
    let info = image::info_filling(bytes, sw, sh).map_err(|e| e.message())?;
    let free = room();
    // Not for arcane's own: small enough, and all given back at the end.
    if path != PICTURE {
        image::memory(&info, size as u64, free).map_err(|e| e.message())?;
    }
    let px = info.w as u64 * info.h as u64;
    let scratch = Frames::take(info.scratch as u64).ok_or(no_room)?;
    let full = Frames::take(px * 4).ok_or(no_room)?;
    let out = full.colours(px as usize);
    image::decode(bytes, &info, scratch.bytes(info.scratch), out).map_err(|e| e.message())?;
    // What is see-through lies on black.
    out.iter_mut().for_each(|p| *p = image::over(*p, 0));
    image::cover(out, info.w, info.h, screen, sw, sh);
    let mut log = crate::serial::Serial;
    let _ = writeln!(log, "wallpaper: {} ({}x{})", path, info.w, info.h);
    Ok(())
}

/// `play chime.wav`, as jsh would start it.
fn test_sound() {
    let programs = Path::from_str(jinxed::fs::PROGRAMS_FOLDER).unwrap_or(Path::root());
    let Ok(mut program) = jinxed::jsh::find_program(&programs, "play", disk::files()) else { return };
    if program.set_args("/arcane/home/chime.wav") {
        let home = Path::from_str(jinxed::fs::HOME).unwrap_or(Path::root());
        let _ = sched::spawn(&program, &home, false);
    }
}
