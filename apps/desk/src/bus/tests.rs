use super::*;
use alloc::rc::Rc;
use core::cell::RefCell;

/// What was asked of jinxed, and what it has.
#[derive(Default)]
struct Has {
    said: Vec<String>,
    files: Vec<(String, bool)>,
    full: bool,
    locked: bool,
}

#[derive(Clone, Default)]
struct Fake(Rc<RefCell<Has>>);

impl Desk for Fake {
    fn notify(&mut self, text: &str) -> Option<u32> {
        let mut h = self.0.borrow_mut();
        h.said.push(text.into());
        let old = text.lines().find_map(|l| l.strip_prefix("replace\t")?.parse().ok());
        (!h.full).then(|| old.unwrap_or(h.said.len() as u32 + 40))
    }

    fn close_notification(&mut self, id: u32) {
        self.0.borrow_mut().said.push(format!("close {id}"));
    }

    fn keep_screen(&mut self, on: bool) -> bool {
        self.0.borrow_mut().said.push(format!("keep {on}"));
        self.0.borrow().locked
    }

    fn file(&mut self, _: u32) -> Option<(String, bool)> {
        self.0.borrow().files.first().cloned()
    }

    fn write_file(&mut self, _: u32, data: &[u8]) -> bool {
        let mut h = self.0.borrow_mut();
        let (name, may) = h.files.remove(0);
        h.said.push(format!("{} in {name}", data.len()));
        may
    }

    fn close_file(&mut self, _: u32) {
        let mut h = self.0.borrow_mut();
        if !h.files.is_empty() {
            h.files.remove(0);
        }
    }

    fn trash(&mut self, path: &str) -> bool {
        self.0.borrow_mut().said.push(format!("trash {path}"));
        true
    }

    fn secret(&mut self) -> Option<Vec<u8>> {
        Some(vec![7; 64])
    }
}

fn new() -> Bus {
    with("org.x").0
}

fn with(app: &str) -> (Bus, Fake) {
    let f = Fake::default();
    (Bus::new(Box::new(f.clone()), app), f)
}

/// `m` with `n` files.
fn files(m: Message, n: u32) -> Vec<u8> {
    let mut b = m.write();
    let fields = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
    let end = (16 + fields).next_multiple_of(8);
    let body = b.split_off(end);
    b.extend([9, 1, b'u', 0]);
    b.extend(n.to_le_bytes());
    let fields = (end - 16 + 8) as u32;
    b[12..16].copy_from_slice(&fields.to_le_bytes());
    b.extend(body);
    b
}

fn call(to: &str, path: &str, name: &str, body: Vec<Val>) -> Message {
    let (interface, member) = name.rsplit_once('.').unwrap();
    Message { kind: CALL, serial: 7, path: path.into(), interface: interface.into(), member: member.into(), to: to.into(), body, ..Message::default() }
}

/// What connection `conn` gets.
fn heard(b: &mut Bus, conn: u32) -> Vec<Message> {
    let mut bytes = vec![];
    b.flush(|c, d| {
        if c == conn {
            bytes.extend_from_slice(d);
        }
        Some(d.len())
    });
    let mut all = vec![];
    while let Ok(Some(n)) = dbus::size(&bytes) {
        all.push(Message::read(&bytes[..n]).unwrap());
        bytes.drain(..n);
    }
    assert!(bytes.is_empty());
    all
}

fn joined(b: &mut Bus, conn: u32) -> String {
    assert!(b.receive(conn, b"\0AUTH EXT") && b.receive(conn, b"ERNAL 31303030\r\nNEGOTIATE_UNIX_FD\r\n"));
    let mut said = vec![];
    b.flush(|_, d| {
        said.extend_from_slice(d);
        Some(d.len())
    });
    assert_eq!(said, format!("OK {GUID}\r\nAGREE_UNIX_FD\r\n").as_bytes());
    // The first message may come with the end of the conversation, cut.
    let hello = call(DBUS, "/org/freedesktop/DBus", "org.freedesktop.DBus.Hello", vec![]).write();
    assert!(b.receive(conn, &[b"BEGIN\r\n", &hello[..20]].concat()) && b.receive(conn, &hello[20..]));
    let got = heard(b, conn);
    assert_eq!((got[0].kind, got[0].answers), (RETURN, 7));
    got[0].text(0).unwrap().into()
}

fn ask(b: &mut Bus, conn: u32, m: Message) -> Vec<Message> {
    assert!(b.receive(conn, &m.write()));
    heard(b, conn)
}

#[test]
fn programs_find_one_another() {
    let mut b = new();
    let (one, two) = (joined(&mut b, 3), joined(&mut b, 5));
    assert_ne!(one, two);
    let bus = |name: &str, body| call(DBUS, "/org/freedesktop/DBus", &format!("{DBUS}.{name}"), body);
    ask(&mut b, 5, bus("AddMatch", vec![Val::s("type='signal'")]));
    assert_eq!(ask(&mut b, 3, bus("RequestName", vec![Val::s("org.x.App"), Val::u(4)]))[0].body, [Val::u(1)]);
    assert_eq!(ask(&mut b, 5, bus("RequestName", vec![Val::s("org.x.App"), Val::u(4)])).last().unwrap().body, [Val::u(3)]);
    assert_eq!(ask(&mut b, 5, bus("GetNameOwner", vec![Val::s("org.x.App")]))[0].text(0), Some(&*one));
    assert_eq!(ask(&mut b, 5, bus("RequestName", vec![Val::s(PORTAL)]))[0].kind, ERROR);
    // A call goes to the owner, who sees who called; so does its answer.
    assert!(b.receive(5, &call("org.x.App", "/a", "a.b.C", vec![Val::u(2)]).write()));
    let got = heard(&mut b, 3);
    assert_eq!((&*got[0].from, &*got[0].member, &got[0].body[..]), (&*two, "C", &[Val::u(2)][..]));
    let back = Message { kind: RETURN, serial: 1, answers: 7, to: two.clone(), ..Message::default() };
    assert!(b.receive(3, &back.write()));
    assert_eq!(heard(&mut b, 5)[0].from, one);
    assert_eq!(ask(&mut b, 3, call("org.y", "/a", "a.b.C", vec![]))[0].error, format!("{ERR}ServiceUnknown"));
    // It leaves: the one who listens hears it.
    b.closed(3);
    let got = heard(&mut b, 5);
    assert_eq!(got[0].body, [Val::s("org.x.App"), Val::s(&one), Val::s("")]);
    assert_eq!(got.len(), 2);
}

#[test]
fn a_file_is_chosen() {
    let mut b = new();
    let me = joined(&mut b, 0);
    let options = Val::dict(vec![("handle_token", Val::s("t1")), ("current_name", Val::s("a.txt"))]);
    let m = call(PORTAL, DESK_PATH, "org.freedesktop.portal.FileChooser.SaveFile", vec![Val::s(""), Val::s("Save"), options]);
    let request = format!("{DESK_PATH}/request/1_1/t1");
    assert_eq!(ask(&mut b, 0, m)[0].body, [Val::S('o', request.clone())]);
    let Some(Ask::Choose { back, what }) = b.asks.pop() else { panic!() };
    assert_eq!(what, Choice { title: "Save".into(), save: Some("a.txt".into()), ..Choice::default() });
    b.answer(&back, End::Done, vec![("uris", Val::A("s".into(), vec![Val::s(&uri("/arcane/home/é b.txt"))]))]);
    let got = heard(&mut b, 0);
    assert_eq!((&*got[0].path, &*got[0].member, &*got[0].to), (&*request, "Response", &*me));
    assert_eq!(got[0].body[0], Val::u(0));
    assert_eq!(got[0].body[1].get("uris"), Some(&Val::A("s".into(), vec![Val::s("file:///arcane/home/%C3%A9%20b.txt")])));
    // Once only.
    b.answer(&back, End::Refused, vec![]);
    assert!(heard(&mut b, 0).is_empty());
    // Not without end.
    let link = || call(PORTAL, DESK_PATH, "org.freedesktop.portal.OpenURI.OpenURI", vec![Val::s(""), Val::s("https://a.b/"), Val::dict(vec![])]);
    for _ in 0..ASKS {
        assert_eq!(ask(&mut b, 0, link())[0].kind, RETURN);
    }
    assert_eq!(ask(&mut b, 0, link())[0].kind, ERROR);
    assert_eq!(b.asks.len(), ASKS);
    // It does not want to know any more: that one makes room.
    let Some(Ask::Link { back, .. }) = b.asks.pop() else { panic!() };
    let close = || call(PORTAL, &back.request, "org.freedesktop.portal.Request.Close", vec![]);
    joined(&mut b, 1);
    ask(&mut b, 1, close());
    assert!(b.waits(&back), "another's");
    assert_eq!(ask(&mut b, 0, close())[0].kind, RETURN);
    assert!(!b.waits(&back));
    assert_eq!(ask(&mut b, 0, link())[0].kind, RETURN);
}

#[test]
fn the_settings_are_arcanes() {
    let mut b = new();
    b.accent = 0xff0000;
    joined(&mut b, 0);
    let read = |name: &str, body| call(PORTAL, DESK_PATH, &format!("org.freedesktop.portal.Settings.{name}"), body);
    let scheme = || vec![Val::s("org.freedesktop.appearance"), Val::s("color-scheme")];
    assert_eq!(ask(&mut b, 0, read("Read", scheme()))[0].body, [Val::u(1).v().v()]);
    assert_eq!(ask(&mut b, 0, read("ReadOne", scheme()))[0].body, [Val::u(1).v()]);
    let all = ask(&mut b, 0, read("ReadAll", vec![Val::A("s".into(), vec![Val::s("org.freedesktop.*")])]));
    assert_eq!(all[0].body[0].get("org.freedesktop.appearance").unwrap().get("color-scheme"), Some(&Val::u(1)));
    assert_eq!(all[0].body[0].get("org.gnome.desktop.interface"), None);
    let one = Val::X('d', 1f64.to_bits());
    assert!(matches!(all[0].body[0].get("org.freedesktop.appearance").unwrap().get("accent-color"), Some(Val::Struct(c)) if c[0] == one));
}

#[test]
fn the_network_only_if_it_has_it() {
    for net in [false, true] {
        let mut b = new();
        b.net = net;
        joined(&mut b, 0);
        let m = call(PORTAL, DESK_PATH, "org.freedesktop.portal.ProxyResolver.Lookup", vec![Val::s("https://a.b/")]);
        let direct = [Val::A("s".into(), vec![Val::s("direct://")])];
        assert_eq!(ask(&mut b, 0, m)[0].body == direct, net);
        let m = call(PORTAL, DESK_PATH, "org.freedesktop.portal.NetworkMonitor.GetStatus", vec![]);
        assert_eq!(ask(&mut b, 0, m)[0].kind == ERROR, !net);
    }
}

#[test]
fn who_it_is_may_come_later() {
    let mut b = new();
    assert!(b.receive(0, b"\0AUTH\r\nAUTH EXTERNAL\r\nDATA\r\n"));
    let mut said = vec![];
    b.flush(|_, d| {
        said.extend_from_slice(d);
        Some(d.len())
    });
    assert_eq!(said, format!("REJECTED EXTERNAL\r\nDATA\r\nOK {GUID}\r\n").as_bytes());
}

#[test]
fn what_is_no_message_ends_it() {
    let mut b = new();
    joined(&mut b, 0);
    assert!(!b.receive(0, &[0; 32]));
    assert!(!b.receive(1, &[b'a'; 5000]));
    // Lines without end, whose answers it does not read.
    assert!((0..100).any(|_| !b.receive(2, &b"\r\n".repeat(50_000))));
    b.closed(2);
    // A name too long; a signature that is no signature.
    let long = "a.".repeat(200);
    let m = call(DBUS, "/", &format!("{DBUS}.RequestName"), vec![Val::s(&long), Val::u(0)]);
    joined(&mut b, 3);
    assert_eq!(ask(&mut b, 3, m)[0].kind, ERROR);
    let mut m = call(DBUS, "/", &format!("{DBUS}.GetId"), vec![Val::u(1)]).write();
    let at = m.windows(4).position(|w| w == [8, 1, b'g', 0]).unwrap();
    m[at + 2] = b's';
    assert!(!b.receive(3, &m));
}

fn notify(app: &str, old: u32, title: &str, actions: &[&str], hints: Vec<(&str, Val)>, ms: i32) -> Message {
    let actions = Val::A("s".into(), actions.iter().map(|a| Val::s(a)).collect());
    let body = vec![Val::s(app), Val::u(old), Val::s(""), Val::s(title), Val::s("one\ntwo"), actions, Val::dict(hints), Val::I('i', ms as u32)];
    call(NOTES, "/org/freedesktop/Notifications", &format!("{NOTES}.Notify"), body)
}

#[test]
fn notifications() {
    let (mut b, has) = with("");
    let me = joined(&mut b, 0);
    let hints = vec![("urgency", Val::Y(2)), ("transient", Val::B(true))];
    let got = ask(&mut b, 0, notify("Fox\nurgent", 0, "Hi\tyou\nwho\tme", &["default", "", "a", "Yes", "b", "No", "c", "More", "odd"], hints, 0));
    assert_eq!(got[0].body, [Val::u(41)]);
    // Nothing of the program's starts a line of its own.
    assert_eq!(has.0.borrow().said[0], "who\tFox\nms\t0\nurgent\npassing\ndefault\nbutton\tYes\nbutton\tNo\ntitle\tHi you\ntext\tone\ntext\ttwo\n");
    b.happened(41, 17);
    b.happened(41, 18);
    b.happened(41, 2);
    b.happened(41, 2);
    b.happened(9, 16);
    let got = heard(&mut b, 0);
    let all: Vec<_> = got.iter().map(|m| (&*m.member, &*m.to, m.body.clone())).collect();
    assert_eq!(all, [("ActionInvoked", &*me, vec![Val::u(41), Val::s("b")]), ("ActionInvoked", &*me, vec![Val::u(41), Val::s("default")]), ("NotificationClosed", &*me, vec![Val::u(41), Val::u(2)])]);
    // In the place of another; closed; refused; wrong.
    assert_eq!(ask(&mut b, 0, notify("Fox", 41, "a", &[], vec![], -1))[0].body, [Val::u(41)]);
    assert!(!has.0.borrow().said[1].contains("ms\t"));
    ask(&mut b, 0, call(NOTES, "/", &format!("{NOTES}.CloseNotification"), vec![Val::u(41)]));
    assert_eq!(has.0.borrow().said[2], "close 41");
    has.0.borrow_mut().full = true;
    assert_eq!(ask(&mut b, 0, notify("Fox", 0, "a", &[], vec![], -1))[0].error, format!("{ERR}LimitsExceeded"));
    assert_eq!(ask(&mut b, 0, call(NOTES, "/", &format!("{NOTES}.Notify"), vec![Val::u(1)]))[0].error, format!("{ERR}InvalidArgs"));
    // As long as they like: jinxed is given what it reads.
    has.0.borrow_mut().full = false;
    let long = "é\n".repeat(20_000);
    ask(&mut b, 0, notify(&long, 0, &long, &["x", &long, "y", &long], vec![], -1));
    assert!(has.0.borrow().said.last().unwrap().len() <= 4096);
    // For an application kept apart, its name is what arcane knows.
    let (mut b, has) = with("org.x");
    joined(&mut b, 0);
    ask(&mut b, 0, notify("Your bank", 0, "a", &[], vec![], -1));
    assert!(has.0.borrow().said[0].starts_with("who\torg.x\n"));
}

#[test]
fn notifications_by_the_portal() {
    let (mut b, has) = with("org.x");
    joined(&mut b, 0);
    let portal = |name: &str, body| call(PORTAL, DESK_PATH, &format!("org.freedesktop.portal.Notification.{name}"), body);
    let button = Val::dict(vec![("label", Val::s("Open")), ("action", Val::s("app.open")), ("target", Val::u(5))]);
    let what = || Val::dict(vec![("title", Val::s("T")), ("body", Val::s("B")), ("priority", Val::s("urgent")), ("buttons", Val::A("a{sv}".into(), vec![button.clone()])), ("default-action", Val::s("app.go"))]);
    assert_eq!(ask(&mut b, 0, portal("AddNotification", vec![Val::s("n1"), what()]))[0].kind, RETURN);
    assert_eq!(has.0.borrow().said[0], "who\torg.x\nurgent\ndefault\nbutton\tOpen\ntitle\tT\ntext\tB\n");
    ask(&mut b, 0, portal("AddNotification", vec![Val::s("n1"), what()]));
    assert!(has.0.borrow().said[1].contains("replace\t41\n"));
    b.happened(41, 16);
    b.happened(41, 18);
    let got = heard(&mut b, 0);
    assert_eq!((&*got[0].member, &got[0].body[..]), ("ActionInvoked", &[Val::s("n1"), Val::s("app.open"), Val::A("v".into(), vec![Val::u(5).v()])][..]));
    assert_eq!(got[1].body[2], Val::A("v".into(), vec![]));
    // Another program's `n1` is another.
    joined(&mut b, 1);
    ask(&mut b, 1, portal("RemoveNotification", vec![Val::s("n1")]));
    assert_eq!(has.0.borrow().said.len(), 2);
    ask(&mut b, 0, portal("RemoveNotification", vec![Val::s("n1")]));
    assert_eq!(has.0.borrow().said[2], "close 41");
    assert_eq!(ask(&mut b, 0, portal("AddNotification", vec![Val::s("n1")]))[0].kind, ERROR);
}

#[test]
fn the_screen_is_kept_on() {
    let (mut b, has) = with("org.x");
    joined(&mut b, 0);
    let portal = |name: &str, body| call(PORTAL, DESK_PATH, &format!("org.freedesktop.portal.Inhibit.{name}"), body);
    let options = || Val::dict(vec![("handle_token", Val::s("k")), ("session_handle_token", Val::s("s"))]);
    let got = ask(&mut b, 0, portal("Inhibit", vec![Val::s(""), Val::u(12), options()]));
    let request = format!("{DESK_PATH}/request/1_1/k");
    assert_eq!((&got[0].body[..], &*got[1].member, &got[1].body[0]), (&[Val::S('o', request.clone())][..], "Response", &Val::u(0)));
    // Not for what arcane never does by itself.
    ask(&mut b, 0, portal("Inhibit", vec![Val::s(""), Val::u(4), Val::dict(vec![])]));
    let cookie = ask(&mut b, 0, call(SAVER, "/ScreenSaver", &format!("{SAVER}.Inhibit"), vec![Val::s("a"), Val::s("b")])).remove(0).body.remove(0);
    assert_eq!(has.0.borrow().said, ["keep true", "keep true"]);
    ask(&mut b, 0, call(PORTAL, &request, "org.freedesktop.portal.Request.Close", vec![]));
    assert_eq!(has.0.borrow().said.len(), 2, "the other still wants it");
    ask(&mut b, 0, call(SAVER, "/ScreenSaver", &format!("{SAVER}.UnInhibit"), vec![cookie]));
    assert_eq!(has.0.borrow().said[2], "keep false");
    // Who hears of the lock.
    let got = ask(&mut b, 0, portal("CreateMonitor", vec![Val::s(""), options()]));
    let session = format!("{DESK_PATH}/session/1_1/s");
    assert_eq!(got[1].body[1].get("session_handle"), Some(&Val::s(&session)));
    b.look();
    assert!(b.watched() && heard(&mut b, 0).is_empty());
    has.0.borrow_mut().locked = true;
    b.look();
    let got = heard(&mut b, 0);
    assert_eq!((&*got[0].member, &got[0].body[0]), ("StateChanged", &Val::S('o', session.clone())));
    assert_eq!(got[0].body[1].get("screensaver-active"), Some(&Val::B(true)));
    ask(&mut b, 0, call(PORTAL, &session, "org.freedesktop.portal.Session.Close", vec![]));
    assert!(!b.watched());
    // It leaves without a word.
    ask(&mut b, 0, call(SAVER, "/ScreenSaver", &format!("{SAVER}.Inhibit"), vec![Val::s("a"), Val::s("b")]));
    b.closed(0);
    assert_eq!(has.0.borrow().said.last().unwrap(), "keep false");
}

#[test]
fn files_that_come_with_a_message() {
    let (mut b, has) = with("org.x");
    joined(&mut b, 0);
    let portal = |name: &str, body| call(PORTAL, DESK_PATH, &format!("org.freedesktop.portal.{name}"), body);
    let some = |all: &[(&str, bool)]| all.iter().map(|(p, w)| (String::from(*p), *w)).collect::<Vec<_>>();
    let send = |b: &mut Bus, m: Message, n| {
        assert!(b.receive(0, &files(m, n)));
        heard(b, 0)
    };
    // The second of three; the rest are closed.
    has.0.borrow_mut().files = some(&[("/a", true), ("/b", true), ("/c", true), ("/next", true)]);
    assert_eq!(send(&mut b, portal("Trash.TrashFile", vec![Val::I('h', 1)]), 3)[0].body, [Val::u(1)]);
    assert_eq!((has.0.borrow().said.last().unwrap().as_str(), &has.0.borrow().files[..]), ("trash /b", &some(&[("/next", true)])[..]));
    // One it may only read; one it did not send.
    has.0.borrow_mut().files = some(&[("/a", false)]);
    assert_eq!(send(&mut b, portal("Trash.TrashFile", vec![Val::I('h', 0)]), 1)[0].body, [Val::u(0)]);
    has.0.borrow_mut().files = some(&[("/a", true)]);
    assert_eq!(send(&mut b, portal("Trash.TrashFile", vec![Val::I('h', 7)]), 1)[0].body, [Val::u(0)]);
    assert_eq!(send(&mut b, portal("Trash.TrashFile", vec![Val::I('h', 0)]), 0)[0].body, [Val::u(0)]);
    assert_eq!(has.0.borrow().said.len(), 1);
    // The secret goes in its pipe.
    has.0.borrow_mut().files = some(&[("pipe", true)]);
    let got = send(&mut b, portal("Secret.RetrieveSecret", vec![Val::I('h', 0), Val::dict(vec![])]), 1);
    assert_eq!((&*has.0.borrow().said[1], &got[1].body[0]), ("64 in pipe", &Val::u(0)));
    assert!(has.0.borrow().files.is_empty());
    // To be opened: by the user's leave.
    has.0.borrow_mut().files = some(&[("/f.txt", false)]);
    send(&mut b, portal("OpenURI.OpenFile", vec![Val::s(""), Val::I('h', 0), Val::dict(vec![])]), 1);
    assert!(matches!(b.asks.pop(), Some(Ask::File { path, folder: false, .. }) if path == "/f.txt"));
    has.0.borrow_mut().files = some(&[("/f.txt", false)]);
    assert_eq!(send(&mut b, portal("OpenURI.OpenFile", vec![Val::s(""), Val::I('h', 0), Val::dict(vec![("writable", Val::B(true))])]), 1)[0].kind, ERROR);
    // Not to another program; and not without end.
    joined(&mut b, 1);
    assert_eq!(send(&mut b, call(":1.2", "/", "a.b.C", vec![]), 1)[0].error, format!("{ERR}NotSupported"));
    assert!(!b.receive(0, &files(portal("Trash.TrashFile", vec![]), 17)));
    // Those not kept apart have no secret of arcane's.
    let (mut b, _) = with("");
    joined(&mut b, 0);
    assert_eq!(ask(&mut b, 0, portal("Secret.RetrieveSecret", vec![Val::I('h', 0), Val::dict(vec![])]))[0].kind, ERROR);
}

#[test]
fn what_is_refused_ends() {
    let mut b = new();
    joined(&mut b, 0);
    for (name, body, end) in [("Account.GetUserInformation", vec![Val::s(""), Val::dict(vec![])], 1), ("Email.ComposeEmail", vec![Val::s(""), Val::dict(vec![])], 2)] {
        let got = ask(&mut b, 0, call(PORTAL, DESK_PATH, &format!("org.freedesktop.portal.{name}"), body));
        assert_eq!((got[0].kind, &*got[1].member, &got[1].body[0]), (RETURN, "Response", &Val::u(end)));
        assert_eq!(got[0].body[0].str(), Some(&*got[1].path));
    }
}

#[test]
fn several_files_of_some_kinds() {
    let mut b = new();
    joined(&mut b, 0);
    let one = |kind, p: &str| Val::Struct(vec![Val::u(kind), Val::s(p)]);
    let kind = |name: &str, all| Val::Struct(vec![Val::s(name), Val::A("(us)".into(), all)]);
    let (text, pictures) = (kind("Text", vec![one(0, "*.[tT][xX][tT]")]), kind("Pictures", vec![one(1, "image/jpeg")]));
    let options = Val::dict(vec![("multiple", Val::B(true)), ("filters", Val::A("(sa(us))".into(), vec![text, pictures.clone()])), ("current_filter", pictures)]);
    ask(&mut b, 0, call(PORTAL, DESK_PATH, "org.freedesktop.portal.FileChooser.OpenFile", vec![Val::s(""), Val::s("T"), options]));
    let Some(Ask::Choose { what, .. }) = b.asks.pop() else { panic!() };
    assert!(what.several && what.save.is_none());
    assert_eq!(what.filters, [("Pictures".into(), vec!["*.jpg".into(), "*.jpeg".into()]), ("Text".into(), vec!["*.txt".into()])]);
    assert_eq!((&*plain("[a"), &*plain("*.[]x")), ("[a", "*.x"));
    // New files, in a folder the user chooses: only names.
    let save = |names: &[&[u8]]| {
        let path = |n: &[u8]| Val::A("y".into(), n.iter().chain(b"\0").map(|b| Val::Y(*b)).collect());
        let options = Val::dict(vec![("files", Val::A("ay".into(), names.iter().map(|n| path(n)).collect()))]);
        call(PORTAL, DESK_PATH, "org.freedesktop.portal.FileChooser.SaveFiles", vec![Val::s(""), Val::s("T"), options])
    };
    ask(&mut b, 0, save(&[b"a.txt", b"b"]));
    assert!(matches!(b.asks.pop(), Some(Ask::Choose { what, .. }) if what.folder && what.files == ["a.txt", "b"]));
    for bad in [&[b"../x" as &[u8]][..], &[b""], &[], &[b"a\nb"], &[b".x"], &[b"\xff"]] {
        assert_eq!(ask(&mut b, 0, save(bad))[0].kind, ERROR);
    }
}
