// Bad calls to the window built-ins: each must fail with -1, and nothing
// else may break.
fn show(what: text, v: int) {
    print(what);
    print(" ");
    print_int(v);
    print("\n");
}

fn main() {
    let small: bytes = alloc(10);
    show("draw-before", draw(small));
    show("too-small", window(8, 8, "small"));
    show("too-wide", window(1201, 100, "wide"));
    show("too-high", window(200, 721, "high"));
    show("negative", window(-5, 100, "neg"));
    show("narrow", window(100, 100, "narrow"));
    show("jyu-title", window(200, 100, "terminal — jsh"));
    show("ok", window(120, 100, "winbad"));
    show("second", window(120, 100, "again"));
    show("short", draw(small));
    let px: bytes = alloc(120 * 100 * 4);
    show("full", draw(px));
    show("event", event());
    print("winbad done\n");
}
