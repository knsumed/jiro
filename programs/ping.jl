// ping <host>: four echo requests, one a second, and how long each
// answer took. The host is a name or an address like 10.0.2.2
// or fe80::2.

fn why(code: int) -> text {
    if code == -1 { return "no network"; }
    if code == -2 { return "name not found"; }
    if code == -6 { return "bad address"; }
    return "the network is busy";
}

fn main() {
    let host: text = args();
    if len(host) == 0 {
        print("usage: ping <host>\n");
        exit(2);
    }
    let mut got: int = 0;
    let mut i: int = 0;
    while i < 4 {
        let ms: int = ping(host);
        if ms >= 0 {
            print("answer from ");
            print(host);
            print(" in ");
            print_int(ms);
            print(" ms\n");
            got = got + 1;
        } else if ms == -4 {
            print("no answer\n");
        } else {
            print("ping: ");
            print(why(ms));
            print("\n");
            exit(1);
        }
        i = i + 1;
        if i < 4 {
            sleep(1000);
        }
    }
    print_int(got);
    print(" of 4 answered\n");
    if got == 0 {
        exit(1);
    }
}
