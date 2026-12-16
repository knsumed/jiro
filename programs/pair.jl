// pair: runs hello and count at the same time, waits for both, and tells
// how they ended.
fn main() {
    let a: int = spawn("hello", "");
    let b: int = spawn("count", "");
    if a < 0 || b < 0 {
        print("pair: cannot start the programs\n");
        exit(1);
    }
    let ca: int = wait(a);
    let cb: int = wait(b);
    print("pair: hello gave ");
    print_int(ca);
    print(", count gave ");
    print_int(cb);
    print("\n");
}
