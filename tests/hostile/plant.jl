// Tries to replace a system program and to add a service that would run at
// every boot. Programs may not write under /arcane/system.
fn try_write(path: text) {
    let b: bytes = alloc(4);
    b[0] = 'r';
    b[1] = 'u';
    b[2] = 'n';
    b[3] = ' ';
    print(path);
    print(" ");
    print_int(write_file(path, b, 4));
    print("\n");
}

fn main() {
    try_write("/arcane/system/programs/hello.jx");
    try_write("/arcane/system/services/evil.txt");
    try_write("/arcane/system/x.txt");
    try_write("/arcane/home/planted.txt");
}
