// Takes almost the whole 32 MiB heap, then exits: run many times in a row,
// each run must get its memory back.
fn main() {
    let b: bytes = alloc(30000000);
    b[len(b) - 1] = 1;
    print("hog ok\n");
}
