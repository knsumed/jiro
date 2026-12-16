// Keeps starting copies of itself and never waits for them, so the task
// table stays full. `stop` on the first copy must end every one of them.
fn main() {
    while true {
        let child: int = spawn("swarm", "");
        yield();
    }
}
