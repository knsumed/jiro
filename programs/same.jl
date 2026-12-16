// same <file> <file>: says whether two files hold the same bytes.

// The n-th word (from 0) of a text, as a new text; empty if there is none.
fn word(t: text, n: int) -> text {
    let mut i: int = 0;
    let mut k: int = 0;
    while i < len(t) {
        while i < len(t) && t[i] == ' ' {
            i = i + 1;
        }
        let start: int = i;
        while i < len(t) && t[i] != ' ' {
            i = i + 1;
        }
        if k == n {
            let w: bytes = alloc(i - start);
            let mut j: int = 0;
            while j < i - start {
                w[j] = t[start + j];
                j = j + 1;
            }
            return to_text(w);
        }
        k = k + 1;
    }
    return "";
}

fn load(path: text) -> bytes {
    let size: int = file_size(path);
    if size < 0 {
        print("same: cannot read ");
        print(path);
        print("\n");
        exit(2);
    }
    let b: bytes = alloc(size);
    if read_file(path, b) != size {
        print("same: cannot read ");
        print(path);
        print("\n");
        exit(2);
    }
    return b;
}

fn main() {
    let a: text = word(args(), 0);
    let b: text = word(args(), 1);
    if len(a) == 0 || len(b) == 0 {
        print("usage: same <file> <file>\n");
        exit(2);
    }
    let x: bytes = load(a);
    let y: bytes = load(b);
    let mut i: int = 0;
    while i < len(x) && i < len(y) {
        if x[i] != y[i] {
            print("different at byte ");
            print_int(i);
            print("\n");
            exit(1);
        }
        i = i + 1;
    }
    if len(x) != len(y) {
        print("different sizes\n");
        exit(1);
    }
    print("same\n");
}
