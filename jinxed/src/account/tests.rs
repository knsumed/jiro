use super::*;

const SALT: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

fn file(a: &Account) -> String {
    let mut out = [0u8; FILE_MAX];
    let n = write(a, &mut out);
    String::from_utf8(out[..n].to_vec()).unwrap()
}

fn fast(name: &str, pw: &[u8]) -> Account {
    make_with(name, pw, SALT, MIN_ROUNDS).unwrap()
}

#[test]
fn an_account_survives_its_file() {
    let a = fast("pao", b"arcane-test");
    let text = file(&a);
    assert!(text.starts_with("arcane account 1\nname pao\nrounds 1000\nsalt 000102030405060708090a0b0c0d0e0f\nhash "));
    assert_eq!(text.len(), 15 + 9 + 12 + 38 + 70);
    let b = parse(text.as_bytes()).unwrap();
    assert_eq!(a, b);
    assert_eq!(b.name(), "pao");
    assert!(check(&b, b"arcane-test"));
    assert!(!check(&b, b"arcane-tes"));
    assert!(!check(&b, b"arcane-test "));
    assert!(!check(&b, b""));
    // Without the last newline too.
    assert_eq!(parse(text.trim_end().as_bytes()), Ok(a));
}

#[test]
fn the_hash_is_pbkdf2_of_the_password() {
    let a = make_with("pao", b"password", *b"salt\0\0\0\0\0\0\0\0\0\0\0\0", 1000).unwrap();
    assert_eq!(a.hash, crate::sha256::pbkdf2(b"password", b"salt\0\0\0\0\0\0\0\0\0\0\0\0", 1000));
    assert_eq!(make("pao", b"x", SALT).unwrap().rounds, ROUNDS);
}

#[test]
fn names_and_passwords_are_checked() {
    assert_eq!(make_with("Pao", b"x", SALT, 1000), Err(Invalid::Name));
    assert_eq!(make_with("9pao", b"x", SALT, 1000), Err(Invalid::Name));
    assert_eq!(make_with("", b"x", SALT, 1000), Err(Invalid::Name));
    assert_eq!(make_with("abcdefghijklmnopq", b"x", SALT, 1000), Err(Invalid::Name));
    assert!(make_with("abcdefghijklmnop", b"x", SALT, 1000).is_ok());
    assert!(make_with("a_b-9", b"x", SALT, 1000).is_ok());
    assert_eq!(make_with("pao", b"", SALT, 1000), Err(Invalid::Password));
    assert_eq!(make_with("pao", &[b'a'; 65], SALT, 1000), Err(Invalid::Password));
    assert_eq!(make_with("pao", b"tab\there", SALT, 1000), Err(Invalid::Password));
    assert!(make_with("pao", &[b'a'; 64], SALT, 1000).is_ok());
}

#[test]
fn damaged_files_are_refused() {
    let good = file(&fast("pao", b"x"));
    let bad = |from: &str, to: &str| {
        let t = good.replacen(from, to, 1);
        assert_ne!(t, good, "{} not in the file", from);
        assert_eq!(parse(t.as_bytes()), Err(Damaged), "{:?}", t);
    };
    bad("rounds 1000", "rounds 999");
    bad("rounds 1000", "rounds 1000001");
    bad("rounds 1000", "rounds 4000000000");
    bad("rounds 1000", "rounds 01000");
    bad("rounds 1000", "rounds ");
    bad("rounds 1000", "rounds -1000");
    bad("salt 00", "salt 0");
    bad("salt 00", "salt 000");
    bad("salt 0001", "salt 000A");
    bad("name pao", "name Pao");
    bad("name pao", "name 9pao");
    bad("name pao", "name ");
    bad("name pao", "name abcdefghijklmnopq");
    bad("arcane account 1", "arcane account 2");
    bad("name pao\n", "");
    bad("hash ", "hash  ");
    bad("hash ", "hash\n");
    assert_eq!(parse(format!("{}extra\n", good).as_bytes()), Err(Damaged));
    assert_eq!(parse(&[b'x'; 300]), Err(Damaged));
    assert_eq!(parse(b""), Err(Damaged));
    assert_eq!(parse(&[0xFF, 0xFE]), Err(Damaged));
    let long_name = good.replacen("name pao", &format!("name {}", "a".repeat(300)), 1);
    assert_eq!(parse(long_name.as_bytes()), Err(Damaged));
}

#[test]
fn an_installed_arcane_without_its_account_lets_no_one_in() {
    assert!(matches!(when_missing(true), Some(Err(Damaged))));
    assert!(when_missing(false).is_none());
}
