//! The one account of arcane: a name and a password, kept as
//! PBKDF2-HMAC-SHA-256 with a random salt in `/arcane/system/account.txt`:
//!
//! ```text
//! arcane account 1
//! name pao
//! rounds 20000
//! salt 000102030405060708090a0b0c0d0e0f
//! hash <64 hex digits>
//! ```

use crate::sha256::pbkdf2;

#[cfg(test)]
mod tests;

pub const PATH: &str = "/arcane/system/account.txt";
/// Rounds for a new account.
pub const ROUNDS: u32 = 200_000;
pub const MIN_ROUNDS: u32 = 1000;
pub const MAX_ROUNDS: u32 = 1_000_000;
pub const MAX_NAME: usize = 16;
pub const MAX_PASSWORD: usize = 64;
/// The longest file `write` makes.
pub const FILE_MAX: usize = 160;

const FIRST: &str = "arcane account 1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Account {
    name: [u8; MAX_NAME],
    name_len: usize,
    pub rounds: u32,
    pub salt: [u8; 16],
    pub hash: [u8; 32],
}

/// The file is not an account jinxed can check (fail closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damaged;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Name,
    Password,
}

impl Account {
    pub fn name(&self) -> &str {
        // Only valid names (ASCII) are ever stored.
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }
}

/// 1 to 16 of a-z 0-9 _ -, starting with a letter.
pub fn valid_name(n: &str) -> bool {
    let b = n.as_bytes();
    (1..=MAX_NAME).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

/// 1 to 64 printable ASCII characters (space included).
pub fn valid_password(p: &[u8]) -> bool {
    (1..=MAX_PASSWORD).contains(&p.len()) && p.iter().all(|&c| (0x20..0x7F).contains(&c))
}

pub fn make(name: &str, password: &[u8], salt: [u8; 16]) -> Result<Account, Invalid> {
    make_with(name, password, salt, ROUNDS)
}

pub fn make_with(name: &str, password: &[u8], salt: [u8; 16], rounds: u32) -> Result<Account, Invalid> {
    if !valid_name(name) {
        return Err(Invalid::Name);
    }
    if !valid_password(password) {
        return Err(Invalid::Password);
    }
    let mut a = Account { name: [0; MAX_NAME], name_len: name.len(), rounds, salt, hash: [0; 32] };
    a.name[..name.len()].copy_from_slice(name.as_bytes());
    a.hash = pbkdf2(password, &salt, rounds);
    Ok(a)
}

/// True if `password` is the account's. Every byte is compared, so the
/// time taken does not say how much of it was right.
pub fn check(a: &Account, password: &[u8]) -> bool {
    if !valid_password(password) {
        return false;
    }
    let h = pbkdf2(password, &a.salt, a.rounds);
    h.iter().zip(a.hash.iter()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn put(out: &mut [u8], at: &mut usize, s: &[u8]) {
    out[*at..*at + s.len()].copy_from_slice(s);
    *at += s.len();
}

fn put_hex(out: &mut [u8], at: &mut usize, b: &[u8]) {
    const D: &[u8; 16] = b"0123456789abcdef";
    for &x in b {
        put(out, at, &[D[(x >> 4) as usize], D[(x & 15) as usize]]);
    }
}

/// The file for `a`; returns its length.
pub fn write(a: &Account, out: &mut [u8; FILE_MAX]) -> usize {
    let mut at = 0;
    put(out, &mut at, FIRST.as_bytes());
    put(out, &mut at, b"\nname ");
    put(out, &mut at, a.name().as_bytes());
    put(out, &mut at, b"\nrounds ");
    let mut digits = [0u8; 10];
    let mut n = a.rounds;
    let mut k = digits.len();
    loop {
        k -= 1;
        digits[k] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    put(out, &mut at, &digits[k..]);
    put(out, &mut at, b"\nsalt ");
    put_hex(out, &mut at, &a.salt);
    put(out, &mut at, b"\nhash ");
    put_hex(out, &mut at, &a.hash);
    put(out, &mut at, b"\n");
    at
}

fn hex_into(s: &str, out: &mut [u8]) -> Result<(), Damaged> {
    let b = s.as_bytes();
    if b.len() != out.len() * 2 {
        return Err(Damaged);
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        _ => Err(Damaged),
    };
    for (i, o) in out.iter_mut().enumerate() {
        *o = digit(b[2 * i])? << 4 | digit(b[2 * i + 1])?;
    }
    Ok(())
}

/// What jinxed makes of a missing account file. Every installed arcane has
/// one (the installer writes it before anything else), so on an installed
/// disk a missing file is a damaged one: no one gets in. Elsewhere (the USB
/// stick, a development disk) there is simply no account.
pub fn when_missing(installed: bool) -> Option<Result<Account, Damaged>> {
    installed.then_some(Err(Damaged))
}

/// Reads the file: exactly the five lines, in order (a last newline is
/// allowed). Anything else is damaged.
pub fn parse(text: &[u8]) -> Result<Account, Damaged> {
    if text.len() > FILE_MAX {
        return Err(Damaged);
    }
    let text = core::str::from_utf8(text).map_err(|_| Damaged)?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let mut lines = text.split('\n');
    let mut field = |key: &str| -> Result<&str, Damaged> {
        lines.next().and_then(|l| l.strip_prefix(key)).and_then(|l| l.strip_prefix(' ')).ok_or(Damaged)
    };
    if field("arcane account")? != "1" {
        return Err(Damaged);
    }
    let name = field("name")?;
    let rounds = field("rounds")?;
    let salt = field("salt")?;
    let hash = field("hash")?;
    if text.split('\n').count() != 5 || !valid_name(name) {
        return Err(Damaged);
    }
    if rounds.is_empty() || rounds.len() > 7 || !rounds.bytes().all(|c| c.is_ascii_digit()) || rounds.starts_with('0') {
        return Err(Damaged);
    }
    let rounds: u32 = rounds.parse().map_err(|_| Damaged)?;
    if !(MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds) {
        return Err(Damaged);
    }
    let mut a = Account { name: [0; MAX_NAME], name_len: name.len(), rounds, salt: [0; 16], hash: [0; 32] };
    a.name[..name.len()].copy_from_slice(name.as_bytes());
    hex_into(salt, &mut a.salt)?;
    hex_into(hash, &mut a.hash)?;
    Ok(a)
}
