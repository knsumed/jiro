// Every part of jinx-lang once: the output is checked by tools/test-jl.sh.
const TEN: int = 10;
const MINUS: int = -3;
var counter: int;
var name: text;
var buf: bytes;

fn add(a: int, b: int) -> int {
    return a + b;
}

fn sign(x: int) -> text {
    if x > 0 {
        return "plus";
    } else if x < 0 {
        return "minus";
    } else {
        return "zero";
    }
}

fn bump_counter() {
    counter = counter + 1;
}

fn fact(n: int) -> int {
    if n <= 1 {
        return 1;
    }
    return n * fact(n - 1);
}

fn show(label: text, v: int) {
    print(label);
    print(" ");
    print_int(v);
    print("\n");
}

fn main() {
    show("add", add(TEN, MINUS));
    show("ops", 7 * 6 - 20 / 3 + 17 % 5 - -2);
    show("neg div", -17 / 5);
    show("neg rem", -17 % 5);
    show("fact", fact(20));
    print(sign(5)); print(" "); print(sign(-5)); print(" "); print(sign(0)); print("\n");
    let mut i: int = 0;
    while i < 5 {
        bump_counter();
        i = i + 1;
    }
    show("counter", counter);
    let t: bool = (1 < 2) && !(3 >= 4) || false;
    if t == true && 1 != 2 && 2 <= 2 && 3 > 2 {
        print("logic ok\n");
    }
    // && and || stop early: crash() is never called.
    if false && fact(0) / 0 == 1 {
        print("wrong\n");
    }
    if true || fact(0) / 0 == 1 {
        print("short ok\n");
    }
    name = "arcane";
    show("len", len(name));
    show("char", name[1]);
    show("chars", 'a' + '\n' + '\t' + '\0' + '\\' + '\'' + '"');
    buf = alloc(16);
    buf[0] = 'h';
    buf[1] = 'i';
    buf[2] = '\n';
    print_bytes(buf, 0, 3);
    set_int(buf, 1, 123456789);
    show("slot", get_int(buf, 1));
    show("len bytes", len(buf));
    print(to_text(alloc(0)));
    let w: bytes = alloc(3);
    w[0] = 'o';
    w[1] = 'k';
    w[2] = '\n';
    print(to_text(w));
    show("escapes", len("a\tb\n\\\"\'\0"));
    show("args", len(args()));
    show("missing", file_size("/no/such/file"));
    // Tasks: on the host (jxrun) spawn and wait give -1.
    yield();
    sleep(1);
    if time() >= 0 {
        print("time ok\n");
    }
    show("spawn", spawn("nothing", ""));
    show("wait", wait(42));
    // No sound card on the host either.
    let tone: bytes = alloc(4);
    show("sound", sound(tone, 4));
    // Nor a desktop.
    show("window", window(64, 64, "x"));
    show("draw", draw(tone));
    show("event", event());
    print("done\n");
}
