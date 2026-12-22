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
    assert_eq!(accent(), ROSE);
    set_accent(0x3a7bd5);
    assert_eq!(accent(), 0x3a7bd5);
    set_accent(0xff00_0000 | 0x123456);
    assert_eq!(accent(), 0x123456, "no stray alpha byte");
    set_accent(ROSE);
}

#[test]
fn the_look_from_the_file() {
    let l = Look::parse(b"accent 3a7bd5\nwallpaper grid\n");
    assert_eq!((l.accent, l.wall), (0x3a7bd5, Wall::Grid));
    let l = Look::parse(b"wallpaper /jiro/home/pictures/sea.png\n");
    assert_eq!((l.accent, l.wall, l.picture()), (ROSE, Wall::Picture, "/jiro/home/pictures/sea.png"));
    assert_eq!(Look::parse(b"wallpaper picture\n").wall, Wall::Jiro, "a picture needs a path");
    assert_eq!(Look::parse(b"wallpaper sea.png\n").wall, Wall::Jiro, "absolute paths only");
    assert_eq!(Look::parse(b"").wall, Wall::Jiro);
    let long = format!("wallpaper /{}\n", "a".repeat(PICTURE_MAX));
    assert_eq!(Look::parse(long.as_bytes()).wall, Wall::Jiro);
    assert_eq!(Look::parse("wallpaper /a été.png \n".as_bytes()).picture(), "/a été.png");
    assert_eq!(Look::parse(b"wallpaper pylon\n").wall, Wall::Pylon);
}

#[test]
fn the_login_picture() {
    assert_eq!(Look::parse(b"").login, Front::Jiro);
    assert_eq!(Look::parse(b"login wallpaper\n").login, Front::Wall);
    assert_eq!(Look::parse(b"login wallpaper\nlogin jiro\n").login, Front::Jiro, "the last one wins");
    assert_eq!(Look::parse(b"login sea\n").login, Front::Jiro);
    assert_eq!(front(), Front::Jiro);
    set_front(Front::Wall);
    assert_eq!(front(), Front::Wall);
    set_front(Front::Jiro);
}

#[test]
fn the_look_goes_back_to_the_file() {
    let mut l = Look::new();
    l.accent = 0x2aa6ad;
    l.wall = Wall::Solid;
    let mut out = [0u8; FILE_MAX];
    let n = l.write(&mut out);
    assert_eq!(&out[..n], b"accent 2aa6ad\nwallpaper solid\nlogin jiro\n");
    assert_eq!(Look::parse(&out[..n]), l);
    l.login = Front::Wall;
    let n = l.write(&mut out);
    assert_eq!(Look::parse(&out[..n]), l);
    assert!(l.set_picture("/jiro/home/pictures/x.jpg"));
    let n = l.write(&mut out);
    assert_eq!(Look::parse(&out[..n]), l);
    let longest = format!("/{}", "b".repeat(PICTURE_MAX - 1));
    assert!(l.set_picture(&longest));
    let n = l.write(&mut out);
    assert_eq!(Look::parse(&out[..n]), l, "the longest path fits the file");
}

#[test]
fn the_wall_now() {
    assert_eq!(wall(), Wall::Jiro);
    set_wall(Wall::Picture);
    assert_eq!(wall(), Wall::Picture);
    set_wall(Wall::Jiro);
}
