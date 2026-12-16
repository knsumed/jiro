// clock [seconds]: prints the time once a second (5 times by default).
// Try `go clock 30`, and keep typing while it ticks.

// A whole number from text, or -1.
fn number(t: text) -> int {
    if len(t) == 0 {
        return -1;
    }
    let mut n: int = 0;
    let mut i: int = 0;
    while i < len(t) {
        if t[i] < '0' || t[i] > '9' || n > 100000000 {
            return -1;
        }
        n = n * 10 + t[i] - '0';
        i = i + 1;
    }
    return n;
}

fn main() {
    let a: text = args();
    let mut n: int = 5;
    if len(a) > 0 {
        n = number(a);
    }
    if n < 0 {
        print("usage: clock [seconds]\n");
        exit(2);
    }
    let start: int = time();
    let mut i: int = 1;
    while i <= n {
        sleep(start + i * 1000 - time());
        print("clock: ");
        print_int((time() - start) / 1000);
        print(" s\n");
        i = i + 1;
    }
}
