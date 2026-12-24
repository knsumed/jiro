// Starts spin (which never ends), then crashes. As a service with
// "restart on crash", every restart would leave one more spin behind,
// unless jinxed stops what a service started when it ends.
fn main() {
    let child: int = spawn("spin", "");
    sleep(100);
    let zero: int = 0;
    print_int(child / zero);
}
