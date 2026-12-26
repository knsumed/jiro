use super::*;
use crate::desktop::{set_size, H, W};

const MIN: u64 = mbr::MIN_SECTORS as u64;

fn disk() -> Option<Target> {
    Some(Target::new("ata0", MIN * 4, "QEMU HARDDISK"))
}

/// An installer past its first step (the region).
fn installer(t: Option<Target>) -> Installer {
    let mut i = Installer::new(t.as_slice());
    assert_eq!(i.step(), Step::Region);
    assert_eq!(i.key(Key::Enter), Action::None);
    i
}

fn typed(i: &mut Installer, s: &str) -> Action {
    let mut last = Action::None;
    for c in s.chars() {
        last = i.key(match c {
            '\n' => Key::Enter,
            '\t' => Key::Tab,
            c => Key::Char(c),
        });
    }
    last
}

#[test]
fn the_steps_in_order() {
    let mut i = installer(disk());
    assert_eq!(i.step(), Step::Disk);
    assert_eq!(i.error(), None);
    assert_eq!(typed(&mut i, "\n"), Action::None);
    assert_eq!(i.step(), Step::Account);
    assert_eq!(typed(&mut i, "pao\tarcane-test\tarcane-test\n"), Action::Start);
    assert_eq!(i.step(), Step::Install);
    assert_eq!(i.name(), "pao");
    assert_eq!(i.password(), b"arcane-test");
    i.clear_passwords();
    assert_eq!(i.password(), b"");
    assert_eq!(typed(&mut i, "x\n"), Action::None, "nothing to type while installing");
    i.working(5, 10, Phase::Copy, (3, 30), Some(1));
    assert_eq!(i.percent(), 50);
    i.finished();
    assert_eq!(i.step(), Step::Done);
    assert_eq!(typed(&mut i, "\n"), Action::Restart);
}

#[test]
fn a_disk_with_arcane_is_updated_unless_asked_not_to() {
    let with_arcane = || Target { arcane: true, ..disk().unwrap() };
    let mut i = installer(Some(with_arcane()));
    assert!(i.updates());
    assert_eq!(i.key(Key::Enter), Action::Start, "no account to make");
    assert!(i.step() == Step::Install && i.updates());

    let mut i = installer(Some(with_arcane()));
    i.key(Key::Char(' '));
    assert!(!i.updates());
    let r = keep_box(1);
    i.click(r.x + 5, r.y + 10);
    assert!(i.updates());
    i.click(r.x + 5, r.y + 10);
    assert_eq!(i.key(Key::Enter), Action::None);
    assert_eq!(i.step(), Step::Account);

    // Another disk, with none.
    let mut i = Installer::new(&[with_arcane(), disk().unwrap()]);
    typed(&mut i, "\n");
    i.key(Key::Down);
    assert!(!i.updates());
    typed(&mut i, "\n");
    assert_eq!(i.step(), Step::Account);
}

#[test]
fn no_disk_or_a_small_one_goes_nowhere() {
    let mut i = installer(None);
    assert_eq!(i.error(), Some(NO_DISK));
    typed(&mut i, "\n");
    assert_eq!(i.step(), Step::Disk);
    let mut i = installer(Some(Target::new("ata0", MIN - 1, "SMALL")));
    assert_eq!(i.error(), Some(TOO_SMALL));
    typed(&mut i, "\n");
    assert_eq!(i.step(), Step::Disk);
    assert!(installer(Some(Target::new("ata0", MIN, "JUST"))).error().is_none());
}

#[test]
fn the_disk_keeps_its_name() {
    let t = Target::new("nvme0", MIN - 1, "QEMU NVMe Ctrl");
    assert_eq!(t.name, "nvme0");
    assert_eq!(t.model(), "QEMU NVMe Ctrl");
    let i = installer(Some(t));
    assert_eq!(i.error(), Some(TOO_SMALL));
    assert!(!TOO_SMALL.contains("ata0"), "the message fits every disk");
}

#[test]
fn several_disks_and_the_one_chosen() {
    let big = MIN * 4;
    let disks = [
        Target::new("nvme0", big, "WINDOWS SSD"),
        Target::new("sata0", MIN - 1, "SMALL"),
        Target::new("sata1", big, "SPARE"),
    ];
    let mut i = Installer::new(&disks);
    typed(&mut i, "\n");
    assert_eq!(i.step(), Step::Disk);
    assert_eq!(i.targets().len(), 3);
    assert_eq!(i.target().map(|t| t.name), Some("nvme0"), "the first, until another is chosen");
    i.key(Key::Down);
    assert_eq!(i.target().map(|t| t.name), Some("sata0"));
    assert_eq!(i.error(), Some(TOO_SMALL));
    typed(&mut i, "\n");
    assert_eq!(i.step(), Step::Disk, "not onto a small disk");
    i.key(Key::Tab);
    assert_eq!(i.target().map(|t| t.name), Some("sata1"));
    assert_eq!(i.error(), None);
    i.key(Key::Down);
    assert_eq!(i.target().map(|t| t.name), Some("nvme0"), "round again");
    i.key(Key::Up);
    assert_eq!(i.target().map(|t| t.name), Some("sata1"));
    // A click on a row chooses it.
    let r = disk_row(1);
    i.click(r.x + 20, r.y + r.h / 2);
    assert_eq!(i.target().map(|t| t.name), Some("sata0"));
    let r = disk_row(2);
    i.click(r.x + 20, r.y + r.h / 2);
    typed(&mut i, "\n");
    assert_eq!(i.step(), Step::Account);
    // Back on the disk step, the choice is kept.
    i.click(back_button().x + 5, back_button().y + 5);
    assert_eq!(i.step(), Step::Disk);
    assert_eq!(i.target().map(|t| t.name), Some("sata1"));
    assert_eq!(i.error(), None);
}

#[test]
fn many_disks_are_shown_four_at_a_time() {
    let t = Target::new("sata0", MIN, "X");
    assert_eq!(Installer::new(&[t; MAX_TARGETS + 6]).targets().len(), MAX_TARGETS);
    let mut disks = [t; 9];
    disks[8] = Target::new("usb0", MIN, "Y");
    disks[8].arcane = true;
    let mut i = Installer::new(&disks);
    typed(&mut i, "\n");
    let click = |i: &mut Installer, r: Rect| i.click(r.x + 20, r.y + r.h / 2);
    click(&mut i, disk_row(2));
    assert_eq!((i.chosen(), i.shown()), (2, 0..4));
    click(&mut i, disk_head());
    assert_eq!((i.chosen(), i.shown()), (4, 4..8));
    click(&mut i, disk_row(3));
    assert_eq!(i.chosen(), 7);
    i.key(Key::Down);
    assert_eq!((i.target().map(|t| t.name), i.shown()), (Some("usb0"), 8..9));
    click(&mut i, disk_row(3));
    assert_eq!(i.chosen(), 8, "nothing in that row");
    assert!(i.updates());
    click(&mut i, keep_box(1));
    assert!(!i.updates());
    screen(1280, 800, &i);
    set_size(W, H);
    click(&mut i, disk_head());
    assert_eq!(i.chosen(), 0, "round again");
    // The warning: 16 below the list's frame, one line high, above the foot.
    let warning_end = disk_row(DISK_ROWS - 1).bottom() + 2 + 16 + crate::gfx::CELL_H;
    assert!(warning_end <= next_button().y - 14, "the warning fits under the list");
    assert!(disk_row(0).bottom() <= disk_row(1).y);
}

#[test]
fn the_account_is_checked() {
    let mut i = installer(disk());
    typed(&mut i, "\n");
    assert_eq!(typed(&mut i, "Pao\tab\tab\n"), Action::None);
    assert_eq!(i.error(), Some(BAD_NAME));
    assert_eq!(i.focus(), Field::Name);
    for _ in 0..3 {
        i.key(Key::Backspace);
    }
    typed(&mut i, "pao");
    i.key(Key::Tab);
    i.key(Key::Tab);
    i.key(Key::CtrlC);
    assert_eq!(typed(&mut i, "abc\n"), Action::None);
    assert_eq!(i.error(), Some(DIFFERENT));
    assert_eq!(i.focus(), Field::Again, "typed again from the start");
    assert_eq!(typed(&mut i, "ab\n"), Action::Start);
    assert_eq!(i.error(), None);
}

#[test]
fn an_empty_password_is_refused() {
    let mut i = installer(disk());
    typed(&mut i, "\npao\n");
    assert_eq!(i.error(), Some(BAD_PASSWORD));
    assert_eq!(i.focus(), Field::Password);
}

#[test]
fn fields_keep_their_limits() {
    let mut i = installer(disk());
    typed(&mut i, "\n");
    typed(&mut i, &"n".repeat(20));
    assert_eq!(i.name().len(), MAX_NAME);
    i.key(Key::Tab);
    typed(&mut i, &"p".repeat(70));
    assert_eq!(i.password().len(), MAX_PASSWORD);
}

#[test]
fn back_forgets_the_passwords() {
    set_size(1280, 800);
    let mut i = installer(disk());
    typed(&mut i, "\npao\tsecret");
    let b = back_button();
    assert_eq!(i.click(b.x + 3, b.y + 3), Action::None);
    assert_eq!(i.step(), Step::Disk);
    assert_eq!(i.password(), b"");
    assert_eq!(i.name(), "pao");
    set_size(W, H);
}

#[test]
fn close_only_when_nothing_is_being_written() {
    set_size(1280, 800);
    let x = close_button(false);
    let mut i = installer(disk());
    assert_eq!(i.click(x.x + 3, x.y + 3), Action::Close);
    typed(&mut i, "\npao\tab\tab\n");
    assert_eq!(i.step(), Step::Install);
    assert_eq!(i.click(x.x + 3, x.y + 3), Action::None, "not in the middle of the install");
    i.fail("cannot write the disk");
    assert_eq!(i.click(x.x + 3, x.y + 3), Action::Close, "after a failure");
    i.set_glass(true);
    assert_eq!(i.click(x.x + 3, x.y + 3), Action::None, "glass has it at the other end");
    let x = close_button(true);
    assert_eq!(i.click(x.x + 3, x.y + 3), Action::Close);
    set_size(W, H);
}

#[test]
fn clicks_on_next_and_on_fields() {
    set_size(1280, 800);
    let mut i = installer(disk());
    let n = next_button();
    i.click(n.x + 3, n.y + 3);
    assert_eq!(i.step(), Step::Account);
    let f = field(2);
    i.click(f.x + 3, f.y + 3);
    assert_eq!(i.focus(), Field::Again);
    set_size(W, H);
}

fn screen(w: i32, h: i32, i: &Installer) -> Vec<u32> {
    set_size(w, h);
    let mut px = vec![0x123456; (w * h) as usize];
    let a = Assets::load();
    let mut c = Canvas::new(&mut px, w as usize, h as usize);
    draw(&mut c, &a, i);
    px
}

#[test]
fn the_window_is_where_the_mockup_puts_it() {
    let mut i = installer(disk());
    for (w, h) in [(1280, 800), (1920, 1080), (1440, 900), (1024, 768)] {
        for step in 0..4 {
            match step {
                1 => {
                    typed(&mut i, "\npao\tab");
                }
                2 => {
                    typed(&mut i, "\tab\n");
                    i.working(1, 4, Phase::Copy, (2, 30), Some(2));
                }
                3 => i.finished(),
                _ => i = installer(disk()),
            }
            let px = screen(w, h, &i);
            let win = window();
            assert_eq!(win.x + win.w / 2, w / 2, "centred at {w}x{h}");
            assert_eq!(win.y, 170 * h / 900);
            assert!(win.bottom() + 6 <= h, "fits at {w}x{h}");
            assert_eq!(px[((win.y + 12) * w + win.x + 10) as usize], accent(), "title square");
            assert_eq!(px[((win.y + 100) * w + win.x) as usize], LINE, "left border");
            assert!(!px.contains(&0x123456), "every pixel drawn at {w}x{h}, step {step}");
        }
    }
    set_size(W, H);
}

#[test]
fn the_disk_step_warns_in_the_accent() {
    let i = installer(None);
    let px = screen(1280, 800, &i);
    let n = next_button();
    assert_eq!(px[((n.y + 1) * 1280 + n.x) as usize], DARK_LINE, "next is off without a disk");
    let i = installer(disk());
    let px = screen(1280, 800, &i);
    assert_eq!(px[((n.y + 1) * 1280 + n.x) as usize], accent(), "next is on");
    set_size(W, H);
}

#[test]
fn the_bar_follows_the_job() {
    let mut i = installer(disk());
    typed(&mut i, "\npao\tab\tab\n");
    i.working(1, 2, Phase::Copy, (1, 2), None);
    let px = screen(1280, 800, &i);
    let p = pane();
    // The bar: its inside is accent up to the middle, black after.
    let row = (0..800).find(|&y| px[(y * 1280 + p.x + 4) as usize] == accent()).expect("a bar");
    assert_eq!(px[(row * 1280 + p.x + p.w / 4) as usize], accent());
    assert_eq!(px[(row * 1280 + p.x + p.w * 3 / 4) as usize], BLACK);
    set_size(W, H);
}

#[test]
fn sizes_read_well() {
    let mut out = [0u8; 16];
    let n = size_text(MIN, &mut out);
    assert_eq!(&out[..n], b"128 MiB");
    let n = size_text(64 * 1024 * 1024 * 2, &mut out);
    assert_eq!(&out[..n], b"64 GiB");
    let n = size_text(6 << 31, &mut out);
    assert_eq!(&out[..n], b"6144 GiB");
    let n = size_text(u64::MAX >> 9, &mut out);
    assert_eq!(&out[..n], b"17179869183 GiB");
}

#[test]
fn the_region_step() {
    let mut i = Installer::new(disk().as_slice());
    assert_eq!(i.step(), Step::Region);
    assert_eq!(i.region(), Region::new());
    assert_eq!(i.pick(), Pick::Language);
    assert_eq!(i.key(Key::Right), Action::Region);
    assert_eq!(i.region().language, 1);
    assert_eq!(i.key(Key::Left), Action::Region);
    assert_eq!(i.key(Key::Left), Action::Region);
    assert_eq!(i.region().language, LANGUAGES.len() - 1, "round");
    i.key(Key::Tab);
    assert_eq!(i.pick(), Pick::Keyboard);
    i.key(Key::Right);
    i.key(Key::Right);
    assert_eq!(i.region().keyboard, crate::keymap::Layout::Fr);
    i.key(Key::Down);
    let paris = ZONES.iter().position(|z| z.0 == "Europe/Paris").unwrap();
    for _ in 0..paris {
        i.key(Key::Right);
    }
    assert_eq!(i.region().zone_name(), "Europe/Paris");
    i.key(Key::Down);
    assert_eq!(i.pick(), Pick::Try);
    typed(&mut i, "aé@");
    assert_eq!(i.tried(), "aé@");
    i.key(Key::Backspace);
    assert_eq!(i.tried(), "aé");
    i.key(Key::Backspace);
    assert_eq!(i.tried(), "a");
    i.key(Key::Up);
    assert_eq!(i.pick(), Pick::Zone);
    assert_eq!(typed(&mut i, "\n"), Action::None);
    assert_eq!(i.step(), Step::Disk);
    // Back keeps what was chosen.
    let b = back_button();
    i.click(b.x + 5, b.y + 5);
    assert_eq!(i.step(), Step::Region);
    assert_eq!(i.region().zone_name(), "Europe/Paris");
}

#[test]
fn region_rows_by_clicks() {
    let mut i = Installer::new(disk().as_slice());
    let f = field(1);
    assert_eq!(i.click(f.right() - 5, f.y + 5), Action::Region);
    assert_eq!(i.pick(), Pick::Keyboard);
    assert_eq!(i.region().keyboard, crate::keymap::Layout::Uk);
    assert_eq!(i.click(f.x + 5, f.y + 5), Action::Region);
    assert_eq!(i.region().keyboard, crate::keymap::Layout::Us);
    assert_eq!(i.click(f.x + f.w / 2, f.y + 5), Action::None, "the middle only picks the row");
    let t = field(3);
    i.click(t.x + 50, t.y + 5);
    assert_eq!(i.pick(), Pick::Try);
    assert_eq!(i.key(Key::Right), Action::None);
}

#[test]
fn a_full_try_box_starts_again() {
    let mut i = Installer::new(disk().as_slice());
    for _ in 0..3 {
        i.key(Key::Tab);
    }
    for _ in 0..40 {
        i.key(Key::Char('é'));
    }
    assert!(i.tried().chars().all(|c| c == 'é'));
    assert!(i.tried().len() <= 32);
}

#[test]
fn letters_beyond_ascii_are_refused_out_loud() {
    let mut i = installer(disk());
    typed(&mut i, "\n");
    assert_eq!(i.step(), Step::Account);
    i.key(Key::Tab);
    typed(&mut i, "Mü");
    assert_eq!(i.error(), Some(NOT_ASCII));
    assert_eq!(i.password(), b"M");
    typed(&mut i, "x");
    assert_eq!(i.error(), None, "the next key clears it");
    assert_eq!(i.password(), b"Mx");
}

#[test]
fn every_step_fits_in_every_language() {
    set_size(W, H);
    every_step_fits(Assets::load());
}

#[test]
fn every_step_fits_in_glass() {
    set_size(W, H);
    crate::appearance::set_glass(true);
    every_step_fits(crate::desktop::draw::liquid::tests::assets());
    crate::appearance::set_glass(false);
}

fn every_step_fits(a: Assets) {
    let mut px = vec![0; (W * H) as usize];
    let mut show = |i: &Installer| {
        crate::gfx::tests::texts::fit(&format!("{:?}", i.step()), &[window()], || {
            draw(&mut Canvas::new(&mut px, W as usize, H as usize), &a, i)
        });
    };
    let mut i = installer(disk());
    i.step = Step::Region;
    i.set_time(DateTime { year: 2026, month: 12, day: 16, hour: 14, minute: 32, second: 0 });
    for l in 0..LANGUAGES.len() {
        i.region.language = l;
        i.region.keyboard = LAYOUTS[l].0;
        show(&i);
    }
    show(&Installer { step: Step::Disk, ..Installer::new(&[]) });
    show(&Installer { step: Step::Disk, ..Installer::new(&[Target::new("ata0", 1, "small")]) });
    i.step = Step::Disk;
    show(&i);
    let mut old = disk().unwrap();
    old.arcane = true;
    let mut up = installer(Some(old));
    show(&up);
    // A page of the most disks, with long names.
    let many = Target::new("nvme12", 200 << 31, "Samsung SSD 990 PRO with Heatsink 4TB 42");
    show(&Installer { step: Step::Disk, chosen: 20, ..Installer::new(&[many; 24]) });
    up.keep = false;
    show(&up);
    up.keep = true;
    for (step, mut i) in [(Step::Install, up), (Step::Install, installer(disk()))] {
        i.step = step;
        i.working(3, 100, Phase::Table, (1234, 5678), Some(12));
        show(&i);
        for why in ["the disk is too full: free some room in arcane first", "this arcane's file system is too old to update", "the boot files are too big", "cannot copy the files", "the keyboard layout was not saved"] {
            i.fail(why);
            show(&i);
        }
        i.failed = None;
        i.finished();
        show(&i);
    }
    i.step = Step::Account;
    for e in [None, Some(BAD_NAME), Some(BAD_PASSWORD), Some(DIFFERENT), Some(NOT_ASCII)] {
        i.error = e;
        show(&i);
    }
    crate::gfx::tests::texts::all_fit();
}
