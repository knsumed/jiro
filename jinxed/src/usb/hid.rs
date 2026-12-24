//! USB keyboards and mice in the boot protocol, turned into what the PS/2
//! devices send: set 1 scancodes and 3-byte mouse packets. The rest of
//! jinxed then needs no change for USB.

/// Set 1 make code for HID usage `u` (0x04-0x52); `0xE0_00 | c` for the
/// extended keys; 0 for keys jinxed has no use for.
fn scancode(u: u8) -> u16 {
    const LETTERS: [u8; 26] = [
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, // a-m
        0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C, // n-z
    ];
    match u {
        0x04..=0x1D => LETTERS[(u - 0x04) as usize] as u16,
        0x1E..=0x27 => (u - 0x1E + 0x02) as u16, // 1-9, 0
        0x28 => 0x1C,                             // enter
        0x29 => 0x01,                             // escape
        0x2A => 0x0E,                             // backspace
        0x2B => 0x0F,                             // tab
        0x2C => 0x39,                             // space
        0x2D => 0x0C,                             // - _
        0x2E => 0x0D,                             // = +
        0x2F => 0x1A,                             // [ {
        0x30 => 0x1B,                             // ] }
        0x31 => 0x2B,                             // \ |
        0x32 => 0x2B,                             // # ~ (ISO, same key)
        0x33 => 0x27,                             // ; :
        0x34 => 0x28,                             // ' "
        0x35 => 0x29,                             // ` ~
        0x36 => 0x33,                             // , <
        0x37 => 0x34,                             // . >
        0x38 => 0x35,                             // / ?
        0x39 => 0x3A,                             // caps lock
        0x64 => 0x56,                             // < > (ISO, by left Shift)
        0x46 => 0xE037,                           // print screen
        0x4A => 0xE047,                           // home
        0x4B => 0xE049,                           // page up
        0x4C => 0xE053,                           // delete
        0x4D => 0xE04F,                           // end
        0x4E => 0xE051,                           // page down
        0x4F => 0xE04D,                           // right
        0x50 => 0xE04B,                           // left
        0x51 => 0xE050,                           // down
        0x52 => 0xE048,                           // up
        _ => 0,
    }
}

/// Modifier bits of the report's first byte and their make codes.
const MODIFIERS: [(u8, u16); 8] = [
    (0x01, 0x1D), (0x02, 0x2A), (0x04, 0x38), (0x08, 0xE05B), (0x10, 0xE01D), (0x20, 0x36), (0x40, 0xE038), (0x80, 0xE05C),
];

/// Bytes to send for `code` going down (make) or up (break).
fn push_code(code: u16, down: bool, out: &mut impl FnMut(u8)) {
    let release = if down { 0 } else { 0x80 };
    if code >> 8 == 0xE0 {
        out(0xE0);
    }
    out(code as u8 | release);
}

/// Scancodes for going from report `prev` to report `now` (8 bytes:
/// modifiers, reserved, up to 6 keys): releases first, then presses.
/// A report full of 1s (too many keys) changes nothing.
pub fn keys(prev: &[u8; 8], now: &[u8; 8], out: &mut impl FnMut(u8)) {
    if now[2..].iter().all(|&k| k == 1) {
        return;
    }
    for &(bit, code) in &MODIFIERS {
        if prev[0] & bit != 0 && now[0] & bit == 0 {
            push_code(code, false, out);
        }
    }
    for &k in &prev[2..] {
        if k > 3 && !now[2..].contains(&k) && scancode(k) != 0 {
            push_code(scancode(k), false, out);
        }
    }
    for &(bit, code) in &MODIFIERS {
        if prev[0] & bit == 0 && now[0] & bit != 0 {
            push_code(code, true, out);
        }
    }
    for &k in &now[2..] {
        if k > 3 && !prev[2..].contains(&k) && scancode(k) != 0 {
            push_code(scancode(k), true, out);
        }
    }
}

/// The key to repeat while it stays down: the last new key of `now` that
/// is not a modifier or caps lock (PS/2 keyboards repeat by themselves).
pub fn held(now: &[u8; 8]) -> Option<u8> {
    now[2..].iter().rev().copied().find(|&k| k > 3 && k != 0x39 && scancode(k) != 0)
}

/// The make code bytes of usage `k`, for repeats.
pub fn repeat(k: u8, out: &mut impl FnMut(u8)) {
    push_code(scancode(k), true, out);
}

/// A PS/2 packet for a boot mouse report: buttons, x, y (down is
/// positive in USB, up in PS/2), and with `wheel` a fourth byte from the
/// report's fourth, if it has one (the wheel: positive up in USB, down in
/// PS/2; 4 bits). Returns the bytes and how many to send.
pub fn mouse(report: &[u8], wheel: bool) -> ([u8; 4], usize) {
    let buttons = report.first().copied().unwrap_or(0) & 0b111;
    let dx = report.get(1).copied().unwrap_or(0) as i8 as i16;
    let dy = -(report.get(2).copied().unwrap_or(0) as i8 as i16);
    let dz = -(report.get(3).copied().unwrap_or(0) as i8 as i16);
    let mut b0 = 0x08 | buttons;
    if dx < 0 {
        b0 |= 0x10;
    }
    if dy < 0 {
        b0 |= 0x20;
    }
    let z = dz.clamp(-8, 7) as u8 & 0x0F;
    ([b0, dx as u8, dy as u8, z], if wheel { 4 } else { 3 })
}

#[cfg(test)]
mod tests;
