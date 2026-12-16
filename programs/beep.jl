// beep [hz] [ms]: plays a tone, 440 Hz for half a second by default.
// Try `beep 880 200`, or `go beep 330 2000` and `run beep 440 1000` at once.

const RATE: int = 16000;
// 10 ms of fade at each end, so the tone starts and stops without a click.
const FADE: int = 160;

// The whole number in t[from..to], or -1.
fn number(t: text, from: int, to: int) -> int {
    if to <= from {
        return -1;
    }
    let mut n: int = 0;
    let mut i: int = from;
    while i < to {
        if t[i] < '0' || t[i] > '9' || n > 100000000 {
            return -1;
        }
        n = n * 10 + t[i] - '0';
        i = i + 1;
    }
    return n;
}

// One sample of a triangle wave at `hz`, sample `i` of `n`, faded at the ends.
fn sample(i: int, n: int, hz: int) -> int {
    let p: int = (i * hz) % RATE;
    let half: int = RATE / 2;
    let mut v: int = 0;
    if p < half {
        v = p * 192 / half - 96;
    } else {
        v = 96 - (p - half) * 192 / half;
    }
    if i < FADE {
        v = v * i / FADE;
    }
    if n - i < FADE {
        v = v * (n - i) / FADE;
    }
    return 128 + v;
}

fn main() {
    let a: text = args();
    let mut space: int = 0;
    while space < len(a) && a[space] != ' ' {
        space = space + 1;
    }
    let mut hz: int = 440;
    let mut ms: int = 500;
    if len(a) > 0 {
        hz = number(a, 0, space);
    }
    if space < len(a) {
        ms = number(a, space + 1, len(a));
    }
    if hz < 20 || hz > 8000 || ms < 0 || ms > 60000 {
        print("usage: beep [hz] [ms] (hz from 20 to 8000, ms up to 60000)\n");
        exit(2);
    }
    let n: int = RATE * ms / 1000;
    let b: bytes = alloc(n + 1);
    let mut i: int = 0;
    while i < n {
        b[i] = sample(i, n, hz);
        i = i + 1;
    }
    if sound(b, n) < 0 {
        print("beep: no sound card\n");
        exit(1);
    }
}
