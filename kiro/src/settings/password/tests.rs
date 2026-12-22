use super::*;

fn typed(p: &mut Password, s: &str, now: u64) -> Ask {
    let mut last = Ask::None;
    for c in s.chars() {
        last = p.key(if c == '\n' { Key::Enter } else { Key::Char(c) }, now);
    }
    last
}

#[test]
fn the_password_now_then_the_new_one_twice() {
    let mut p = Password::new();
    assert_eq!(typed(&mut p, "\n", 0), Ask::None, "nothing typed");
    assert_eq!(typed(&mut p, "old\n", 0), Ask::Check);
    assert_eq!(p.typed(), b"old");
    p.checked(true, 0);
    assert!(p.is_empty());
    assert_eq!(typed(&mut p, "\n", 0), Ask::None, "no empty password");
    assert_eq!(typed(&mut p, "new\n", 0), Ask::None);
    assert!(p.is_empty(), "the field is ready for the second time");
    assert_eq!(typed(&mut p, "new\n", 0), Ask::Change);
    assert_eq!(p.typed(), b"new");
    p.done("changed");
    assert!(p.is_empty() && p.note == "changed" && p.first == [0; MAX_PASSWORD]);
    assert_eq!(typed(&mut p, "new\n", 0), Ask::Check, "from the start again");
}

#[test]
fn a_wrong_one_waits_and_changes_nothing() {
    let mut p = Password::new();
    assert_eq!(typed(&mut p, "nope\n", 1000), Ask::Check);
    p.checked(false, 1000);
    assert_eq!(p.note, "wrong password, try again");
    assert_eq!(typed(&mut p, "old\n", 2999), Ask::None, "not yet");
    assert_eq!(p.note, "wrong password, try again", "still said");
    assert_eq!(typed(&mut p, "old\n", 3000), Ask::Check);
}

#[test]
fn two_new_ones_that_differ_start_the_new_one_again() {
    let mut p = Password::new();
    typed(&mut p, "old\n", 0);
    p.checked(true, 0);
    typed(&mut p, "new\n", 0);
    assert_eq!(typed(&mut p, "nex\n", 0), Ask::None);
    assert!(p.note.starts_with("not the same"));
    assert_eq!(typed(&mut p, "a longer one\n", 0), Ask::None);
    assert_eq!(typed(&mut p, "a longer\n", 0), Ask::None, "the start of it is not it");
    typed(&mut p, "x\n", 0);
    assert_eq!(typed(&mut p, "x\n", 0), Ask::Change);
}
