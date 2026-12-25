use super::*;

#[test]
fn the_accent_comes_from_the_file() {
    assert_eq!(parse(b"accent 3a7bd5\n"), Some(0x3a7bd5));
    assert_eq!(parse(b"theme dark\naccent 00FF88\nfont 13\n"), Some(0x00ff88));
    assert_eq!(parse(b"accent 3a7bd5\naccent 112233\n"), Some(0x112233), "the last one wins");
    assert_eq!(parse(b"accent red\n"), None);
    assert_eq!(parse(b"accent 3a7bd"), None);
    assert_eq!(parse(b"accent 3a7bd5ff"), None);
    assert_eq!(parse(b"accent +3a7bd"), None);
    assert_eq!(parse(b""), None);
    assert_eq!(parse(&[0xff, 0xfe]), None);
}

#[test]
fn rose_until_changed() {
    assert_eq!(accent(), JINX);
    set_accent(0x3a7bd5);
    assert_eq!(accent(), 0x3a7bd5);
    set_accent(0xff00_0000 | 0x123456);
    assert_eq!(accent(), 0x123456, "no stray alpha byte");
    set_accent(JINX);
}

#[test]
fn the_look_from_the_file() {
    let l = Look::parse(b"accent 3a7bd5\nwallpaper arcane\n");
    assert_eq!((l.accent, l.wall), (0x3a7bd5, Wall::Arcane));
    let l = Look::parse(b"wallpaper /arcane/home/pictures/sea.png\n");
    assert_eq!((l.accent, l.wall, l.picture()), (JINX, Wall::Picture, "/arcane/home/pictures/sea.png"));
    assert_eq!(Look::parse(b"wallpaper picture\n").wall, Wall::Arcane, "a picture needs a path");
    assert_eq!(Look::parse(b"wallpaper sea.png\n").wall, Wall::Arcane, "absolute paths only");
    assert_eq!(Look::parse(b"").wall, Wall::Arcane);
    let long = format!("wallpaper /{}\n", "a".repeat(PICTURE_MAX));
    assert_eq!(Look::parse(long.as_bytes()).wall, Wall::Arcane);
    assert_eq!(Look::parse("wallpaper /a été.png \n".as_bytes()).picture(), "/a été.png");
    assert_eq!(Look::parse(b"wallpaper pylon\n").wall, Wall::Arcane, "one of those arcane had before");
}

#[test]
fn the_login_picture() {
    assert_eq!(Look::parse(b"").login, Front::Arcane);
    assert_eq!(Look::parse(b"login wallpaper\n").login, Front::Wall);
    assert_eq!(Look::parse(b"login wallpaper\nlogin arcane\n").login, Front::Arcane, "the last one wins");
    assert_eq!(Look::parse(b"login sea\n").login, Front::Arcane);
    assert_eq!(front(), Front::Arcane);
    set_front(Front::Wall);
    assert_eq!(front(), Front::Wall);
    set_front(Front::Arcane);
}

#[test]
fn the_screen_size() {
    assert_eq!(Look::parse(b"").screen, None);
    assert_eq!(Look::parse(b"screen 1024x768\n").screen, Some((1024, 768)));
    for bad in ["screen 1024\n", "screen x\n", "screen 70000x768\n", "screen -1x5\n"] {
        assert_eq!(Look::parse(bad.as_bytes()).screen, None, "{bad}");
    }
    // The longest file there can be is read whole.
    let mut l = Look::new();
    assert!(l.set_picture(&format!("/{}", "a".repeat(PICTURE_MAX - 1))));
    (l.login, l.glass, l.screen) = (Front::Wall, false, Some((3840, 2400)));
    let mut out = [0u8; FILE_MAX];
    let n = l.write(&mut out);
    assert_eq!(Look::parse(&out[..n]), l);
}

#[test]
fn the_look_goes_back_to_the_file() {
    let mut l = Look::new();
    l.accent = 0x2aa6ad;
    let mut out = [0u8; FILE_MAX];
    let n = l.write(&mut out);
    assert_eq!(&out[..n], b"accent 2aa6ad\nwallpaper arcane\nlogin arcane\nstyle glass\n");
    assert_eq!(Look::parse(&out[..n]), l);
    l.login = Front::Wall;
    let n = l.write(&mut out);
    assert_eq!(Look::parse(&out[..n]), l);
    assert!(l.set_picture("/arcane/home/pictures/x.jpg"));
    let n = l.write(&mut out);
    assert_eq!(Look::parse(&out[..n]), l);
    let longest = format!("/{}", "b".repeat(PICTURE_MAX - 1));
    assert!(l.set_picture(&longest));
    let n = l.write(&mut out);
    assert_eq!(Look::parse(&out[..n]), l, "the longest path fits the file");
}

#[test]
fn the_wall_now() {
    assert_eq!(wall(), Wall::Arcane);
    set_wall(Wall::Picture);
    assert_eq!(wall(), Wall::Picture);
    set_wall(Wall::Arcane);
}
