// Squares of 1 to 5, using a function, a loop and integers.
fn square(x: int) -> int {
    return x * x;
}

fn main() {
    let mut i: int = 1;
    while i <= 5 {
        print_int(square(i));
        if i < 5 {
            print(" ");
        }
        i = i + 1;
    }
    print("\n");
}
