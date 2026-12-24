// spin: counts forever without ever calling jinxed. arcane still answers:
// jinxed gives every program 10 ms turns. Stop it with Ctrl+C (run spin)
// or with `stop` (go spin).
fn main() {
    let mut i: int = 0;
    while true {
        i = i + 1;
    }
}
