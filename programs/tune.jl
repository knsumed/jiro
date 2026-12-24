// tune [notes]: plays notes, a quarter of a second each. A note is a letter
// from C to B (or c to b), then # for sharp, then the octave (4 by
// default): `C E G C5`.
// `-` is a rest. With no notes it plays the arcane tune.

const RATE: int = 16000;
const NOTE: int = 4000;
const FADE: int = 160;

// Hz of a note in octave 4: C C# D D# E F F# G G# A A# B.
fn base(letter: int, sharp: int) -> int {
    let mut k: int = -1;
    if letter == 'C' { k = 0; }
    if letter == 'D' { k = 2; }
    if letter == 'E' { k = 4; }
    if letter == 'F' { k = 5; }
    if letter == 'G' { k = 7; }
    if letter == 'A' { k = 9; }
    if letter == 'B' { k = 11; }
    if k < 0 {
        return -1;
    }
    k = k + sharp;
    if k == 0 { return 262; }
    if k == 1 { return 277; }
    if k == 2 { return 294; }
    if k == 3 { return 311; }
    if k == 4 { return 330; }
    if k == 5 { return 349; }
    if k == 6 { return 370; }
    if k == 7 { return 392; }
    if k == 8 { return 415; }
    if k == 9 { return 440; }
    if k == 10 { return 466; }
    if k == 11 { return 494; }
    return 523; // B#
}

// A triangle wave sample, faded at both ends of the note.
fn sample(i: int, hz: int) -> int {
    if hz == 0 {
        return 128;
    }
    let p: int = (i * hz) % RATE;
    let half: int = RATE / 2;
    let mut v: int = 0;
    if p < half {
        v = p * 160 / half - 80;
    } else {
        v = 80 - (p - half) * 160 / half;
    }
    // The last eighth of a note is quiet, so notes don't run together.
    let sound_len: int = NOTE - NOTE / 8;
    if i >= sound_len {
        return 128;
    }
    if i < FADE {
        v = v * i / FADE;
    }
    if sound_len - i < FADE {
        v = v * (sound_len - i) / FADE;
    }
    return 128 + v;
}

fn main() {
    let mut a: text = args();
    if len(a) == 0 {
        a = "E5 G5 E6 C6 D6 G6";
    }
    let b: bytes = alloc(NOTE);
    let mut i: int = 0;
    while i < len(a) {
        while i < len(a) && a[i] == ' ' {
            i = i + 1;
        }
        if i < len(a) {
            let mut hz: int = 0;
            if a[i] == '-' {
                i = i + 1;
            } else {
                let mut letter: int = a[i];
                if letter >= 'a' && letter <= 'g' {
                    letter = letter - 32;
                }
                i = i + 1;
                let mut sharp: int = 0;
                if i < len(a) && a[i] == '#' {
                    sharp = 1;
                    i = i + 1;
                }
                let mut octave: int = 4;
                if i < len(a) && a[i] >= '0' && a[i] <= '8' {
                    octave = a[i] - '0';
                    i = i + 1;
                }
                hz = base(letter, sharp);
                if hz < 0 || (i < len(a) && a[i] != ' ') {
                    print("tune: not a note at ");
                    print_int(i);
                    print(" (try: tune C E G C5)\n");
                    exit(2);
                }
                while octave > 4 {
                    hz = hz * 2;
                    octave = octave - 1;
                }
                while octave < 4 {
                    hz = hz / 2;
                    octave = octave + 1;
                }
            }
            let mut k: int = 0;
            while k < NOTE {
                b[k] = sample(k, hz);
                k = k + 1;
            }
            if sound(b, NOTE) < 0 {
                print("tune: no sound card\n");
                exit(1);
            }
        }
    }
}
