// Starts itself again and again, each copy waiting for the next, until the
// task table is full. Then every copy ends: no task may be left behind.
fn digits(n: int) -> text {
    let b: bytes = alloc(3);
    let mut k: int = 0;
    if n >= 10 {
        b[0] = '0' + n / 10;
        k = 1;
    }
    b[k] = '0' + n % 10;
    let t: bytes = alloc(k + 1);
    let mut i: int = 0;
    while i <= k {
        t[i] = b[i];
        i = i + 1;
    }
    return to_text(t);
}

fn main() {
    let a: text = args();
    let mut depth: int = 0;
    let mut i: int = 0;
    while i < len(a) {
        depth = depth * 10 + a[i] - '0';
        i = i + 1;
    }
    let child: int = spawn("bomb", digits(depth + 1));
    if child < 0 {
        print("bomb: table full at depth ");
        print_int(depth);
        print("\n");
        return;
    }
    let code: int = wait(child);
    if code != 0 {
        print("bomb: a copy failed\n");
        exit(1);
    }
    if depth == 0 {
        print("bomb: every copy ended\n");
    }
}
