// Tries to read the account file (its salt and hash). Programs may not.
fn main() {
    let b: bytes = alloc(256);
    let size: int = file_size("/arcane/system/account.txt");
    let got: int = read_file("../system/account.txt", b);
    if size < 0 {
        if got < 0 {
            print("peek: refused\n");
            return;
        }
    }
    print("peek: read\n");
}
