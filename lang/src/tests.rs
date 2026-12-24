use super::*;
use std::collections::HashSet;
use std::string::{String, ToString};
use std::vec::Vec;

/// English words with a second meaning, outside the tables.
const AGAIN: [&Row; 5] = [&desk::NO_INPUT, &web::START, &web::BLOCKED, &web::ON, &web::OFF];

fn rows() -> impl Iterator<Item = &'static Row> {
    TABLES.iter().flat_map(|t| t.iter()).chain([&shell::HELP]).chain(AGAIN)
}

/// The numbers of a text's arguments, in order: `{}` counts up.
fn holes(s: &str) -> Vec<usize> {
    let mut next = 0;
    let mut all: Vec<usize> = s
        .split('{')
        .skip(1)
        .filter_map(|p| match p.as_bytes() {
            [b'}', ..] => {
                next += 1;
                Some(next - 1)
            }
            [d @ b'0'..=b'9', b'}', ..] => Some((d - b'0') as usize),
            _ => None,
        })
        .collect();
    all.sort();
    all
}

#[test]
fn every_text_is_once_and_in_every_language() {
    let mut seen = HashSet::new();
    let ends = |s: &str| (s.starts_with(' '), s.starts_with('\n'), s.starts_with(','), s.ends_with(' '), s.ends_with('\n'));
    for row in rows() {
        assert!(seen.insert(row[0]) || AGAIN.contains(&row), "twice: {:?}", row[0]);
        for s in row {
            assert!(!s.is_empty(), "no text for {:?}", row[0]);
            assert_eq!(holes(s), holes(row[0]), "{s:?}");
            assert_eq!(ends(s), ends(row[0]), "{s:?}");
            assert_eq!(s.contains('…'), row[0].contains('…'), "{s:?}");
        }
    }
}

#[test]
fn the_font_has_every_letter() {
    for s in rows().flatten() {
        for c in s.chars() {
            let known = matches!(c, '\n' | ' '..='~' | '\u{A0}'..='\u{FF}' | '€' | '‚' | '„' | '…' | '‘' | '’' | '“' | '”' | '–' | '—' | 'Œ' | 'œ' | 'Ÿ');
            assert!(known, "{c:?} in {s:?}");
        }
    }
}

/// French: a typographic apostrophe, and a space before : ; ! ? and %.
#[test]
fn the_french_is_set_as_french_is() {
    for row in rows() {
        let s = row[1];
        let c: Vec<char> = s.chars().collect();
        for i in 1..c.len() {
            let after = c.get(i + 1).copied().unwrap_or(' ');
            assert!(c[i] != '\'' || !c[i - 1].is_alphabetic() || !after.is_alphabetic(), "{s:?}");
            if matches!(c[i], ':' | ';' | '!' | '?') && after.is_whitespace() {
                assert!(!c[i - 1].is_alphanumeric(), "no space before {:?}: {s:?}", c[i]);
            }
        }
    }
}

#[test]
fn help_fits_a_line_of_the_text_screen_and_names_the_same_commands() {
    let commands = |s: &str| -> Vec<String> {
        let own = s.lines().filter(|l| l.starts_with("  ") && !l.starts_with("   "));
        own.map(|l| l.split_whitespace().next().unwrap().to_string()).collect()
    };
    for s in &shell::HELP[1..] {
        assert_eq!(commands(s), commands(shell::HELP[0]));
        for l in s.lines() {
            assert!(l.chars().count() < 80, "{l:?}");
        }
    }
}

#[test]
fn a_text_follows_the_language() {
    assert_eq!(t!("not found"), "not found");
    set(1);
    assert_eq!(t!("not found"), "introuvable");
    assert_eq!(key!("not found"), "not found");
    assert_eq!(tr("not found"), "introuvable");
    assert!(missed().is_empty());
    assert_eq!(tr("no row has this"), "no row has this");
    assert_eq!(missed(), ["no row has this"]);
    // Japanese is known, not spoken: English.
    set(4);
    assert_eq!(t!("not found"), "not found");
    set(usize::MAX);
    assert_eq!(current(), LANGUAGES.len() - 1);
}

#[test]
fn say_puts_each_argument_in_its_place() {
    let said = |text, args: &[&dyn Display]| {
        let mut s = String::new();
        s.say(text, args).unwrap();
        s
    };
    assert_eq!(said("a {} b {}", &[&1, &"x"]), "a 1 b x");
    assert_eq!(said("{1} then {0}", &[&1, &2]), "2 then 1");
    assert_eq!(said("{} {} {9}", &[&1]), "1  ", "too few");
    assert_eq!(said("{ {x} {", &[&1]), "{ {x} {");
    // The noun's end follows the last number: 0 is singular in French only.
    let ends = |l| {
        set(l);
        [0, 1, 2, 10].map(|n| said("{} item{|s}, {} cit{y|ies}", &[&n, &1]))
    };
    assert_eq!(ends(0), ["0 items, 1 city", "1 item, 1 city", "2 items, 1 city", "10 items, 1 city"]);
    assert_eq!(ends(1)[..2], ["0 item, 1 city", "1 item, 1 city"]);
    assert_eq!(ends(3)[0], "0 items, 1 city");
    assert_eq!(text!("{} blocked", 0), "0 blockiert");
    set(1);
    assert_eq!([0, 1, 2].map(|n| text!("done · {} blocked", n)), ["terminé · 0 bloqué", "terminé · 1 bloqué", "terminé · 2 bloqués"]);
    assert_eq!(text!("disk: {} KiB, {} KiB used, {} file{|s}, {} folder{|s}", 64, 1, 0, 2), "disque : 64 Kio, 1 Kio utilisé, 0 fichier, 2 dossiers");
    set(0);
    assert_eq!(said("é{}é", &[&"{}"]), "é{}é", "an argument is no text");
    set(1);
    assert_eq!(told!("line {}: too long", 3).to_string(), "ligne 3 : trop longue");
    let mut s = String::new();
    sayln!(s, "stop: no task {}", 7).unwrap();
    assert_eq!(s, "stop : pas de tâche 7\n");
}

#[test]
fn days_and_files() {
    let day = |l| {
        set(l);
        String::from_utf8(date(*b"2026-12-24").to_vec()).unwrap()
    };
    assert_eq!([0, 1, 2, 3, 4].map(day), ["2026-12-24", "24/12/2026", "24/12/2026", "24.12.2026", "2026-12-24"]);
    // Japanese is shown in English, its numbers too.
    assert_eq!([0, 1, 2, 3, 4].map(|l| { set(l); point() }), ['.', ',', ',', ',', '.']);
    assert_eq!(in_region(b"region 1\nlanguage french\nkeyboard fr\n"), 1);
    for bad in [&b""[..], b"language", b"language klingon\n", b"language \xFF\xFE", b"\nlanguage", b"xlanguage french"] {
        assert_eq!(in_region(bad), 0);
    }
}
