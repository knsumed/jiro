// Divides by zero on purpose: kiro must stop this program and keep running.
fn main() {
    print("about to crash\n");
    let zero: int = 0;
    print_int(1 / zero);
}
