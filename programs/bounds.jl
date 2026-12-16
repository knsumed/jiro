// Memory safety: a byte buffer knows its length, and every access is checked.
// This program prints "ok" twice, then reads past the end and is stopped.
const SIZE: int = 3;
var total: int;

fn main() {
    let b: bytes = alloc(SIZE);
    b[0] = 'o';
    b[1] = 'k';
    b[2] = '\n';
    print_bytes(b, 0, 3);
    set_int(alloc(16), 1, 7);
    total = len(b) + len("ab");
    if total == 5 && "ok"[1] == 'k' {
        print(to_text(b));
    }
    print_int(b[SIZE]);
    print("not reached\n");
}
