//! The letters jinxed's first font has, those of Windows-1252 (ASCII, the
//! accents of western Europe, and a few signs), and those of the PC's own
//! text mode (code page 437), one byte each. Text is UTF-8 everywhere else;
//! `gfx::Font` has more letters, for the graphics screen.

/// 0x80 to 0x9F; a space: nothing there.
const SIGNS: [char; 32] = [
    '€', ' ', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', ' ', 'Ž', ' ', ' ', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›',
    'œ', ' ', 'ž', 'Ÿ',
];

/// 0x80 to 0xFF as the PC's own font has them in text mode (code page
/// 437), or the letter without its accent.
#[rustfmt::skip]
const VGA: [u8; 128] = [
    0x45, 0x20, 0x2C, 0x9F, 0x22, 0x2E, 0x2B, 0x2B, 0x5E, 0x25, 0x53, 0x3C, 0x4F, 0x20, 0x5A, 0x20,
    0x20, 0x27, 0x27, 0x22, 0x22, 0xFA, 0x2D, 0x2D, 0x7E, 0x54, 0x73, 0x3E, 0x6F, 0x20, 0x7A, 0x59,
    0x20, 0xAD, 0x9B, 0x9C, 0x6F, 0x9D, 0x7C, 0x15, 0x22, 0x63, 0xA6, 0xAE, 0xAA, 0x2D, 0x72, 0x2D,
    0xF8, 0xF1, 0xFD, 0x33, 0x27, 0xE6, 0x14, 0xFA, 0x2C, 0x31, 0xA7, 0xAF, 0xAC, 0xAB, 0x3F, 0xA8,
    0x41, 0x41, 0x41, 0x41, 0x8E, 0x8F, 0x92, 0x80, 0x45, 0x90, 0x45, 0x45, 0x49, 0x49, 0x49, 0x49,
    0x44, 0xA5, 0x4F, 0x4F, 0x4F, 0x4F, 0x99, 0x78, 0x4F, 0x55, 0x55, 0x55, 0x9A, 0x59, 0x50, 0xE1,
    0x85, 0xA0, 0x83, 0x61, 0x84, 0x86, 0x91, 0x87, 0x8A, 0x82, 0x88, 0x89, 0x8D, 0xA1, 0x8C, 0x8B,
    0x64, 0xA4, 0x95, 0xA2, 0x93, 0x6F, 0x94, 0xF6, 0x6F, 0x97, 0xA3, 0x96, 0x81, 0x79, 0x70, 0x98,
];

/// The cell that shows `c`, or one that looks like it.
pub fn code(c: char) -> Option<u8> {
    Some(match c {
        ' '..='~' => c as u8,
        '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' => b' ',
        '\u{ad}' | '‐' | '‑' | '‒' | '−' => b'-',
        '\u{a1}'..='\u{ff}' => c as u8,
        '′' => b'\'',
        '″' => b'"',
        _ => 0x80 + SIGNS.iter().position(|&s| s == c)? as u8,
    })
}

/// What cell `b` shows; a space for none.
pub fn letter(b: u8) -> char {
    match b {
        0x20..=0x7E | 0xA1..=0xAC | 0xAE.. => b as char,
        0x80..=0x9F => SIGNS[b as usize - 0x80],
        _ => ' ',
    }
}

/// 0x01 to 0x1F, then 0x7F to 0xFF, as the PC's text mode shows them.
const PC_LOW: &str = "☺☻♥♦♣♠•◘○◙♂♀♪♫☼►◄↕‼¶§▬↨↑↓→←∟↔▲▼";
const PC_HIGH: &str = "⌂ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// The PC's character for `c`, or one that looks like it.
pub fn pc(c: char) -> u8 {
    let c = match c {
        ' '..='~' => return c as u8,
        '\0' => return b' ',
        // Its lines are light or double, its corners square.
        '\u{2550}'..='\u{256c}' => c,
        '━' | '┄' | '┅' | '┈' | '┉' | '╌' | '╍' | '╴' | '╶' | '╸' | '╺' | '╼' | '╾' => '─',
        '┃' | '┆' | '┇' | '┊' | '┋' | '╎' | '╏' | '╵' | '╷' | '╹' | '╻' | '╽' | '╿' => '│',
        '\u{250c}'..='\u{250f}' | '╭' => '┌',
        '\u{2510}'..='\u{2513}' | '╮' => '┐',
        '\u{2514}'..='\u{2517}' | '╰' => '└',
        '\u{2518}'..='\u{251b}' | '╯' => '┘',
        '\u{251c}'..='\u{2523}' => '├',
        '\u{2524}'..='\u{252b}' => '┤',
        '\u{252c}'..='\u{2533}' => '┬',
        '\u{2534}'..='\u{253b}' => '┴',
        '\u{253c}'..='\u{254b}' => '┼',
        _ => c,
    };
    if let Some(i) = PC_HIGH.chars().position(|p| p == c) {
        return 0x7F + i as u8;
    }
    if let Some(i) = PC_LOW.chars().position(|p| p == c) {
        return 1 + i as u8;
    }
    match code(c) {
        Some(b @ 0x80..) => VGA[b as usize - 0x80],
        b => b.unwrap_or(b'?'),
    }
}

/// What the PC's character `b` shows.
pub fn from_pc(b: u8) -> char {
    match b {
        0 => ' ',
        0x01..=0x1F => PC_LOW.chars().nth(b as usize - 1).unwrap_or(' '),
        0x20..=0x7E => b as char,
        _ => PC_HIGH.chars().nth(b as usize - 0x7F).unwrap_or(' '),
    }
}

/// `accent` typed before `c`: the letter with it.
pub fn with_accent(accent: char, c: char) -> Option<char> {
    const LETTERS: [(char, &str, &str); 4] = [
        ('^', "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
        ('¨', "aeiouyAEIOUY", "äëïöüÿÄËÏÖÜŸ"),
        ('´', "aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
        ('`', "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
    ];
    let (_, from, to) = LETTERS.iter().find(|l| l.0 == accent)?;
    to.chars().nth(from.find(c)?)
}

/// How many bytes at the end of `b` are the start of a letter (3 at most).
pub fn cut(b: &[u8]) -> usize {
    (1..=b.len().min(3))
        .find(|&n| b[b.len() - n] & 0xC0 != 0x80)
        .filter(|&n| core::str::from_utf8(&b[b.len() - n..]).is_err_and(|e| e.error_len().is_none()))
        .unwrap_or(0)
}

/// `b` as text to show: what is neither UTF-8 nor a letter, a tab or a new
/// line becomes `?`, in place. With `more` to come, a letter cut at the end
/// is left out, for the next piece to start with.
pub fn clean(b: &mut [u8], more: bool) -> &str {
    let end = b.len() - Some(cut(b)).filter(|&n| more && n < b.len()).unwrap_or(0);
    let mut at = 0;
    while let Err(e) = core::str::from_utf8(&b[at..end]) {
        at += e.valid_up_to();
        let n = e.error_len().unwrap_or(end - at);
        b[at..at + n].fill(b'?');
    }
    for i in 0..end {
        if b[i] == 0x7F || b[i] < 0x20 && !matches!(b[i], b'\n' | b'\t') {
            b[i] = b'?';
        } else if b[i] == 0xC2 && b[i + 1] < 0xA0 {
            b[i..i + 2].fill(b'?');
        }
    }
    core::str::from_utf8(&b[..end]).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_cell_is_a_letter_and_back() {
        for b in 0..=255u8 {
            let c = letter(b);
            assert!(c == ' ' || code(c) == Some(b), "{b:#x} {c}");
        }
        for c in "éèàçùâêîôûëïüÿœŒ€ÉÈÀÇ’—«»°".chars() {
            assert_eq!(code(c).map(letter), Some(c));
        }
        assert_eq!((code('日'), code('\u{7}'), code('│')), (None, None, None));
    }

    #[test]
    fn the_pcs_own_letters() {
        assert_eq!((PC_LOW.chars().count(), PC_HIGH.chars().count()), (31, 129));
        assert!((1..=255u8).all(|b| pc(from_pc(b)) == b));
        // é, è, ç, à are the PC's own; È is not.
        assert_eq!("éèçàÈ│╭┗═日Ж←".chars().map(pc).collect::<Vec<_>>(), [0x82, 0x8A, 0x87, 0x85, b'E', 0xB3, 0xDA, 0xC0, 0xCD, b'?', b'?', 0x1B]);
    }

    #[test]
    fn accents_typed_first() {
        assert_eq!([('^', 'e'), ('¨', 'I'), ('´', 'x'), ('x', 'e')].map(|(a, c)| with_accent(a, c)), [Some('ê'), Some('Ï'), None, None]);
    }

    #[test]
    fn what_programs_write_is_made_text() {
        let show = |b: &[u8], more| clean(&mut b.to_vec(), more).to_string();
        assert_eq!(show("été\t日本\n".as_bytes(), false), "été\t日本\n");
        assert_eq!(show(b"a\x1b[0m\x7f\r\xff\xc3(\xc2\x9b!", false), "a?[0m????(??!");
        // Cut in the middle of a letter.
        assert_eq!([&b"ab"[..], &"é".as_bytes()[..1], "é".as_bytes(), &"x😀".as_bytes()[..4], b"\xff", b"\x80\x80\x80", b""].map(cut), [0, 1, 0, 3, 0, 0, 0]);
        let e = "xé".as_bytes();
        assert_eq!((show(&e[..2], true), show(&e[..2], false), show(&e[1..2], true)), ("x".into(), "x?".into(), "?".into()));
    }
}
