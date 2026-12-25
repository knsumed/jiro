//! The x87, SSE, AVX and AVX-512 registers in memory, as `xsave` writes them
//! (Intel's manual, volume 1, chapter 13): 512 bytes as `fxsave`'s, a header of
//! 64 whose first word tells what follows, then AVX's and AVX-512's parts. And
//! what Linux adds to them in a signal frame, so that a program knows how much
//! is there. A CPU without `xsave` has the 512 bytes alone.

pub const LEGACY: usize = 512;
const HEADER: usize = 64;

pub const X87_SSE: u64 = 3;
pub const AVX: u64 = 1 << 2;
/// Mask registers, the upper halves of the first 16, the 16 others.
pub const AVX512: u64 = 7 << 5;
/// Room for all of them: 2688 bytes, and what makes that whole lines.
pub const AREA_MAX: usize = 2752;

/// The registers after a reset, but for the header: the x87 and SSE
/// exceptions masked.
const CONTROL: [u8; 2] = 0x037Fu16.to_le_bytes();
const MXCSR: [u8; 4] = 0x1F80u32.to_le_bytes();

/// Linux's marks: in bytes the CPU leaves to the system, and after the area.
const SW: usize = 464;
const MAGIC1: u32 = 0x4650_5853;
const MAGIC2: u32 = 0x4650_5845;
const MAGIC2_SIZE: usize = 4;

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// What to turn on of what the CPU `can` save (XCR0's bits): programs get
/// AVX, and AVX-512 if all of it is there. (Not memory protection keys nor
/// AMX: a program would have to ask for them.)
pub fn enabled(can: u64) -> u64 {
    let avx = can & AVX;
    X87_SSE | avx | if avx != 0 && can & AVX512 == AVX512 { AVX512 } else { 0 }
}

/// `area` (all of it) holds the registers of a program that starts.
pub fn reset(area: &mut [u8]) {
    area.fill(0);
    area[..2].copy_from_slice(&CONTROL);
    area[24..28].copy_from_slice(&MXCSR);
}

/// Bytes a signal frame needs for an area of `size`.
pub fn frame_size(size: usize) -> usize {
    if size > LEGACY { size + MAGIC2_SIZE } else { size }
}

/// Writes `area` in a signal frame at `out` (`frame_size` bytes). `features`:
/// what XCR0 has. `before`: bytes of the frame's FPU state before it (i386).
pub fn write(out: &mut [u8], area: &[u8], features: u64, before: usize) {
    let size = area.len();
    out[..size].copy_from_slice(area);
    if size == LEGACY {
        return;
    }
    // A handler that changes the x87 or SSE part only knows that one: it counts.
    let has = u64_at(area, LEGACY) | X87_SSE;
    out[LEGACY..LEGACY + 8].copy_from_slice(&has.to_le_bytes());
    let sw = &mut out[SW..LEGACY];
    sw.fill(0);
    sw[..4].copy_from_slice(&MAGIC1.to_le_bytes());
    sw[4..8].copy_from_slice(&((before + size + MAGIC2_SIZE) as u32).to_le_bytes());
    sw[8..16].copy_from_slice(&features.to_le_bytes());
    sw[16..20].copy_from_slice(&(size as u32).to_le_bytes());
    out[size..size + MAGIC2_SIZE].copy_from_slice(&MAGIC2.to_le_bytes());
}

/// How many bytes of a frame's FPU state to read, by its first 512: the area's
/// `size` and the mark after it, or those 512 alone, if the program put other
/// ones there.
pub fn told(legacy: &[u8], size: usize) -> usize {
    let whole = size > LEGACY && u32_at(legacy, SW) == MAGIC1 && u32_at(legacy, SW + 16) as usize == size;
    if whole { frame_size(size) } else { LEGACY }
}

/// Takes the registers back from `frame` (`told` bytes) in `area` (`size` bytes),
/// so that the CPU loads them without a fault whatever the program wrote:
/// only what `features` has, in a header it knows, and the bits of MXCSR in
/// `mxcsr`. What the frame does not have is as after a reset.
pub fn read(area: &mut [u8], frame: &[u8], features: u64, mxcsr: u32) {
    let size = area.len();
    let whole = size > LEGACY && frame.len() == frame_size(size) && u32_at(frame, size) == MAGIC2;
    area.fill(0);
    let n = if whole { size } else { LEGACY };
    area[..n].copy_from_slice(&frame[..n]);
    let m = u32_at(area, 24) & mxcsr;
    area[24..28].copy_from_slice(&m.to_le_bytes());
    if size > LEGACY {
        let has = if whole { u64_at(frame, LEGACY) & u64_at(frame, SW + 8) } else { X87_SSE };
        area[LEGACY..LEGACY + HEADER].fill(0);
        area[LEGACY..LEGACY + 8].copy_from_slice(&(has & features).to_le_bytes());
    }
}

/// The x87 and SSE registers of `area`, as `fxsave` gives them: where the CPU
/// only told that they are as after a reset, what is there is old.
pub fn legacy(area: &[u8]) -> [u8; LEGACY] {
    let mut b: [u8; LEGACY] = area[..LEGACY].try_into().unwrap();
    let has = if area.len() > LEGACY { u64_at(area, LEGACY) } else { X87_SSE };
    if has & 1 == 0 {
        b[..24].fill(0);
        b[32..160].fill(0);
        b[..2].copy_from_slice(&CONTROL);
    }
    if has & 2 == 0 {
        b[160..416].fill(0);
    }
    b
}

/// Puts them in `area`, the others staying: only the bits of MXCSR in `mxcsr`,
/// as others would fault when jinxed loads them.
pub fn set_legacy(area: &mut [u8], b: &[u8; LEGACY], mxcsr: u32) {
    area[..LEGACY].copy_from_slice(b);
    let m = u32_at(b, 24) & mxcsr;
    area[24..28].copy_from_slice(&m.to_le_bytes());
    if area.len() > LEGACY {
        area[LEGACY] |= X87_SSE as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_debugger_reads_and_writes_the_old_ones() {
        let mut a = area();
        assert_eq!(legacy(&a), a[..LEGACY]);
        // Told as reset: AVX is all there is.
        a[LEGACY] = AVX as u8;
        let b = legacy(&a);
        assert_eq!((&b[..24], &b[32..416]), (&[&CONTROL[..], &[0; 22]].concat()[..], &[0; 384][..]));
        assert_eq!(b[24..28], MXCSR);
        let upper = a[LEGACY + HEADER..].to_vec();
        set_legacy(&mut a, &[0xFF; LEGACY], 0xffbf);
        assert_eq!((u32_at(&a, 24), u64_at(&a, LEGACY)), (0xffbf, ALL & 7));
        assert_eq!((legacy(&a)[160], &a[LEGACY + HEADER..]), (0xFF, &upper[..]));
        let mut small = [7; LEGACY];
        set_legacy(&mut small, &[1; LEGACY], 0);
        assert_eq!((legacy(&small)[0], legacy(&small)[24]), (1, 0));
    }

    const SIZE: usize = 2688;
    const ALL: u64 = X87_SSE | AVX | AVX512;

    fn area() -> Vec<u8> {
        let mut a: Vec<u8> = (0..SIZE).map(|i| i as u8 | 1).collect();
        a[LEGACY..LEGACY + HEADER].fill(0);
        a[LEGACY] = ALL as u8;
        a[24..28].copy_from_slice(&MXCSR);
        a
    }

    #[test]
    fn turns_on_what_it_keeps() {
        assert_eq!(enabled(0x2_07FF), ALL);
        assert_eq!(enabled(0x7), 7);
        assert_eq!(enabled(3), 3);
        assert_eq!(enabled(0x27), 7, "a part of AVX-512 is none");
        assert_eq!(enabled(0xE3), 3, "nor is AVX-512 without AVX");
        const { assert!(SIZE <= AREA_MAX && AREA_MAX % 64 == 0) };
    }

    #[test]
    fn a_frame_gives_them_back() {
        let a = area();
        let mut f = vec![0; frame_size(SIZE)];
        write(&mut f, &a, ALL, 0);
        assert_eq!((u32_at(&f, 464), u32_at(&f, 468), u64_at(&f, 472), u32_at(&f, 480)), (0x4650_5853, 2692, ALL, 2688));
        assert_eq!(u32_at(&f, SIZE), 0x4650_5845);
        assert_eq!(told(&f[..512], SIZE), 2692);
        let mut back = vec![9; SIZE];
        read(&mut back, &f, ALL, 0xffff);
        assert_eq!((&back[..464], &back[512..]), (&a[..464], &a[512..]));
        // A handler can say that AVX's are as after a reset.
        f[LEGACY] = 3;
        read(&mut back, &f, ALL, 0xffff);
        assert_eq!(u64_at(&back, LEGACY), 3);
        // No `xsave`: the 512 bytes, with no marks.
        let mut small = vec![0; frame_size(LEGACY)];
        write(&mut small, &a[..LEGACY], 0, 0);
        assert_eq!(small, &a[..LEGACY]);
        assert_eq!(told(&small, LEGACY), LEGACY);
    }

    #[test]
    fn nothing_in_a_frame_faults_in_jinxed() {
        // What xrstor refuses: unknown parts, the compact form, reserved bytes,
        // bits of MXCSR.
        let mut f = vec![0xFF; frame_size(SIZE)];
        let mut back = vec![0; SIZE];
        write(&mut f, &[0xFF; SIZE], ALL, 0);
        read(&mut back, &f, 7, 0xffbf);
        assert_eq!((u64_at(&back, LEGACY), u32_at(&back, 24)), (7, 0xffbf));
        assert!(back[LEGACY + 8..LEGACY + HEADER].iter().all(|b| *b == 0));
        // The marks gone, or a size that is not this CPU's: x87 and SSE alone.
        f[SIZE] = 0;
        read(&mut back, &f, 7, 0xffbf);
        assert!(u64_at(&back, LEGACY) == 3 && back[LEGACY + HEADER..].iter().all(|b| *b == 0));
        f[480] = 0;
        assert_eq!(told(&f[..512], SIZE), LEGACY);
        read(&mut back, &f[..LEGACY], 7, 0xffbf);
        assert_eq!(u64_at(&back, LEGACY), 3);
    }

    #[test]
    fn starts_as_after_a_reset() {
        let mut a = vec![7; SIZE];
        reset(&mut a);
        assert_eq!((&a[..4], u32_at(&a, 24), u64_at(&a, LEGACY)), (&[0x7F, 3, 0, 0][..], 0x1F80, 0));
    }
}
