use super::*;

#[test]
fn every_table_has_a_character_per_key() {
    for (l, name, _) in LAYOUTS {
        let t = table(l);
        for (level, s) in [("plain", t.plain), ("shift", t.shift)] {
            assert_eq!(s.chars().count(), 0x3A, "{name} {level}");
        }
        assert!(t.altgr.iter().all(|k| (k.0 as usize) < 0x3A && k.1 != '\0'), "{name} altgr");
        // The keys that are the same everywhere.
        assert_eq!(char_of(l, 0x39, Level::Plain), Some(' '), "{name}");
        assert_eq!(char_of(l, 0x0E, Level::Plain), None, "{name}: backspace is not a character");
        assert_eq!(char_of(l, 0x24, Level::Plain), Some('j'), "{name}");
        assert_eq!(char_of(l, 0x2E, Level::Plain), Some('c'), "{name}: Ctrl+C stays");
        assert_eq!(char_of(l, 0x26, Level::Plain), Some('l'), "{name}: Ctrl+L stays");
        assert_eq!(named(name), Some(l));
        assert_eq!(super::name(l), name);
    }
}

#[test]
fn layouts_differ_where_they_should() {
    let p = |l, code| char_of(l, code, Level::Plain);
    let s = |l, code| char_of(l, code, Level::Shift);
    let g = |l, code| char_of(l, code, Level::AltGr);
    // The top-left letters: QWERTY, AZERTY, QWERTZ.
    assert_eq!([p(Layout::Us, 0x10), p(Layout::Fr, 0x10), p(Layout::De, 0x15)], [Some('q'), Some('a'), Some('z')]);
    assert_eq!(p(Layout::Fr, 0x1E), Some('q'));
    assert_eq!(p(Layout::Fr, 0x27), Some('m'));
    assert_eq!(p(Layout::Fr, 0x32), Some(','));
    // AZERTY digits need Shift.
    assert_eq!((p(Layout::Fr, 0x02), s(Layout::Fr, 0x02)), (Some('&'), Some('1')));
    assert_eq!(p(Layout::Fr, 0x03), Some('é'));
    assert_eq!(g(Layout::Fr, 0x0B), Some('@'));
    assert_eq!(g(Layout::Fr, 0x04), Some('#'));
    assert_eq!(g(Layout::Fr, 0x12), Some('€'));
    assert_eq!(s(Layout::Uk, 0x03), Some('"'));
    assert_eq!(s(Layout::Uk, 0x04), Some('£'));
    assert_eq!(s(Layout::Uk, 0x28), Some('@'));
    assert_eq!(g(Layout::De, 0x10), Some('@'));
    assert_eq!(p(Layout::De, 0x2C), Some('y'));
    assert_eq!(p(Layout::Es, 0x27), Some('ñ'));
    assert_eq!(g(Layout::Es, 0x03), Some('@'));
    assert_eq!(p(Layout::Us, ISO_KEY), Some('\\'));
    assert_eq!((p(Layout::Fr, ISO_KEY), s(Layout::Fr, ISO_KEY)), (Some('<'), Some('>')));
    assert_eq!(g(Layout::De, ISO_KEY), Some('|'));
    assert_eq!(p(Layout::Us, 0x58), None, "past the table");
}

#[test]
fn the_current_layout() {
    assert_eq!(current(), Layout::Us);
    set_current(Layout::Fr);
    assert_eq!(current(), Layout::Fr);
    set_current(Layout::Us);
}
