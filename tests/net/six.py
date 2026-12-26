#!/usr/bin/env python3
"""A network with IPv6 in one program, for the boot tests: the machine they
run on may have none. QEMU's `-netdev dgram` gives and takes one Ethernet
frame per UDP datagram.

  six.py QEMU_PORT OUR_PORT LOG [only6]

There is a router (fe80::2, 10.9.0.2) that advertises 2001:db8:6::/64 and
a name server, a DHCP server, and behind the router some machines, whose
names say what they do:

  both.test     on both, answers on both      v4.test, v6.test  on one
  dead.test     on both, silent over IPv6     refuses.test  refuses over IPv6
  small.test    the way there (IPv6) takes packets of 1300 bytes

The machines answer pings, HTTP on port 80 ("hello over ipv6 from ADDR";
/big: 300 KB; /gone: not a word more, as if it had lost its power), and on port 9 tell how much they were sent. The first
address arcane tries is taken. A datagram "tcp PORT" or "udp PORT" to port 7
of the router makes it call that port of the sender. All that it sees is
checked (checksums, hop limits), and said in LOG.
"""
import ipaddress, select, socket, struct, sys, time

qemu, ours = int(sys.argv[1]), int(sys.argv[2])
log = open(sys.argv[3], "w", buffering=1)
only6 = "only6" in sys.argv[4:]
sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 << 20)
sock.bind(("127.0.0.1", ours))

IP = ipaddress.ip_address
RMAC = bytes.fromhex("525600000002")
R6, DNS6, R4, ARCANE4 = IP("fe80::2"), IP("2001:db8:6::53"), IP("10.9.0.2"), IP("10.9.0.15")
LINK = ipaddress.ip_network("2001:db8:6::/64")
LIVE, DEAD, REFUSES, SMALL = (IP("2001:db8:77::" + x) for x in ("80", "dead", "81", "1300"))
LIVE4 = IP("203.0.113.80")
NAMES = {"both.test": (LIVE4, LIVE), "v4.test": (LIVE4, None), "v6.test": (None, LIVE), "dead.test": (LIVE4, DEAD),
         "refuses.test": (LIVE4, REFUSES), "small.test": (LIVE4, SMALL)}
OURS = {R6, DNS6, R4, LIVE, REFUSES, SMALL, LIVE4}
FIN, SYN, RST, PSH, ACK = 1, 2, 4, 8, 16

mac = b"\xff" * 6  # arcane's
said = set()
# When a frame of arcane's came last, and the last one after a silence.
heard = woke = 0.0


def say(*a):
    print(*a, file=log)


def once(*a):
    if a not in said:
        said.add(a)
        say(*a)


def total(b):
    if len(b) % 2:
        b += b"\0"
    s = sum(struct.unpack("!%dH" % (len(b) // 2), b))
    while s >> 16:
        s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF


def pseudo(src, dst, proto, n):
    return src.packed + dst.packed + struct.pack("!II" if src.version == 6 else "!HH", *((n, proto) if src.version == 6 else (proto, n)))


def frame(kind, data, to=None):
    sock.sendto(((to or mac) + RMAC + struct.pack("!H", kind) + data).ljust(60, b"\0"), ("127.0.0.1", qemu))


def send(src, dst, proto, data, hops=64, to=None):
    """Sends `data` with its checksum put in (at 16 in TCP, 6 in UDP, 2 in ICMP)."""
    at = {6: 16, 17: 6}.get(proto, 2)
    head = b"" if proto == 1 else pseudo(src, dst, proto, len(data))
    data = data[:at] + struct.pack("!H", total(head + data[:at] + b"\0\0" + data[at + 2:]) or 0xFFFF) + data[at + 2:]
    if src.version == 6:
        return frame(0x86DD, struct.pack("!IHBB", 6 << 28, len(data), proto, hops) + src.packed + dst.packed + data, to)
    h = struct.pack("!BBHHHBBH", 0x45, 0, 20 + len(data), 0, 0, hops, proto, 0) + src.packed + dst.packed
    frame(0x0800, h[:10] + struct.pack("!H", total(h)) + h[12:] + data, to)


def udp(src, sport, dst, dport, data, to=None):
    send(src, dst, 17, struct.pack("!HHHH", sport, dport, 8 + len(data), 0) + data, to=to)


def advertise():
    info = struct.pack("!BBBBIII", 3, 4, 64, 0xC0, 7200, 3600, 0) + LINK.network_address.packed
    dns = struct.pack("!BBHI", 25, 3, 0, 1800) + DNS6.packed
    send(R6, IP("ff02::1"), 58, struct.pack("!BBHBBHII", 134, 0, 0, 64, 0, 1800, 0, 0) + b"\x01\x01" + RMAC + info + dns, 255,
         bytes.fromhex("333300000001"))


defended = None


def icmp6(src, dst, hops, m):
    global defended
    kind = m[0]
    if kind == 1:
        say("BAD: arcane says that something is unreachable")
    elif kind == 143 and hops == 1:
        once("mld: groups are reported")
    elif kind == 128 and dst in OURS:
        once("echo asked over ipv6")
        send(dst, src, 58, b"\x81" + m[1:])
    elif kind in (133, 135) and hops != 255:
        say("BAD: hop limit", hops, "in neighbour discovery")
    elif kind == 133:
        once("a router is asked for")
        if time.time() < woke + 1:
            once("cable: a router is asked for at once")
        advertise()
    elif kind == 135:
        about = IP(m[8:24])
        if src == IP("::"):
            if about in LINK and defended is None:
                defended = about
                say("dad: the first address is taken")
                send(about, IP("ff02::1"), 58, struct.pack("!BBHI", 136, 0, 0, 0x20000000) + about.packed + b"\x02\x01" + RMAC, 255,
                     bytes.fromhex("333300000001"))
            elif about in LINK:
                once("dad: another address is tried" if about != defended else "BAD: the taken address again")
        elif about in OURS:
            send(about, src, 58, struct.pack("!BBHI", 136, 0, 0, 0x60000000) + about.packed + b"\x02\x01" + RMAC, 255)


def name_of(q):
    out, p = [], 12
    while q[p]:
        out.append(q[p + 1:p + 1 + q[p]].decode())
        p += 1 + q[p]
    return ".".join(out), p + 5


def dns(q):
    name, end = name_of(q)
    kind = struct.unpack("!H", q[end - 4:end - 2])[0]
    ip = NAMES.get(name, (None, None))[{1: 0, 28: 1}.get(kind, 0)]
    answer = b"" if ip is None else struct.pack("!HHHIH", 0xC00C, kind, 1, 60, len(ip.packed)) + ip.packed
    code = 0x8180 if name in NAMES else 0x8183
    return q[:2] + struct.pack("!HHHHH", code, 1, 1 if answer else 0, 0, 0) + q[12:end] + answer


def dhcp(m):
    kind = m[m.index(b"\x35\x01", 240) + 2]
    if kind == 1 and time.time() < woke + 1:
        once("cable: dhcp is asked at once")
    if only6 or kind not in (1, 3):
        return
    options = bytes([53, 1, 2 if kind == 1 else 5, 54, 4]) + R4.packed + bytes([51, 4, 0, 0, 14, 16, 1, 4, 255, 255, 255, 0, 3, 4]) + R4.packed
    options += bytes([6, 4]) + R4.packed + b"\xff"
    reply = b"\x02" + m[1:4] + m[4:8] + bytes(8) + ARCANE4.packed + bytes(8) + m[28:44] + bytes(192) + m[236:240] + options
    udp(R4, 67, IP("255.255.255.255"), 68, reply)


class Conn:
    """One TCP connection, sent again from the start of what is not
    acknowledged after a while."""

    def __init__(self, own, peer, client=None):
        self.own, self.peer, self.client = own, peer, client
        self.una = self.next = 1000
        self.rcv, self.out, self.fin, self.window, self.mss = 0, b"", False, 0, 536
        self.got, self.open, self.at, self.gone, self.calls = b"", False, 0.0, False, 0
        if client is not None:
            self.segment(SYN, b"")

    def segment(self, flags, data, seq=None):
        opt = struct.pack("!BBH", 2, 4, 1440) if flags & SYN else b""
        seq = self.una if seq is None else seq
        h = struct.pack("!HHIIBBHHH", self.own[1], self.peer[1], seq, self.rcv, (20 + len(opt)) * 4 & 0xF0, flags, 60000, 0, 0)
        send(self.own[0], self.peer[0], 6, h + opt + data)
        self.at = time.time()

    def push(self):
        while self.open:
            sent = self.next - self.una
            data = self.out[sent:sent + self.mss]
            last = self.fin and sent + len(data) == len(self.out)
            if sent > len(self.out) or not data and not last or sent + len(data) > max(self.window, 1):
                return
            self.segment(ACK | PSH | (FIN if last else 0), data, self.next)
            self.next += len(data) + last

    def input(self, seq, ack, flags, window, data, mss):
        if self.gone:
            if not flags & RST and not data and seq == self.rcv - 1:
                once("gone: asked whether it is still there")
            return False
        if flags & RST:
            say("tcp: reset by arcane", self.peer[1], "unlooked for" if self.client is None else "")
            return True
        if flags & SYN:
            self.rcv, self.mss = seq + 1, min(mss or 536, 1440 if self.own[0].version == 6 else 1460)
            if self.client is None:
                self.segment(SYN | ACK, b"")
            else:
                self.una = self.next = self.una + 1
                self.open, self.out, self.window = True, self.client, window
                self.segment(ACK, b"")
                self.push()
            return False
        self.window = window
        if not self.open and flags & ACK:
            self.una = self.next = self.una + 1
            self.open = True
        if self.una < ack <= self.next:
            self.out, self.una = self.out[ack - self.una:], ack
        if seq == self.rcv and (data or flags & FIN):
            self.got += data
            self.rcv += len(data) + (flags & FIN)
            self.segment(ACK, b"", self.next)
            self.serve(flags & FIN)
        elif data or flags & FIN:
            self.segment(ACK, b"", self.next)
        self.push()
        return bool(flags & FIN and self.fin)

    def serve(self, end):
        kind = "ipv%d" % self.own[0].version
        if self.client is not None:
            if end:
                say("called arcane over", kind + ":", self.got.decode())
                self.fin = True
        elif self.own[1] == 9 and end:
            self.out, self.fin = b"%d bytes, sum %d" % (len(self.got), sum(self.got)), True
        elif self.own[1] == 80 and b"\r\n\r\n" in self.got and not self.fin:
            path = self.got.split()[1].decode()
            self.gone = path == "/gone"
            if self.gone:
                return
            say("http over", kind, path, [x for x in self.got.decode().split("\r\n") if x.startswith("Host")][0])
            body = b"x" * 300000 if path == "/big" else b"hello over %s from %s\n" % (kind.encode(), str(self.own[0]).encode())
            self.out, self.fin = b"HTTP/1.0 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body, True


conns = {}


def tcp(src, dst, m):
    sport, dport, seq, ack, off, flags, window = struct.unpack("!HHIIBBH", m[:16])
    opts, mss = m[20:(off >> 4) * 4], 0
    while opts and opts[0]:
        if opts[0] == 2:
            mss = struct.unpack("!H", opts[2:4])[0]
        opts = opts[1:] if opts[0] == 1 else opts[max(opts[1], 1):]
    if dst == DEAD:
        return once("dead: a SYN with no answer")
    key = (dst, dport, src, sport)
    c = conns.get(key)
    if flags & SYN and c is None:
        if dst == REFUSES or dport not in (80, 9):
            return send(dst, src, 6, struct.pack("!HHIIBBHHH", dport, sport, 0, seq + 1, 0x50, RST | ACK, 0, 0, 0))
        c = conns[key] = Conn((dst, dport), (src, sport))
        if dst.version == 6 and mss != 1440 or dst.version == 4 and mss != 1460:
            say("BAD: MSS", mss)
    if c and c.input(seq, ack, flags, window, m[(off >> 4) * 4:], mss):
        del conns[key]


def ip_in(src, dst, proto, hops, data, whole):
    if proto != 1 and total(pseudo(src, dst, proto, len(data)) + data) != 0 or proto == 1 and total(data) != 0:
        return say("BAD: checksum, protocol", proto, "from", src)
    if src.version == 6 and src != IP("::") and (src.packed[11:13] == b"\xff\xfe" or src.packed[-3:] == mac[3:]):
        say("BAD: the card's address in", src)
    if dst == SMALL and len(whole) > 1300:
        once("small: too big, said so")
        return send(R6, src, 58, struct.pack("!BBHI", 2, 0, 0, 1300) + whole[:1232])
    if proto == 58:
        icmp6(src, dst, hops, data)
    elif proto == 1 and data[0] == 8 and dst in OURS:
        send(dst, src, 1, b"\0" + data[1:])
    elif proto == 1 and data[0] == 3:
        say("BAD: arcane says that something is unreachable")
    elif proto == 6:
        tcp(src, dst, data)
    elif proto == 17:
        sport, dport = struct.unpack("!HH", data[:4])
        body = data[8:]
        if dport == 67:
            dhcp(body)
        elif dport == 53 and dst in (DNS6, R4):
            once("dns over ipv%d" % src.version)
            udp(dst, 53, src, sport, dns(body))
        elif dport == 7:
            what, port = body.decode().split()
            me = LIVE if src.version == 6 else LIVE4
            say("arcane says", what, "over ipv%d" % src.version)
            if what == "tcp":
                own = (me, 40000 + len(conns))
                conns[own + (src, int(port))] = Conn(own, (src, int(port)), b"hello from the network\n")
            else:
                udp(me, 4000, src, int(port), b"datagram from the network")
        elif dport == 4000:
            say("arcane answers a datagram over ipv%d:" % src.version, body.decode())


next_advert = time.time() + 5
while True:
    if select.select([sock], [], [], 0.1)[0]:
        f = sock.recv(2048)
        kind, p = struct.unpack("!H", f[12:14])[0], f[14:]
        mac = f[6:12]
        if heard and time.time() > heard + 6:
            woke = time.time()
            # What it asks for is looked at now: nothing is said unasked.
            next_advert = woke + 30
        heard = time.time()
        if kind == 0x0806 and p[7] == 1 and not only6:
            asked = IP(p[24:28])
            if asked == R4:
                frame(0x0806, p[:7] + b"\x02" + RMAC + asked.packed + p[8:18])
        elif kind == 0x0800:
            n = struct.unpack("!H", p[2:4])[0]
            ip_in(IP(p[12:16]), IP(p[16:20]), p[9], p[8], p[(p[0] & 15) * 4:n], p[:n])
        elif kind == 0x86DD:
            n = struct.unpack("!H", p[4:6])[0]
            src, dst, at, proto = IP(p[8:24]), IP(p[24:40]), 40, p[6]
            if proto == 0:
                proto, at = p[40], 48
            ip_in(src, dst, proto, p[7], p[at:40 + n], p[:40 + n])
    now = time.time()
    for c in list(conns.values()):
        if (c.next > c.una or c.client is not None and not c.open) and now > c.at + 0.4:
            if c.open:
                c.next = c.una
                c.push()
            else:
                c.segment(SYN, b"")
                c.calls += 1
                if c.calls == 5:
                    say("not a word from arcane over ipv%d" % c.own[0].version)
    if now >= next_advert and now < heard + 4:
        next_advert = now + 30
        advertise()
