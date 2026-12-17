// get <url> [file]: fetches a page over HTTP or HTTPS (TLS 1.3, the
// certificate checked by kiro) and prints it, or saves it in the file.
//   get http://10.0.2.2:8000/hello.txt
//   get https://example.com/ page.html

// The most a page may take: 4 MiB.
const MAX: int = 4194304;

fn fail(why: text) {
    print("get: ");
    print(why);
    print("\n");
    exit(1);
}

fn why(code: int) -> text {
    if code == -1 { return "no network"; }
    if code == -2 { return "name not found"; }
    if code == -3 { return "connection refused"; }
    if code == -4 { return "timed out"; }
    if code == -5 { return "connection closed"; }
    if code == -7 { return "too many connections"; }
    if code == -8 { return "certificate not trusted"; }
    if code == -9 { return "certificate expired"; }
    if code == -10 { return "certificate is for another name"; }
    if code == -11 { return "secure connection failed"; }
    return "bad address";
}

// t[from..to] as a new text.
fn part(t: text, from: int, to: int) -> text {
    let b: bytes = alloc(to - from);
    let mut i: int = 0;
    while i < to - from {
        b[i] = t[from + i];
        i = i + 1;
    }
    return to_text(b);
}

fn starts(t: text, with: text) -> bool {
    if len(t) < len(with) {
        return false;
    }
    let mut i: int = 0;
    while i < len(with) {
        if t[i] != with[i] {
            return false;
        }
        i = i + 1;
    }
    return true;
}

// Writes `t` into `b` at `at`; where it ends.
fn put(b: bytes, at: int, t: text) -> int {
    let mut i: int = 0;
    while i < len(t) {
        b[at + i] = t[i];
        i = i + 1;
    }
    return at + len(t);
}

fn line_end(b: bytes, at: int) -> int {
    b[at] = 13;
    b[at + 1] = '\n';
    return at + 2;
}

// Where the headers end (after the empty line), or -1.
fn body_start(b: bytes, n: int) -> int {
    let mut i: int = 0;
    while i + 3 < n {
        if b[i] == 13 && b[i + 1] == '\n' && b[i + 2] == 13 && b[i + 3] == '\n' {
            return i + 4;
        }
        i = i + 1;
    }
    return -1;
}

fn main() {
    let a: text = args();
    let mut sp: int = 0;
    while sp < len(a) && a[sp] != ' ' {
        sp = sp + 1;
    }
    let url: text = part(a, 0, sp);
    let mut file: text = "";
    if sp + 1 < len(a) {
        file = part(a, sp + 1, len(a));
    }
    let secure: bool = starts(url, "https://");
    let mut from: int = 7;
    let mut port: int = 80;
    if secure {
        from = 8;
        port = 443;
    }
    if !(secure || starts(url, "http://")) || len(url) == from {
        print("usage: get <http[s]://host[:port]/path> [file]\n");
        exit(2);
    }

    // host[:port][/path]
    let mut i: int = from;
    while i < len(url) && url[i] != '/' && url[i] != ':' {
        i = i + 1;
    }
    let host: text = part(url, from, i);
    if i < len(url) && url[i] == ':' {
        i = i + 1;
        port = 0;
        while i < len(url) && url[i] >= '0' && url[i] <= '9' && port < 65536 {
            port = port * 10 + url[i] - '0';
            i = i + 1;
        }
        if port == 0 || port > 65535 || (i < len(url) && url[i] != '/') {
            fail("bad port");
        }
    }
    let mut path: text = "/";
    if i < len(url) {
        path = part(url, i, len(url));
    }

    let mut s: int = 0;
    if secure {
        s = connect_tls(host, port);
    } else {
        s = connect(host, port);
    }
    if s < 0 {
        fail(why(s));
    }
    let req: bytes = alloc(len(path) + len(host) + 80);
    let mut n: int = put(req, 0, "GET ");
    n = put(req, n, path);
    n = put(req, n, " HTTP/1.0");
    n = line_end(req, n);
    n = put(req, n, "Host: ");
    n = put(req, n, host);
    n = line_end(req, n);
    n = put(req, n, "User-Agent: jiro-get/0.1");
    n = line_end(req, n);
    n = line_end(req, n);
    if send(s, req, n) != n {
        fail("the request could not be sent");
    }

    // The whole reply, in a buffer that doubles when less than a chunk
    // of it is free.
    let mut buf: bytes = alloc(16384);
    let chunk: bytes = alloc(8192);
    let mut got: int = 0;
    let mut r: int = 1;
    while r > 0 {
        if len(buf) - got < len(chunk) {
            if got >= MAX {
                fail("the page is larger than 4 MiB");
            }
            let bigger: bytes = alloc(len(buf) * 2);
            let mut k: int = 0;
            while k < got {
                bigger[k] = buf[k];
                k = k + 1;
            }
            buf = bigger;
        }
        r = receive(s, chunk);
        if r < 0 {
            fail(why(r));
        }
        let mut k: int = 0;
        while k < r {
            buf[got + k] = chunk[k];
            k = k + 1;
        }
        got = got + r;
    }
    close(s);

    let body: int = body_start(buf, got);
    if body < 0 {
        fail("not an HTTP reply");
    }
    // The status: "HTTP/1.x 200 ..."
    if got < 12 || buf[9] != '2' {
        print("get: ");
        let mut e: int = 0;
        while e < body && buf[e] != 13 {
            e = e + 1;
        }
        print_bytes(buf, 0, e);
        print("\n");
        exit(1);
    }
    if len(file) > 0 {
        let out: bytes = alloc(got - body);
        let mut k: int = 0;
        while k < got - body {
            out[k] = buf[body + k];
            k = k + 1;
        }
        if write_file(file, out, got - body) < 0 {
            fail("cannot write the file");
        }
        print_int(got - body);
        print(" bytes saved in ");
        print(file);
        print("\n");
    } else {
        print_bytes(buf, body, got - body);
        if got > body && buf[got - 1] != '\n' {
            print("\n");
        }
    }
}
