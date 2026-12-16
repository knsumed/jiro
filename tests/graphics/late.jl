// A program that opens its window long after it started, as a background
// program after the keys would: its window must not take them.
fn main() {
    sleep(3500);
    print("late window ");
    print_int(window(200, 100, "late"));
    print("\n");
    sleep(60000);
}
