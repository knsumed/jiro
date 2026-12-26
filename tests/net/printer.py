#!/usr/bin/env python3
"""Printers in software, for the boot tests, and a network on which they are
found.

  printer.py serve PORT KIND LOG    a printer (IPP over HTTP) on 127.0.0.1
  printer.py mdns QEMU_PORT OUR_PORT IPP_PORT LOG
                                    answers "who is a printer?" (DNS-SD)

serve checks each byte of the requests and of the pages: what is wrong is a
line with BAD in LOG, and the pages are saved as LOG-N.png. KIND: `pwg` (PWG
raster in colour, and JPEG), `urf` (grey, 600 dpi, IPP 1.1 alone, answers in
chunks), `hostile` (each answer is broken in another way).

mdns is on a QEMU hub beside QEMU's own network (`-netdev dgram`, a frame a
datagram), and speaks as 10.0.2.2, where this machine is.
"""
import socket, struct, sys, time

PWG = {"document-format-supported": (0x49, [b"image/pwg-raster", b"image/jpeg", b"application/octet-stream"]),
       "media-default": (0x44, [b"na_letter_8.5x11in"]),
       "pwg-raster-document-resolution-supported": (0x32, [struct.pack(">IIB", 300, 300, 3)]),
       "pwg-raster-document-type-supported": (0x44, [b"srgb_8", b"sgray_8"])}
URF = {"document-format-supported": (0x49, [b"image/urf"]), "media-default": (0x44, [b"iso_a4_210x297mm"]),
       "urf-supported": (0x44, [b"V1.4", b"CP1", b"W8", b"RS600"])}


def say(*a):
    print(*a, file=log)


def check(good, *what):
    if not good:
        say("BAD", *what)
    return good


def receive(c):
    """A request: its header, its body."""
    b = b""
    while b"\r\n\r\n" not in b:
        got = c.recv(65536)
        if not got:
            return None
        b += got
    head, body = b.split(b"\r\n\r\n", 1)
    lines = head.decode("ascii").split("\r\n")
    fields = {}
    for l in lines[1:]:
        name, value = l.split(": ", 1)
        check(name.lower() not in fields, "twice:", name)
        fields[name.lower()] = value
    n = int(fields["content-length"])
    while len(body) < n:
        got = c.recv(1 << 20)
        if not got:
            check(False, "the body ends after", len(body), "of", n)
            return None
        body += got
    check(len(body) == n, "more than it says")
    check(lines[0] == "POST /ipp/print HTTP/1.1", lines[0])
    check(set(fields) == {"host", "user-agent", "content-type", "content-length", "connection"}, "fields", sorted(fields))
    check(fields.get("host") == f"10.0.2.2:{port}" and fields.get("content-type") == "application/ipp" and fields.get("connection") == "close", fields)
    return body


def attributes(b):
    """The operation's attributes, in their order, and what follows them."""
    check(b[8] == 1, "no operation attributes")
    at, out = 9, []
    while b[at] != 3:
        tag = b[at]
        n = struct.unpack_from(">H", b, at + 1)[0]
        name = b[at + 3:at + 3 + n].decode("ascii")
        v = struct.unpack_from(">H", b, at + 3 + n)[0]
        value = b[at + 5 + n:at + 5 + n + v]
        check(len(value) == v and tag > 15, "attribute", name)
        if name:
            out.append((name, tag, [value]))
        else:
            check(out[-1][1] == tag, "a value of another kind")
            out[-1][2].append(value)
        at += 5 + n + v
    return out, b[at + 1:]


def group(tag, attrs):
    out = bytes([tag])
    for name, (kind, values) in attrs.items():
        for i, v in enumerate(values):
            n = name.encode() if i == 0 else b""
            out += struct.pack(">BH", kind, len(n)) + n + struct.pack(">H", len(v)) + v
    return out


FIRST = {"attributes-charset": (0x47, [b"utf-8"]), "attributes-natural-language": (0x48, [b"en"])}


def rows(b, at, w, h, bytes_):
    """A page's lines, packed as both kinds of raster have it."""
    out = bytearray()
    while len(out) < w * h * bytes_:
        times, at, line = b[at] + 1, at + 1, bytearray()
        while len(line) < w * bytes_:
            n = b[at]
            if n < 128:
                line += b[at + 1:at + 1 + bytes_] * (n + 1)
                at += 1 + bytes_
            else:
                check(n != 128, "a run of 128")
                line += b[at + 1:at + 1 + (257 - n) * bytes_]
                at += 1 + (257 - n) * bytes_
        check(len(line) == w * bytes_, "a line of", len(line))
        out += line * times
    check(len(out) == w * h * bytes_, "lines past the page")
    return bytes(out), at


def save(px, w, h, bytes_):
    global saved
    from PIL import Image
    saved += 1
    i = Image.frombytes("RGB" if bytes_ == 3 else "L", (w, h), px)
    i.save(f"{sys.argv[4]}-{saved}.png")
    dark = sum(1 for p in i.convert("L").resize((w // 10, h // 10)).getdata() if p < 200)
    say(f"page {saved}: {w} x {h}, {bytes_ * 8} bits, {'marked' if dark else 'EMPTY'}")


def pwg(b):
    check(b[:4] == b"RaS2", "no RaS2")
    at, pages = 4, 0
    while at < len(b):
        h = b[at:at + 1796]
        word = lambda o: struct.unpack_from(">I", h, o)[0]
        w, high, bpp = word(372), word(376), word(388)
        check(bpp in (8, 24), "bits", bpp)
        want = {276: 300, 280: 300, 340: 1, 352: 612, 356: 792, 372: 2550, 376: 3300, 384: 8, 388: bpp, 392: w * bpp // 8,
                400: 19 if bpp == 24 else 18, 420: bpp // 8, 456: 1, 460: 1, 480: 0xFFFFFF}
        for o in range(64, 1796, 4):
            if o != 452:
                check(word(o) == want.get(o, 0), "header", o, word(o))
        check(h[:64] == b"PwgRaster".ljust(64, b"\0"), "its name")
        total = word(452)
        px, at = rows(b, at + 1796, w, high, bpp // 8)
        save(px, w, high, bpp // 8)
        pages += 1
    check(total == pages, "pages", total, pages)


def urf(b):
    check(b[:8] == b"UNIRAST\0", "no UNIRAST")
    pages, at = struct.unpack_from(">I", b, 8)[0], 12
    for _ in range(pages):
        bpp, colours, duplex, quality = b[at:at + 4]
        w, h, dpi = struct.unpack_from(">III", b, at + 12)
        check((bpp, colours, duplex, quality, w, h, dpi) == (8, 0, 1, 4, 4961, 7016, 600), "header", bpp, colours, duplex, quality, w, h, dpi)
        check(b[at + 4:at + 12] == bytes(8) and b[at + 24:at + 32] == bytes(8), "header's rest")
        px, at = rows(b, at + 32, w, h, 1)
        save(px, w, h, 1)
    check(at == len(b), "after the last page")


def answer(c, body, chunks):
    if chunks:
        c.sendall(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nTransfer-Encoding: chunked\r\n\r\n")
        for i in range(0, len(body), 50):
            c.sendall(b"%x\r\n" % len(body[i:i + 50]) + body[i:i + 50] + b"\r\n")
        c.sendall(b"0\r\n\r\n")
    else:
        c.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: %d\r\n\r\n" % len(body) + body)


def request(c, kind):
    b = receive(c)
    if b is None:
        return
    version, op, number = struct.unpack_from(">HHI", b)
    head = lambda status: struct.pack(">HHI", 0x101 if kind == "urf" else 0x200, status, number) + group(1, FIRST)
    if kind == "urf" and version != 0x101:
        check(version == 0x200, "version", version)
        say("asked in IPP 2.0: refused")
        return answer(c, head(0x503) + b"\3", True)
    attrs, document = attributes(b)
    uri = f"ipp://10.0.2.2:{port}/ipp/print".encode()
    first = [("attributes-charset", 0x47, [b"utf-8"]), ("attributes-natural-language", 0x48, [b"en"]), ("printer-uri", 0x45, [uri])]
    check(attrs[:3] == first, "first attributes", attrs[:3])
    rest = attrs[3:]
    if op == 0x0B:
        check([(n, t) for n, t, _ in rest] == [("requested-attributes", 0x44)] and not document, "Get-Printer-Attributes", rest)
        say("asked what it takes")
        answer(c, head(0) + group(4, PWG if kind == "pwg" else URF) + b"\3", kind == "urf")
    elif op == 2:
        check([(n, t) for n, t, _ in rest] == [("requesting-user-name", 0x42), ("job-name", 0x42), ("document-format", 0x49)], "Print-Job", rest)
        check(rest[0][2] == [b"arcane"], "the user's name")
        name, what = rest[1][2][0].decode(), rest[2][2][0].decode()
        say(f"job {name}: {what}")
        if what == "image/pwg-raster" and kind == "pwg":
            pwg(document)
        elif what == "image/urf" and kind == "urf":
            urf(document)
        elif what == "image/jpeg" and kind == "pwg":
            say("the JPEG is", "whole" if document == open(sys.argv[5], "rb").read() else "BAD")
        else:
            check(False, "not a kind it takes")
        states["now"] = 3
        answer(c, head(0) + group(2, {"job-id": (0x21, [struct.pack(">I", 77)]), "job-state": (0x23, [struct.pack(">I", 3)])}) + b"\3", kind == "urf")
    elif op == 9:
        check(rest == [("job-id", 0x21, [struct.pack(">I", 77)]), ("requesting-user-name", 0x42, [b"arcane"]), ("requested-attributes", 0x44, [b"job-state"])] and not document, "Get-Job-Attributes", rest)
        states["now"] = {3: 5, 5: 9}.get(states["now"], 9)
        answer(c, head(0) + group(2, {"job-state": (0x23, [struct.pack(">I", states["now"])])}) + b"\3", kind == "urf")
    else:
        check(False, "operation", op)


def hostile(c, turn):
    ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\n"
    long = lambda b: ok + b"Content-Length: %d\r\n\r\n" % len(b) + b
    head = struct.pack(">HHI", 0x200, 0, 1) + group(1, FIRST)
    all_ = [("no HTTP", b"\0" * 5000), ("an endless head", b"HTTP/1.1 200 OK\r\n" + b"a: b\r\n" * 500000), ("an endless body", ok + b"\r\n" + b"x" * 3000000),
            ("a length that lies", ok + b"Content-Length: 4000000000\r\n\r\nabc"), ("a chunk that lies", ok + b"Transfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nabc"),
            ("a value that is not all there", long(head + b"\4\x49\0\3abc\xff\xffx")), ("no end", long(head)),
            ("a resolution of nonsense", long(head + group(4, {**URF, "urf-supported": (0x44, [b"W8", b"RS4294967295-99999-0"]), "media-default": (0x44, [b"x_1x99999999999mm"])}) + b"\3")),
            ("a paper of nonsense", long(head + group(4, {**PWG, "media-default": (0x44, [b"x_0x0mm"]), "pwg-raster-document-resolution-supported": (0x32, [b"\xff" * 9, b"", b"\0" * 9])}) + b"\3"))]
    receive(c)
    if turn < len(all_):
        name, b = all_[turn]
        say("hostile:", name)
        c.sendall(b)
    else:
        # And one that says nothing, slowly.
        say("hostile: a byte now and then")
        while True:
            c.sendall(b"H")
            time.sleep(1)


def serve():
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("127.0.0.1", port))
    s.listen()
    turn = 0
    while True:
        c, _ = s.accept()
        c.settimeout(100)
        try:
            if kind == "hostile":
                hostile(c, turn)
            else:
                request(c, kind)
            c.shutdown(socket.SHUT_WR)
        except (BrokenPipeError, ConnectionResetError, TimeoutError):
            pass
        except Exception as e:
            say("BAD request:", repr(e))
        turn += 1
        c.close()


def total(b):
    b += b"\0" * (len(b) % 2)
    n = sum(struct.unpack(f">{len(b) // 2}H", b))
    while n >> 16:
        n = (n & 0xFFFF) + (n >> 16)
    return n ^ 0xFFFF


def name(*labels):
    return b"".join(bytes([len(l)]) + l for l in labels) + b"\0"


def mdns():
    qemu, ours, ipp = map(int, sys.argv[2:5])
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", ours))
    service = name(b"_ipp", b"_tcp", b"local")
    asked = 0
    while True:
        f = s.recv(2000)
        if f[12:14] != b"\x08\0" or f[23] != 17 or f[30:34] != bytes([224, 0, 0, 251]):
            continue
        arcane, mac, port_, q = f[26:30], f[6:12], struct.unpack_from(">H", f, 34)[0], f[42:struct.unpack_from(">H", f, 38)[0] + 34]
        check(f[:6] == bytes([1, 0, 0x5E, 0, 0, 0xFB]) and f[36:38] == b"\x14\xe9", "where it goes")
        check(port_ != 5353 and q[2:12] == b"\0\0\0\1\0\0\0\0\0\0" and q[12:] == service + b"\0\x0c\0\1", "question", q.hex())
        udp = bytearray(f[34:42 + len(q)])
        check(total(f[26:34] + struct.pack(">HH", 17, len(udp)) + bytes(udp)) == 0 and total(f[14:34]) == 0, "checksum")
        asked += 1
        say("asked for printers:", asked)

        def send(m, source=(10, 0, 2, 2), sport=5353, dport=port_):
            source = bytes(source)
            u = struct.pack(">HHHH", sport, dport, 8 + len(m), 0) + m
            u = u[:6] + struct.pack(">H", total(source + arcane + struct.pack(">HH", 17, len(u)) + u) or 0xFFFF) + u[8:]
            h = struct.pack(">BBHHHBBH4s4s", 0x45, 0, 20 + len(u), 0, 0, 255, 17, 0, source, arcane)
            h = h[:10] + struct.pack(">H", total(h)) + h[12:]
            s.sendto(mac + bytes.fromhex("525500aa0002") + b"\x08\0" + h + u, ("127.0.0.1", qemu))

        def tells(who, port, id_=q[:2], path=b"ipp/print"):
            """A printer's answer: PTR, SRV and TXT, names pointing back."""
            record = lambda n, kind, data: n + struct.pack(">HHIH", kind, 1, 120, len(data)) + data
            m = id_ + b"\x84\0\0\1\0\1\0\0\0\2" + q[12:]
            at = len(m) + 12
            m += record(b"\xc0\x0c", 12, bytes([len(who)]) + who + b"\xc0\x0c")
            here = struct.pack(">H", 0xC000 | at)
            m += record(here, 33, struct.pack(">HHH", 0, 0, port) + name(b"printer", b"local"))
            text = b"".join(bytes([len(t)]) + t for t in (b"txtvers=1", b"rp=" + path, b"ty=" + who))
            return m + record(here, 16, text)

        good = tells(b"Tinta 9", ipp)
        # What must not be believed: another question's answer, one from
        # outside the network or another port; a loop of names; cut short.
        send(tells(b"wrong id", ipp, bytes([q[0] ^ 1, q[1]])))
        send(tells(b"from afar", ipp), (8, 8, 8, 8))
        send(tells(b"wrong port", ipp), sport=5354)
        send(good, dport=5353)
        send(q[:2] + b"\x84\0\0\0\xff\xff\0\0\xff\xff" + b"\xc0\x0c" * 200)
        for n in range(0, len(good) - 1, 7):
            send(tells(b"cut", ipp)[:n])
        send(good)


if __name__ == "__main__":
    saved, states = 0, {}
    if sys.argv[1] == "serve":
        port, kind = int(sys.argv[2]), sys.argv[3]
        log = open(sys.argv[4], "w", buffering=1)
        serve()
    else:
        log = open(sys.argv[5], "w", buffering=1)
        mdns()
