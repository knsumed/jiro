// Writes about 42 KiB, more than a log holds: jinxed must move the log to
// chatty.old.txt and start a new one.
fn main() {
    let mut i: int = 0;
    while i < 600 {
        print("chatty: a line long enough to fill a log file quickly, number ");
        print_int(i);
        print("\n");
        i = i + 1;
    }
}
