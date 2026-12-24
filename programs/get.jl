// get <url> [file]: fetches a page over HTTP or HTTPS (TLS 1.3, the
// certificate checked by jinxed) and prints it, or saves it in the file.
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

fn lower(c: int) -> int {
    if c >= 'A' && c <= 'Z' {
        return c + 32;
    }
    return c;
}

// Where the value of header `name` ("\nname:", lower case) starts in the
// headers b[0..end], spaces skipped; -1 if there is none.
fn header(b: bytes, end: int, name: text) -> int {
    let mut i: int = 0;
    while i + len(name) < end {
        let mut k: int = 0;
        while k < len(name) && lower(b[i + k]) == name[k] {
            k = k + 1;
        }
        if k == len(name) {
            let mut at: int = i + k;
            while at < end && b[at] == ' ' {
                at = at + 1;
            }
            return at;
        }
        i = i + 1;
    }
    return -1;
}

// The Content-Length the headers give, or -1.
fn content_length(b: bytes, end: int) -> int {
    let mut at: int = header(b, end, "\ncontent-length:");
    if at < 0 {
        return -1;
    }
    let mut n: int = 0;
    let mut digits: int = 0;
    while at < end && b[at] >= '0' && b[at] <= '9' && n < MAX {
        n = n * 10 + b[at] - '0';
        at = at + 1;
        digits = digits + 1;
    }
    if digits == 0 {
        return -1;
    }
    return n;
}

// True if the body comes in chunks (Transfer-Encoding: chunked).
fn chunked(b: bytes, end: int) -> bool {
    let at: int = header(b, end, "\ntransfer-encoding:");
    if at < 0 {
        return false;
    }
    let want: text = "chunked";
    let mut k: int = 0;
    while k < len(want) && at + k < end && lower(b[at + k]) == want[k] {
        k = k + 1;
    }
    return k == len(want);
}

fn hex(c: int) -> int {
    if c >= '0' && c <= '9' { return c - '0'; }
    if c >= 'a' && c <= 'f' { return c - 'a' + 10; }
    if c >= 'A' && c <= 'F' { return c - 'A' + 10; }
    return -1;
}

// Joins the chunks of b[from..to] in place (each: hex size, optional
// extensions, CRLF, the data, CRLF; a size of 0 ends); the new end, or -1
// if they are cut or malformed.
fn unchunk(b: bytes, from: int, to: int) -> int {
    let mut at: int = from;
    let mut out: int = from;
    while true {
        let mut size: int = 0;
        let mut digits: int = 0;
        while at < to && hex(b[at]) >= 0 && size < MAX {
            size = size * 16 + hex(b[at]);
            at = at + 1;
            digits = digits + 1;
        }
        if digits == 0 || size >= MAX {
            return -1;
        }
        while at < to && b[at] != '\n' {
            at = at + 1;
        }
        at = at + 1;
        if size == 0 {
            return out;
        }
        if at + size > to {
            return -1;
        }
        let mut k: int = 0;
        while k < size {
            b[out + k] = b[at + k];
            k = k + 1;
        }
        out = out + size;
        at = at + size + 2;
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

    // host[:port][/path]; an IPv6 address is in [ ]
    let mut i: int = from;
    if url[i] == '[' {
        while i < len(url) && url[i] != ']' {
            i = i + 1;
        }
    }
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
    let req: bytes = alloc(len(path) + len(host) + 160);
    let mut n: int = put(req, 0, "GET ");
    n = put(req, n, path);
    n = put(req, n, " HTTP/1.1");
    n = line_end(req, n);
    n = put(req, n, "Host: ");
    n = put(req, n, host);
    n = line_end(req, n);
    n = put(req, n, "User-Agent: arcane-get/0.2");
    n = line_end(req, n);
    n = put(req, n, "Accept-Encoding: identity");
    n = line_end(req, n);
    n = put(req, n, "Connection: close");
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
    // A secure connection that ended with no close_notify: maybe cut by
    // someone in the middle; only a length (or the last chunk) proves the
    // page is whole.
    let mut cut: bool = false;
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
        if r == -5 && secure {
            cut = true;
            r = 0;
        }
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
        // A redirect: where to.
        let at: int = header(buf, body, "\nlocation:");
        if got >= 12 && buf[9] == '3' && at >= 0 {
            let mut end: int = at;
            while end < body && buf[end] != 13 && buf[end] != '\n' {
                end = end + 1;
            }
            print("get: moved to ");
            print_bytes(buf, at, end - at);
            print("\n");
        }
        exit(1);
    }
    // The connection ended before all the page came (a secure one with no
    // close_notify, or a plain one cut).
    if chunked(buf, body) {
        got = unchunk(buf, body, got);
        if got < 0 {
            fail("the page was cut short");
        }
    } else {
        let want: int = content_length(buf, body);
        if (want >= 0 && got - body < want) || (want < 0 && cut) {
            fail("the page was cut short");
        }
        if want >= 0 && got - body > want {
            got = body + want;
        }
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
