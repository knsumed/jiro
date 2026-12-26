#!/usr/bin/env python3
"""A USB Wi-Fi adapter (Atheros AR9271) made of software, for QEMU, which has
no Wi-Fi card, with access points and a small network behind it. For
tools/test-boot.sh wifi.

It was written from what jinxed's driver was written from too: the adapter's
open program and Linux' ath9k_htc for the USB side, IEEE 802.11-2020 and the
RFCs for the air. So it shows that the driver does what these say, not that a
real adapter does. The cryptography is not jinxed's: it is Python's
`cryptography` package, and the curve worked out here in whole numbers, tried
against the standard's own examples ("wifi.py check").

  wifi.py check               the examples of the standards
  wifi.py FOLDER PROGRAM      listens on FOLDER/wifi.sock (usbredir, see
      devices.py) for QEMU. PROGRAM is the file the driver has to load into it.
      Or it is one of rtwifi.py's names of Realtek's chips, "8188eu"..., or of
      mtwifi.py's of MediaTek's, "7961".
      A line "wifi=WHAT" added to FOLDER/say makes it do something:
        attack           all that a hostile neighbour can send ("KRACK",
                         "FragAttacks", nonsense), and checks after each
        deauth           the access point sends the station away
        mute:N, loud:N   access point N (1, 2...) falls silent, or speaks again
        faint:N          it is heard at -88 dBm from then on
        gone, back       unplugged, plugged in
        junk, stall      Realtek's: sends transfers that lie, refuses a register
        ids:VVVVPPPP     plugged in next, it has these USB numbers
      What happens is in FOLDER/wifi.log; a line with "WRONG" is a mistake of
      the driver's.
"""
import hashlib, hmac, os, socket, struct, sys, threading, time
import mtwifi, rtwifi
try:
    from cryptography.exceptions import InvalidTag
    from cryptography.hazmat.primitives.ciphers.aead import AESCCM
    from cryptography.hazmat.primitives.ciphers import algorithms
    from cryptography.hazmat.primitives.cmac import CMAC
    from cryptography.hazmat.primitives.keywrap import aes_key_wrap
except ImportError:
    sys.exit("wifi.py needs Python's cryptography package")

h = bytes.fromhex
le16, be16, be32 = (lambda f: lambda *v: struct.pack(f % len(v), *v))("<%dH"), (lambda *v: struct.pack(">%dH" % len(v), *v)), (lambda *v: struct.pack(">%dI" % len(v), *v))
mac256 = lambda k, *m: hmac.new(k, b"".join(m), hashlib.sha256).digest()
mac1 = lambda k, *m: hmac.new(k, b"".join(m), hashlib.sha1).digest()
def cmac(k, m):
    c = CMAC(algorithms.AES(k)); c.update(m); return c.finalize()

# --- The curve P-256, and SAE (802.11, 12.4).
P = 2**256 - 2**224 + 2**192 + 2**96 - 1
N = 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551
B = 0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b
def on_curve(q): return q[1] ** 2 % P == (q[0] ** 3 - 3 * q[0] + B) % P
def root(v):
    y = pow(v, (P + 1) // 4, P)
    return y if y * y % P == v % P else None
def add(a, b):
    if a is None: return b
    if b is None: return a
    if a[0] == b[0]:
        if (a[1] + b[1]) % P == 0: return None
        m = (3 * a[0] ** 2 - 3) * pow(2 * a[1], -1, P)
    else: m = (b[1] - a[1]) * pow(b[0] - a[0], -1, P)
    x = (m * m - a[0] - b[0]) % P
    return x, (m * (a[0] - x) - a[1]) % P
def times(n, q):
    out = None
    while n:
        if n & 1: out = add(out, q)
        q, n = add(q, q), n >> 1
    return out
num = lambda b: int.from_bytes(b, "big")
b32 = lambda n: n.to_bytes(32, "big")
raw = lambda q: b32(q[0]) + b32(q[1])

def kdf(key, label, context, bits):
    out = b"".join(mac256(key, le16(i + 1), label, context, le16(bits)) for i in range((bits + 255) // 256))
    return out[:bits // 8]
def hunting(password, a, b):
    found = None
    for i in range(1, 41):
        seed = mac256(max(a, b) + min(a, b), password, bytes([i]))
        x = num(kdf(seed, b"SAE Hunting and Pecking", b32(P), 256))
        y = root(x ** 3 - 3 * x + B) if x < P else None
        if y is not None and found is None: found = (x, y if y & 1 == seed[31] & 1 else P - y)
    return found
def swu(u):
    z, A = P - 10, P - 3
    m = pow(z * z * pow(u, 4, P) + z * u * u, P - 2, P)
    x = -B * pow(A, -1, P) * (1 + m) % P if m else B * pow(z * A, -1, P) % P
    y = root(x ** 3 + A * x + B)
    if y is None:
        x = z * u * u * x % P
        y = root(x ** 3 + A * x + B)
    return x, y if y & 1 == u & 1 else P - y
def hashed(name, password, a, b):
    seed = mac256(name, password)
    def expand(info):
        t1 = mac256(seed, info, b"\1")
        return num((t1 + mac256(seed, t1, info, b"\2"))[:48]) % P
    pt = add(swu(expand(b"SAE Hash to Element u1 P1")), swu(expand(b"SAE Hash to Element u2 P2")))
    return times(num(mac256(bytes(32), max(a, b) + min(a, b))) % (N - 1) + 1, pt)

class Sae:
    """The access point's side."""
    def __init__(self, pwe, rand=None, mask=None):
        self.pwe, self.rand, mask = pwe, rand or num(os.urandom(31)) + 2, mask or num(os.urandom(31)) + 2
        self.scalar = (self.rand + mask) % N
        q = times(mask, pwe)
        self.element = (q[0], P - q[1])
        self.own = b32(self.scalar) + raw(self.element)
    def heard(self, body):
        """The other's scalar and element: false if they are not good."""
        self.other = body
        s, q = num(body[:32]), (num(body[32:64]), num(body[64:96]))
        if len(body) != 96 or not 1 < s < N or q[0] >= P or not on_curve(q): return False
        k = times(self.rand, add(times(s, self.pwe), q))
        total = b32((s + self.scalar) % N)
        keys = kdf(mac256(bytes(32), b32(k[0])), b"SAE KCK and PMK", total, 512)
        self.kck, self.pmk, self.pmkid = keys[:32], keys[32:], total[:16]
        return True
    def confirm(self, n, own=True):
        a, b = (self.own, self.other) if own else (self.other, self.own)
        return mac256(self.kck, le16(n), a, b)

# --- Frames' protection: CCMP and BIP (12.5.3, 12.5.4), and the keys (12.7).
def aad_nonce(f, pn):
    qos = f[0] & 0x8C == 0x88
    manage = f[0] & 0x0C == 0
    head = 26 if qos else 24
    a = bytes([f[0] if manage else f[0] & 0x8F, f[1] & 0xC7 & (0x7F if qos else 0xFF) | 0x40]) + f[4:22] + bytes([f[22] & 15, 0])
    tid = f[24] & 15 if qos else 0
    if qos: a += bytes([tid, 0])
    return head, a, bytes([tid | 0x10 * manage]) + f[10:16] + pn.to_bytes(6, "big")
def seal(key, f, pn, number=0, bad=False):
    """Frame `f`, sealed: its head says so."""
    f = bytes([f[0], f[1] | 0x40]) + f[2:]
    head, aad, nonce = aad_nonce(f, pn)
    p = pn.to_bytes(6, "little")
    out = AESCCM(key, 8).encrypt(nonce, f[head:], aad)
    if bad: out = out[:-1] + bytes([out[-1] ^ 1])
    return f[:head] + bytes([p[0], p[1], 0, 0x20 | number << 6]) + p[2:] + out
def unseal(key, f):
    """(its number, the text), or None."""
    head = aad_nonce(f, 0)[0]
    c = f[head:head + 8]
    if len(f) < head + 16 or not c[3] & 0x20: return None
    pn = int.from_bytes(c[:2] + c[4:], "little")
    _, aad, nonce = aad_nonce(f, pn)
    try: return pn, AESCCM(key, 8).decrypt(nonce, f[head + 8:], aad)
    except InvalidTag: return None
def sign(key, f, pn, number=4):
    mme = bytes([76, 16]) + le16(number) + pn.to_bytes(6, "little")
    aad = bytes([f[0], f[1] & 0xC7]) + f[4:22]
    return f + mme + cmac(key, aad + f[24:] + mme + bytes(8))[:8]
def prf(key, label, context, n):
    out = b"".join(mac1(key, label, b"\0", context, bytes([i])) for i in range((n + 19) // 20))
    return out[:n]
def psk(password, name): return hashlib.pbkdf2_hmac("sha1", password, name, 4096, 32)

def check():
    a, b = h("4d3f2fffe387"), h("a5d8aa958e3c")
    # 802.11-2020, J.4.
    assert psk(b"password", b"IEEE") == h("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e")
    assert psk(b"ThisIsAPassword", b"ThisIsASSID") == h("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af")
    # J.3, with a zero byte after the label, as in the text of 12.7.1.2.
    assert prf(b"Jefe", b"prefix", b"what do ya want for nothing?", 32) == h("51f4de5b33f249adf81aeb713a3c20f4fe631446fabdfa58244759ae58ef9009")
    # J.6.4.
    tk, sealed = h("c97c1f67ce371185514a8a19f2bdd52f"), h("0848c32c0fd2e128a57c5030f1844408abaea5b8fcba80330ce70020769703b5f3d0a2fe9a3dbf2342a643e43246e80c3c04d0197845ce0b16f97623")
    text = h("f8ba1a55d02f85ae967bb62fb6cda8eb7e78a050")
    assert unseal(tk, sealed) == (0xB5039776E70C, text) and seal(tk, sealed[:24] + text, 0xB5039776E70C) == sealed
    # 802.11-2012, M.9.1 (BIP).
    f = h("c0000000ffffffffffff02000000000002000000000009000200")
    assert sign(h("4ea9543e09cf2b1eca66ffc58bdecbcf"), f, 4)[26:] == h("4c1004000400000000004 8dfbfa7b8278872".replace(" ", ""))
    # J.10 (SAE).
    s = Sae(hunting(b"mekmitasdigoat", a, b), num(h("992465fd3daa3c60aa6565b7f62a2a7f2e12dd12f198faf4fbed89d7ff1ace94")), num(h("9507a90f777a044d6a0830b91ea3d5dd70bece44e1acffb86983b5e1bf9fb322")))
    assert s.own == h("2e2c0f0db52440ad146d967114ce005ce1eab0aa2c2e5c2871b774f6c2575c65d5ad9e00829707aa36ba8b859738fc961d08243505f47c035376d7ac4bc8d7b95083bf43827d0fc31ed778dd3671fd21a46d1091d64b6f9a1e1272621325dbe1")
    assert s.heard(h("591b96f3397fb945100848e7b550543b6720d88337ee93fc49fd6df7e08b5223e71b9bb048d3873f20556953a96c91536fd8ee6ca9b4a68a148b056a909be03e83ae208f60f8ef5537858074db06687032399862999b511e0a1552a5fea317c2"))
    assert s.kck == h("1e733f6d9bd53256287304338831b09a39406d121017073a5c30db36f36cb81a") and s.pmk == h("4e4dfab1a2dd8ac1a91790f953faaa452ae5c6873ab75b63605ba663f8a7fe59")
    pt = hashed(b"byteme", b"mekmitasdigoatpsk4internet", h("00095b66ec1e"), h("000b6bd90246"))
    assert raw(pt) == h("c93049b9e64000f848201649e999f2b5c22dea69b5632c9df4d633b8aa1f6c1e73634e94b53d82e7383a8d258199d9dc1a5ee8269d060382ccbf33e614ff59a0")
    print("wifi.py: the examples of the standards are right")

# --- The network behind the access points: DHCP, ARP, ping, names, a web server.
GATE, GATE_IP, GUEST_IP = h("020000000101"), bytes([10, 9, 0, 1]), bytes([10, 9, 0, 77])
BIG = b"".join(b"%07d\n" % i for i in range(40000))
def summed(b):
    b += b"\0" * (len(b) % 2)
    s = sum(struct.unpack(">%dH" % (len(b) // 2), b))
    while s >> 16: s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF
class Lan:
    def __init__(self, log, send):
        self.log, self.send, self.pongs, self.arps, self.tcp = log, send, {}, 0, {}
    def ip(self, proto, body, to=GUEST_IP, frm=GATE_IP):
        head = struct.pack(">BBHHHBBH", 0x45, 0, 20 + len(body), 1, 0, 64, proto, 0) + frm + to
        return h("0800") + head[:10] + be16(summed(head)) + head[12:] + body
    def udp(self, frm, to, body, ip=GUEST_IP): return self.ip(17, be16(frm, to, 8 + len(body), 0) + body, ip)
    def echo(self, n):
        body = be16(n, 1) + b"a hostile neighbour says hello"
        return self.ip(1, b"\x08\0" + be16(summed(b"\x08\0\0\0" + body)) + body)
    def ask_arp(self, frm=b"\x09"): return h("0806000108000604 0001") + GATE + GATE_IP[:3] + frm + bytes(6) + GUEST_IP
    def heard(self, guest, to, kind, b):
        """An Ethernet frame of the station's."""
        if kind == 0x0806 and len(b) >= 28:
            if b[7] == 2: self.arps += b[24:28] == GATE_IP[:3] + b"\x09"
            elif b[24:28] == GATE_IP: self.send(guest, h("0806000108000604 0002") + GATE + GATE_IP + b[8:18])
        elif kind == 0x0800 and len(b) >= 28 and to in (GATE, b"\xff" * 6):
            b = b[:num(b[2:4])]
            p = b[20:]
            if summed(b[:20]): return self.log("WRONG sum of an IP header")
            if b[9] == 1 and p[0] == 8 and b[16:20] == GATE_IP:
                q = b"\0\0" + be16(0) + p[4:]
                self.send(guest, self.ip(1, q[:2] + be16(summed(q)) + q[4:]))
            elif b[9] == 1 and p[0] == 0:
                n = num(p[4:6])
                self.pongs[n] = self.pongs.get(n, 0) + 1
            elif b[9] == 17 and p[2:4] == be16(67): self.dhcp(guest, p[8:])
            elif b[9] == 17 and p[2:4] == be16(53) and len(p) > 24:
                q = p[8:]
                self.send(guest, self.udp(53, num(p[:2]), q[:2] + h("8180 0001 0001 0000 0000") + q[12:q.index(b"\0", 12) + 5] + h("c00c 0001 0001 0000003c 0004") + GATE_IP))
            elif b[9] == 6: self.web(guest, p)
    def dhcp(self, guest, b):
        o, opts = b[240:], {}
        while len(o) > 2 and o[0] != 255: opts[o[0]], o = o[2:2 + o[1]], o[2 + o[1]:]
        kind = opts.get(53, b"\0")[0]
        if kind not in (1, 3): return
        self.log(f"dhcp {'offers' if kind == 1 else 'gives'} 10.9.0.77")
        head = b"\2" + b[1:16] + GUEST_IP + GATE_IP + bytes(4) + b[28:236] + b[236:240]
        opt = bytes([53, 1, 2 if kind == 1 else 5, 54, 4]) + GATE_IP + h("3304 00000e10 0104 ffffff00 0304") + GATE_IP + b"\6\4" + GATE_IP + b"\xff"
        self.send(b"\xff" * 6 if b[10] & 0x80 else guest, self.udp(67, 68, head + opt, b"\xff" * 4 if b[10] & 0x80 else GUEST_IP))
    def segment(self, port, c, flags, seq, body=b""):
        head = be16(80, port) + be32(seq & 0xFFFFFFFF, c["ack"] & 0xFFFFFFFF) + bytes([0x50, flags]) + be16(65000, 0, 0)
        s = summed(GATE_IP + GUEST_IP + be16(6, len(head) + len(body)) + head + body)
        self.send(c["guest"], self.ip(6, head[:16] + be16(s) + head[18:] + body))
    def web(self, guest, p):
        port, seq, ack, off, flags, window = struct.unpack(">H2xIIBBH", p[:16])
        body = p[(off >> 4) * 4:]
        if flags & 2:
            c = self.tcp[port] = dict(guest=guest, ack=seq + 1, out=b"", done=0, sent=0, at=time.time(), isn=1000)
            return self.segment(port, c, 0x12, 1000)
        c = self.tcp.get(port)
        if not c: return
        c["done"] = max(c["done"], (ack - c["isn"] - 1) & 0xFFFFFFFF if ack else 0)
        c["window"], c["at"] = window, time.time()
        if body and seq == c["ack"] & 0xFFFFFFFF:
            c["ack"] += len(body)
            if not c["out"]:
                text = BIG if body.startswith(b"GET /big") else b"hello from the air\n"
                c["out"] = b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %d\r\n\r\n" % len(text) + text
                self.log(f"http {body.split(b' ')[1].decode()}")
        if flags & 1: c["ack"] += 1
        if flags & 5:
            if flags & 1: self.segment(port, c, 0x10, c["isn"] + 1 + c["sent"] + 1)
            self.tcp.pop(port)
        elif c["done"] <= len(c["out"]): self.more(port, c)
    def more(self, port, c):
        if not c["out"]: return self.segment(port, c, 0x10, c["isn"] + 1)
        while c["sent"] < len(c["out"]) and c["sent"] + 1400 - c["done"] <= min(c["window"], 12000):
            n = c["sent"]
            c["sent"] = min(len(c["out"]), n + 1400)
            last = c["sent"] == len(c["out"])
            self.segment(port, c, 0x19 if last else 0x10, c["isn"] + 1 + n, c["out"][n:c["sent"]])
    def tick(self):
        for port, c in list(self.tcp.items()):
            if c["out"] and c["done"] < len(c["out"]) and time.time() > c["at"] + 0.4:
                c["sent"], c["at"] = c["done"], time.time()
                self.more(port, c)

# --- Access points.
SUITE = h("000fac")
def element(id, b): return bytes([id, len(b)]) + b
def elements(b):
    while len(b) >= 2 and len(b) >= 2 + b[1]:
        yield b[0], b[2:2 + b[1]]
        b = b[2 + b[1]:]
class Ap:
    def __init__(self, air, i, name, channel, signal, password=b"", akms=(), pmf=0, h2e=False, hidden=False, transition=False):
        self.air, self.name, self.channel, self.signal, self.password = air, name, channel, signal, password
        self.akms, self.pmf, self.h2e, self.hidden, self.transition = akms, pmf, h2e, hidden, transition
        self.bssid, self.mute, self.sta, self.seq = bytes([2, 0, 0, 0, 9, i]), False, None, 0
        self.gtk, self.gtk_id, self.gtk_pn, self.igtk, self.igtk_pn = os.urandom(16), 1, 0, os.urandom(16), 1
        rsn = h("0100") + SUITE + b"\4" + le16(1) + SUITE + b"\4" + le16(len(akms)) + b"".join(SUITE + bytes([a]) for a in akms) + le16({0: 0, 1: 0x80, 2: 0xC0}[pmf])
        self.rsn = element(48, rsn + (h("0000") + SUITE + b"\6" if pmf else b"")) if akms else b""
        self.rsnx = element(244, b"\x20") if h2e else b""
        self.pmk = psk(password, name) if {2, 6} & set(akms) else None
    def label(self): return f"{self.name.decode()} on {self.bssid.hex(':')}"
    def beacon(self, shown):
        caps = 0x0421 | (0x10 if self.akms else 0)
        ht = h("0c00 17 ff000000000000000000000000000000 0000 00000000 00")
        b = struct.pack("<QHH", int(time.time() * 1e6), 100, caps) + element(0, self.name if shown else b"") + element(1, h("82848b960c121824")) + element(3, bytes([self.channel]))
        return b + element(5, h("00010000")) + element(50, h("3048606c")) + self.rsn + element(45, ht) + element(61, bytes([self.channel]) + bytes(21)) + self.rsnx + element(221, h("0050f2020101 0000 03a40000 27a40000 42435e00 62322f00"))
    def manage(self, kind, body, to, flags=0):
        self.seq += 1
        return bytes([kind, flags, 0, 0]) + to + self.bssid * 2 + le16(self.seq << 4 & 0xFFFF) + body
    def tell(self, f):
        # A station that said it is away gets its frames when it is back.
        s = self.sta
        # So do those for all: they wait for the beacon that announces them.
        if s and s.get("away") and (f[4:10] == s["mac"] or f[4] & 1) and f[0] & 8:
            s["kept"].append(f)
            if f[4] & 1: self.air.log("a frame for all waits for the station")
        else: self.air.send(self, f)
    # To the station: text of an Ethernet type, in a QoS frame.
    def frame(self, to, text, qos=0, seq=None, more=0):
        if seq is None:
            self.seq += 1
            seq = self.seq << 4
        return bytes([0x88, 2 | more, 0, 0]) + to + self.bssid + GATE + le16(seq & 0xFFFF, qos) + text
    def data(self, to, text, plain=False, source=GATE):
        text = h("aaaa03000000") + text
        if to[0] & 1:
            f = self.frame(to, text)
            f = bytes([8, f[1]]) + f[2:16] + source + f[22:24] + f[26:]
            if self.akms:
                self.gtk_pn += 1
                f = seal(self.gtk, f, self.gtk_pn, self.gtk_id)
        else:
            f = self.frame(to, text)
            if self.akms and not plain:
                self.sta["pn"] += 1
                f = seal(self.sta["tk"], f, self.sta["pn"])
        self.tell(f)
        return f
    # EAPOL-Key.
    def key(self, info, data=b"", nonce=bytes(32), counter=None, rsc=0):
        s = self.sta
        if counter is None:
            s["counter"] += 1
            counter = s["counter"]
        b = bytes([2]) + be16(info | s["version"], 16) + counter.to_bytes(8, "big") + nonce + bytes(16) + rsc.to_bytes(8, "little") + bytes(8 + 16) + be16(len(data)) + data
        b = b"\2\3" + be16(len(b)) + b
        return b[:81] + (self.mic(b) if info & 0x100 else bytes(16)) + b[97:]
    def mic(self, b):
        k = self.sta["kck"]
        return mac1(k, b)[:16] if self.sta["version"] == 2 else cmac(k, b)
    def wrapped(self, data):
        if len(data) % 8: data += b"\xdd" + bytes(-(len(data) + 1) % 8)
        return aes_key_wrap(self.sta["kek"], data)
    def group_keys(self):
        out = b"\xdd" + bytes([22]) + SUITE + bytes([1, self.gtk_id, 0]) + self.gtk
        if self.sta["pmf"]: out += b"\xdd" + bytes([28]) + SUITE + b"\x09" + le16(4) + self.igtk_pn.to_bytes(6, "little") + self.igtk
        return out
    def third(self, counter=None):
        data = self.rsn + self.rsnx + self.group_keys()
        if self.transition: data += h("dd05506f9a2001")
        return self.key(0x13C8, self.wrapped(data), self.sta["anonce"], counter, self.gtk_pn)
    def heard(self, f):
        """A frame of the station's that is for this one."""
        kind, frm, s, log = f[0], f[10:16], self.sta, self.air.log
        if kind == 0x40:
            asked = dict(elements(f[24:])).get(0, b"")
            if asked == self.name or not asked and not self.hidden: self.tell(self.manage(0x50, self.beacon(asked == self.name or not self.hidden), frm))
        elif kind == 0xB0: self.auth(frm, f[24:])
        elif kind == 0x00: self.assoc(frm, f[24:])
        elif not s or s["mac"] != frm: return
        if s and s["mac"] == frm and kind & 0x0F == 8:
            s["away"] = f[1] & 0x10
            kept, s["kept"] = s.get("kept", []), []
            if s["away"]: s["kept"] = kept
            else:
                for k in kept: self.tell(k)
        if not s: return
        if kind == 0xD0 or kind == 0xC0 or kind == 0xA0:
            if s["pmf"] and s.get("on"):
                got = unseal(s["tk"], f) if f[1] & 0x40 and s.get("tk") else None
                if not got: return log("WRONG management frame without protection")
                self.number(got[0], "manage")
                f = f[:24] + got[1]
            if kind != 0xD0:
                log(f"left {self.label()}")
                self.sta = None
            elif f[24:26] == b"\x08\0": self.tell(self.sealed_manage(0xD0, b"\x08\1" + f[26:28]))
        elif kind in (0x08, 0x88):
            head = 26 if kind == 0x88 else 24
            text = f[head:]
            if f[1] & 0x40:
                got = unseal(s["tk"], f) if s.get("tk") else None
                if not got: return log("WRONG frame that cannot be opened")
                self.number(got[0], f[24] & 15 if kind == 0x88 else 0)
                text = got[1]
            type = num(text[6:8])
            if type == 0x888E: self.eapol(text[8:])
            elif self.akms and not f[1] & 0x40: log("WRONG text without protection")
            elif s.get("on"):
                # What is for all is repeated, to who said it too.
                if f[16] & 1: self.data(f[16:22], text[6:], source=frm)
                self.air.lan.heard(frm, f[16:22], type, text[8:])
            else: log("WRONG text before the handshake's end")
    def sealed_manage(self, kind, body):
        f = self.manage(kind, body, self.sta["mac"])
        if not self.sta["pmf"]: return f
        self.sta["pn"] += 1
        return seal(self.sta["tk"], f, self.sta["pn"])
    def number(self, pn, tid):
        s = self.sta
        if pn in s["used"]: self.air.log(f"WRONG number {pn} used twice with one key (KRACK)")
        s["used"].add(pn)
    def auth(self, frm, b):
        alg, n, status = struct.unpack("<3H", b[:6])
        answer = lambda n, status, body=b"": self.tell(self.manage(0xB0, le16(alg, n, status) + body, frm))
        if alg == 0 and 8 not in self.akms or alg == 0 and len(self.akms) > 1:
            self.sta = dict(mac=frm, pmf=False)
            return answer(2, 0)
        if alg != 3 or 8 not in self.akms: return answer(n + 1, 13)
        if n == 1:
            hash = status == 126
            if hash and not self.h2e: return self.air.log("WRONG hash-to-element where it is not known")
            if b[6:8] != le16(19): return answer(1, 77, b[6:8])
            token, rest = b"", b[8:]
            if len(rest) > 96: token, rest = (rest[96 + 3:], rest[:96]) if hash else (rest[:-96], rest[-96:])
            # Once in a while it is busy, and wants its token back.
            want = mac256(b"token", frm)
            if token != want and not self.air.asked:
                self.air.asked = True
                self.air.log("sae: busy, a token first")
                return answer(1, 76, le16(19) + (element(255, b"\x5d" + want) if hash else want))
            sae = Sae(hashed(self.name, self.password, frm, self.bssid) if hash else hunting(self.password, frm, self.bssid))
            if not sae.heard(rest): return answer(1, 1)
            self.air.log(f"sae: {'hash to element' if hash else 'hunting and pecking'}{', with the token' if token else ''}")
            self.sta = dict(mac=frm, pmf=True, sae=sae)
            answer(1, status, le16(19) + sae.own)
        elif n == 2 and self.sta and self.sta.get("sae"):
            sae, c = self.sta["sae"], struct.unpack("<H", b[6:8])[0]
            if b[8:40] != sae.confirm(c, False): return self.air.log("sae: another password")
            self.sta["pmk"] = sae.pmk
            answer(2, 0, le16(1) + sae.confirm(1))
    def assoc(self, frm, b):
        s = self.sta
        if not s or s["mac"] != frm: return
        e = dict(elements(b[4:]))
        akm = e[48][17] if 48 in e else 0
        ok = e.get(0) == self.name and (akm in self.akms if self.akms else akm == 0) and (akm == 8) == ("sae" in s)
        caps = struct.unpack("<H", e[48][18:20])[0] if 48 in e and len(e[48]) >= 20 else 0
        if self.pmf == 2 and not caps & 0x80: ok = False
        self.tell(self.manage(0x10, le16(0x431, 0 if ok else 40, 0xC001) + element(1, h("82848b960c121824")), frm))
        if not ok: return self.air.log("WRONG request to join")
        rsn = element(48, e[48]) if akm else b""
        if 244 in e: rsn += element(244, e[244])
        self.sta = s = dict(mac=frm, akm=akm, pmf=bool(caps & 0x80 and self.pmf), pmk=s.get("pmk", self.pmk), rsn=rsn, counter=0, pn=0, used=set(), version={2: 2, 6: 3, 8: 0, 0: 0}[akm])
        self.air.log(f"joined {self.label()} (kind of key {akm}, {'protected' if s['pmf'] else 'unprotected'} management)")
        if not akm:
            s["on"] = True
            return
        s["anonce"] = os.urandom(32)
        self.shake()
    def shake(self):
        """Message 1 or 3, until it is answered."""
        s = self.sta
        s["again"], s["tries"] = time.time() + 0.3, s.get("tries", 0) + 1
        if s["tries"] > 6:
            self.air.log("the handshake has no end")
            self.sta = None
        else: self.data(s["mac"], h("888e") + (self.third() if "new" in s else self.key(0x88, nonce=s["anonce"])), plain=True)
    def eapol(self, b):
        s, log = self.sta, self.air.log
        info, counter, nonce, mic = num(b[5:7]), num(b[9:17]), b[17:49], b[81:97]
        if not s["counter"] - 6 < counter <= s["counter"] or not info & 0x100: return log(f"WRONG answer with counter {counter}")
        if info & 8 and not info & 0x200:
            a = min(self.bssid, s["mac"]) + max(self.bssid, s["mac"]) + min(s["anonce"], nonce) + max(s["anonce"], nonce)
            keys = prf(s["pmk"], b"Pairwise key expansion", a, 48) if s["akm"] == 2 else kdf(s["pmk"], b"Pairwise key expansion", a, 384)
            s["kck"], s["kek"], new = keys[:16], keys[16:32], keys[32:]
            if self.mic(b[:81] + bytes(16) + b[97:]) != mic: return log("message 2: another password")
            if b[99:99 + num(b[97:99])] != s["rsn"]: return log("WRONG elements in message 2")
            s["tk"] = None
            s["new"] = new
            return self.shake()
        if self.mic(b[:81] + bytes(16) + b[97:]) != mic: return log("WRONG signature of message 4")
        if info & 8:
            if not s.get("on"):
                s["tk"], s["on"] = s["new"], True
                log(f"keys agreed with {self.label()}")
            s["fourths"] = s.get("fourths", 0) + 1
        else: s["groups"] = s.get("groups", 0) + 1

class Air:
    def __init__(self, adapter, log):
        self.adapter, self.log, self.asked = adapter, log, False
        W2, W3 = b"correct horse", b"battery staple"
        self.aps = [
            Ap(self, 1, b"home", 6, -50, W3, (8,), 2, h2e=True),
            Ap(self, 2, b"home", 11, -76, W3, (8,), 2, h2e=True),
            Ap(self, 3, b"old house", 3, -60, W2, (2,)),
            Ap(self, 4, b"both", 8, -65, W3, (2, 8), 1, transition=True),
            Ap(self, 5, b"cellar", 9, -70, W2, (6,), 2, hidden=True),
            Ap(self, 6, b"station", 1, -72),
            Ap(self, 7, b"office", 4, -80, akms=(1,)),
        ]
        self.lan = Lan(log, self.down)
    def send(self, ap, f):
        if not ap.mute: self.adapter.hear(ap, f)
    def with_us(self): return next((a for a in self.aps if a.sta and a.sta.get("on") and not a.mute), None)
    def down(self, to, text):
        ap = self.with_us()
        if ap: ap.data(to, text)
    def up(self, f, channel):
        for a in self.aps:
            if a.channel == channel and not a.mute and f[4:10] in (a.bssid, b"\xff" * 6): a.heard(f)
    def beacons(self):
        while True:
            for a in self.aps: self.send(a, a.manage(0x80, a.beacon(not a.hidden), b"\xff" * 6))
            self.lan.tick()
            with self.adapter.lock:
                for a in self.aps:
                    if a.sta and "again" in a.sta and not a.sta.get("on") and time.time() > a.sta["again"]: a.shake()
            time.sleep(0.1)

    # What a hostile neighbour does. Each echo has a number: 1xxx must not be
    # answered, 2xxx must be.
    def attack(self):
        ap, lan, log = self.with_us(), self.lan, self.log
        if not ap: return log("attack: nobody is here")
        s, to = ap.sta, ap.sta["mac"]
        snap = h("aaaa03000000")
        text = lambda n: snap + lan.echo(n)
        def number():
            s["pn"] += 1
            return s["pn"]
        def answered(n, what):
            for _ in range(30):
                if lan.pongs.get(n): break
                time.sleep(0.1)
            log(f"{'attack' if lan.pongs.get(n) == 1 else 'WRONG'}: {what}: {lan.pongs.get(n, 0)} answers")
        def quiet(n, what):
            time.sleep(0.5)
            log(f"{'WRONG' if lan.pongs.get(n) else 'attack'}: {what}: {lan.pongs.get(n, 0)} answers")
        good = seal(s["tk"], ap.frame(to, text(0x2001)), number())
        ap.tell(good); answered(0x2001, "a good frame")
        ap.tell(good); time.sleep(0.5); answered(0x2001, "the same frame again")
        ap.tell(ap.frame(to, text(0x1001))); quiet(0x1001, "a frame without protection")
        ap.tell(seal(s["tk"], ap.frame(to, text(0x1002)), number(), bad=True)); quiet(0x1002, "a frame with a wrong signature")
        # FragAttacks: pieces.
        def pieces(n, second):
            t, ap.seq = text(n), ap.seq + 1
            f = [ap.frame(to, t[:24], seq=ap.seq << 4, more=4), ap.frame(to, t[24:], seq=ap.seq << 4 | 1)]
            ap.tell(seal(s["tk"], f[0], number()))
            second(f[1])
        pieces(0x2003, lambda f: ap.tell(seal(s["tk"], f, number()))); answered(0x2003, "a frame in two pieces")
        pieces(0x1003, ap.tell); quiet(0x1003, "a second piece without protection")
        def gap(f): number(); ap.tell(seal(s["tk"], f, number()))
        pieces(0x1004, gap); quiet(0x1004, "pieces whose numbers do not follow")
        # FragAttacks: the bit that says "several in one", which is not signed.
        inner = to + GATE + be16(len(text(0x1005))) + text(0x1005)
        fake = snap + h("0800") + bytes(6) + inner
        f = seal(s["tk"], ap.frame(to, fake), number())
        ap.tell(f[:24] + bytes([f[24] | 0x80]) + f[25:]); quiet(0x1005, "a frame turned into several")
        # An echo with a frame of no known kind before or after it.
        one = lambda t: to + GATE + be16(len(t)) + t + bytes(-(14 + len(t)) % 4)
        for n, two in ((0x2005, one(text(0x2005)) + one(snap + h("88b5") + b"none")), (0x2006, one(snap + h("88b5") + b"none") + one(text(0x2006)))):
            ap.tell(seal(s["tk"], ap.frame(to, two, qos=0x80), number()))
            answered(n, f"one of two in one, {n:x}")
        # KRACK: message 3 again, with the next counter and with the old one.
        lan.pongs.clear()
        old, fourths = s["counter"], s["fourths"]
        ap.data(to, h("888e") + ap.third(old))
        time.sleep(0.5)
        log(f"{'attack' if s['fourths'] == fourths else 'WRONG'}: message 3 with an old counter")
        ap.data(to, h("888e") + ap.third())
        time.sleep(0.5)
        log(f"attack: message 3 again: {s['fourths'] - fourths} answers")
        ap.tell(good); quiet(0x2001, "a frame from before message 3")
        ap.data(to, lan.echo(0x2007)); answered(0x2007, "a good frame after it")
        # The group's key again: its counter stays too.
        lan.arps = 0
        f = ap.data(b"\xff" * 6, lan.ask_arp())
        time.sleep(0.5)
        rekey = lambda: ap.data(to, h("888e") + ap.key(0x1380, ap.wrapped(ap.group_keys())))
        rekey()
        time.sleep(0.5)
        ap.tell(f)
        time.sleep(0.5)
        log(f"{'attack' if lan.arps == 1 and s.get('groups') == 1 else 'WRONG'}: the group's key again: {lan.arps} answers, {s.get('groups')} thanks")
        ap.gtk, ap.gtk_id, ap.gtk_pn, lan.arps = os.urandom(16), 2, 0, 0
        rekey()
        time.sleep(0.5)
        ap.data(b"\xff" * 6, lan.ask_arp())
        time.sleep(0.5)
        log(f"{'attack' if lan.arps == 1 else 'WRONG'}: a new key for the group: {lan.arps} answers")
        f = seal(s["tk"], ap.frame(b"\xff" * 6, snap + lan.ask_arp()), number())
        ap.tell(f)
        time.sleep(0.5)
        log(f"{'attack' if lan.arps == 1 else 'WRONG'}: a frame for all under one's own key: {lan.arps} answers")
        if s["pmf"]:
            ap.tell(ap.manage(0xC0, le16(7), to))
            ap.tell(ap.manage(0xC0, le16(7), b"\xff" * 6))
            ap.tell(sign(os.urandom(16), ap.manage(0xC0, le16(7), b"\xff" * 6), 99))
            time.sleep(1)
            ap.data(to, lan.echo(0x2008)); answered(0x2008, "sent away without protection")
        # Nonsense: beacons, answers and more, cut and changed.
        import random
        r = random.Random(7)
        for i in range(3000):
            f = bytearray(ap.manage(r.choice([0x80, 0x50, 0x10, 0xB0, 0xD0, 0x80]), ap.beacon(True), r.choice([to, b"\xff" * 6])))
            f[21] = r.choice([ap.bssid[5], r.randrange(100, 104)]); f[15] = f[21]
            for _ in range(r.randrange(1, 9)): f[r.randrange(24, len(f))] = r.choice([0, 1, 0x7F, 0xFF, 48, 221, r.randrange(256)])
            ap.tell(bytes(f[:r.randrange(20, len(f) + 1)]))
            g = bytearray(ap.frame(to, os.urandom(r.randrange(0, 60)), qos=r.randrange(65536)))
            g[0], g[1] = r.choice([8, 0x88, 0xC8]), r.choice([2, 0x42, 3, 0x46, 0x82])
            ap.tell(bytes(g))
            if i % 50 == 0: time.sleep(0.05)
        time.sleep(1)
        now = self.with_us()
        if now is ap: ap.data(to, lan.echo(0x2009))
        answered(0x2009, "after 6000 frames of nonsense")
        log("attack: done")

# --- The adapter.
def eeprom():
    b = bytearray(376)
    def put(at, x): b[at:at + len(x)] = bytes(x)
    modal, piers, cal, cck, ofdm, ht20, limits = LAYOUT
    put(0, le16(376)); put(4, le16(0xE003)); put(12, GUEST); put(18, [1, 1])
    b[modal + 20], b[modal + 24], b[modal + 37] = 3, 6, 2
    put(modal + 48, [0, 0x80, 0, 0]); put(piers, [112, 142, 172])
    for p in range(3): put(cal + 20 * p, [20, 28, 36, 44, 50, 0, 8, 14, 20, 26, 2, 20, 40, 70, 100, 4, 30, 60, 90, 120])
    for at, n in ((cck, 4), (ofdm, 4), (ht20, 8)):
        for i, ch in enumerate((112, 172, 255)): put(at + i * (n + 1), [ch] + [34 + 4 * i] * n)
    b[limits] = 0x12
    put(limits + 12, [112, 30, 117, 60 | 0x40, 172, 32, 255, 0])
    s = 0xFFFF
    for w in struct.unpack("<188H", b): s ^= w
    put(2, le16(s))
    return struct.unpack("<188H", b)
GUEST = h("02156d010203")
# Where in it: the radio, the channels measured, their curves, the powers
# wished for (three kinds of rates), the countries' limits.
LAYOUT = 52, 120, 123, 183, 198, 213, 267

class Adapter:
    def __init__(self, folder, program):
        self.log_file = open(f"{folder}/wifi.log", "w", buffering=1)
        self.start = time.time()
        self.program = open(program, "rb").read()
        path = f"{folder}/wifi.sock"
        if os.path.exists(path): os.unlink(path)
        self.server = socket.socket(socket.AF_UNIX)
        self.server.bind(path)
        self.server.listen(1)
        self.sock, self.lock, self.eeprom, self.ids = None, threading.RLock(), eeprom(), (0x0CF3, 0x9271)
        self.fresh()
        self.air = Air(self, self.log)
        threading.Thread(target=self.air.beacons, daemon=True).start()
        threading.Thread(target=self.run, daemon=True).start()
    def log(self, s): self.log_file.write(f"{time.time() - self.start:7.2f} {s}\n")
    def fresh(self):
        self.loaded, self.runs, self.regs, self.ends, self.nodes = bytearray(), False, {}, {}, {}
        self.listens, self.queue, self.asked, self.stream = False, [], [], b""

    # What the station hears.
    def hear(self, ap, f):
        with self.lock:
            if not self.runs or not self.listens or self.channel() != ap.channel: return
            filter, group = self.regs.get(0x803C, 0), f[4] & 1
            mine = f[4:10] == self.regs.get(0x8000, 0).to_bytes(4, "little") + le16(self.regs.get(0x8004, 0) & 0xFFFF)
            if f[0] == 0x80:
                with_ = self.regs.get(0x8008, 0).to_bytes(4, "little") + le16(self.regs.get(0x800C, 0) & 0xFFFF)
                if not (filter & 0x10 or filter & 0x200 and f[16:22] == with_): return
            elif not (filter & (4 if f[4:10] == b"\xff" * 6 else 2) if group else filter & 1 and mine): return
            if f[0] & 0x8C == 0x88 and len(f) > 26: f = f[:26] + b"\0\0" + f[26:]
            status = struct.pack(">QHBBb", int(time.time() * 1e6), len(f) + 4, 0, 0, ap.signal + 95) + bytes(27)
            m = status + f + b"FCS!"
            m = bytes([self.ends.get(0x107, 0), 0]) + be16(len(m)) + bytes(4) + m
            # As many as a busy adapter keeps.
            if len(self.queue) < 200: self.queue.append(le16(len(m), 0x4E00) + m + bytes(-len(m) % 4))
            self.give()
    def give(self):
        while self.asked and self.queue:
            id, length, head = self.asked.pop(0)
            b = b""
            while self.queue and len(b) + len(self.queue[0]) <= length: b += self.queue.pop(0)
            self.put(101, struct.pack("<BBHIH", 0x82, 0, len(b) & 0xFFFF, 0, len(b) >> 16) + b, id)
    def channel(self):
        mhz = round((self.regs.get(0x9874, 0) & 0x0FFFFFFF) * 15 / 65536)
        return (mhz - 2407) // 5 if (mhz - 2407) % 5 == 0 else 0

    # The program that runs in it.
    def tell(self, end, body):
        m = bytes([end, 0]) + be16(len(body)) + bytes(4) + body
        if len(m) > 64: return self.log("WRONG question with a long answer")
        self.put(103, struct.pack("<BBH", 0x83, 0, len(m)) + m)
    def read(self, r):
        v = self.regs.get(r, 0)
        if 0x2100 <= r < 0x2100 + 4 * 188: return self.eeprom[(r - 0x2100) // 4]
        return {0x4020: 0x001401FF, 0x7044: 2, 0x9C20: 1, 0x2000: 0xA55A, 0x9860: v & ~3, 0x9920: v & ~0x10000}.get(r, v)
    def command(self, m):
        end, _, length = struct.unpack(">BBH", m[:4])
        body = m[8:]
        if length != len(body) or len(m) > 512: return self.log("WRONG length of a message")
        if end == 0:
            id = num(body[:2])
            if id == 2:
                service, pipes = num(body[2:4]), (body[6], body[7])
                if pipes != ((3, 4) if service == 0x100 else (2, 1)): self.log(f"WRONG pipes {pipes} for service {service:x}")
                self.ends[service] = len(self.ends) + 1
                self.tell(0, be16(3, service) + bytes([0, self.ends[service]]) + be16(1500, 0))
            elif id == 5: self.tell(0, h("00060100"))
            elif id != 4: self.log(f"WRONG message {id}")
            return
        if end != self.ends.get(0x100): return self.log(f"WRONG end {end}")
        id, b = num(body[:2]), body[4:]
        words = struct.unpack(">%dI" % (len(b) // 4), b[:len(b) // 4 * 4])
        answer = b""
        if id == 3: answer = be16(1, 4)
        elif id == 20: answer = be32(*[self.read(w) for w in words])
        elif id == 21:
            for r, v in zip(words[::2], words[1::2]): self.regs[r] = v
        elif id == 32:
            for r, on, off in zip(words[::3], words[1::3], words[2::3]): self.regs[r] = self.read(r) & ~off & 0xFFFFFFFF | on
        elif id in (12, 13): self.listens = id == 12
        elif id == 16:
            if len(b) != 22: self.log("WRONG length of a node")
            self.nodes[b[12]] = b[:6]
        elif id == 17: self.nodes.pop(b[0], None)
        elif id == 23 and (len(b) != 72 or b[0] not in self.nodes): self.log("WRONG rates")
        elif id not in (4, 5, 6, 11, 14, 15, 19, 23, 24): self.log(f"WRONG command {id}")
        self.tell(end, body[:4] + answer)
    def frames(self, b):
        """From the pipe of the frames: each with its tag."""
        while b:
            length, tag = struct.unpack("<HH", b[:4])
            m, b = b[4:4 + length], b[4 + (length + 3) // 4 * 4:]
            if tag != 0x697E or len(m) != length or num(m[2:4]) != length - 8: return self.log("WRONG frame in the pipe")
            data = m[0] == self.ends.get(0x107)
            if not data and m[0] != self.ends.get(0x104): return self.log("WRONG end for a frame")
            m = m[8:]
            node, vif, cookie, f = (m[1], m[2], m[10], m[12:]) if data else (m[0], m[1], m[6], m[8:])
            if f[0] & 0x8C == 0x88: f = f[:26] + f[28:]
            if vif or node not in self.nodes or f[4:10] == self.nodes.get(1) and node != 1: self.log(f"WRONG node {node}")
            self.tell(self.ends[0x100], be16(0x1007, 0) + bytes([1, cookie, 0, 0]))
            self.air.up(f, self.channel())

    # USB.
    def put(self, kind, body, id=0):
        with self.lock:
            try:
                if self.sock: self.sock.sendall(struct.pack("<IIQ" if kind else "<III", kind, len(body), id) + body)
            except OSError: self.sock = None
    ENDS = ((1, 2, 512, 0), (0x82, 2, 512, 0), (0x83, 3, 64, 1), (4, 3, 64, 1))
    def descriptor(self, kind, index):
        if kind == 1: return struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x200, 0xFF, 0xFF, 0xFF, 64, *self.ids, 0x0108, 1, 2, 3, 1)
        if kind == 2:
            out = bytes([9, 4, 0, 0, 4, 255, 0, 0, 0]) + b"".join(struct.pack("<BBBBHB", 7, 5, a, t, s, e) for a, t, s, e in self.ENDS)
            return struct.pack("<BBHBBBBB", 9, 2, 9 + len(out), 1, 1, 0, 0x80, 250) + out
        text = {0: "\u0409", 1: "ATHEROS", 2: "USB2.0 WLAN", 3: "12345"}.get(index) if kind == 3 else None
        return struct.pack("<BB", 2 + 2 * len(text), 3) + text.encode("utf-16-le") if text else None
    def control(self, id, body):
        ep, req, typ, _, value, index, length = struct.unpack("<BBBBHHH", body[:10])
        data, answer = body[10:], b""
        if typ & 0x80: answer = self.descriptor(value >> 8, value & 0xFF) if req == 6 else None
        elif typ == 0x40 and req == 0x30:
            if value << 8 != 0x501000 + len(self.loaded): self.log("WRONG address of the program")
            self.loaded += data
        elif typ == 0x40 and req == 0x31:
            self.runs = value == 0x9030 and self.loaded == self.program
            self.log(f"program {'starts' if self.runs else 'WRONG'}, {len(self.loaded)} bytes")
            if self.runs: self.tell(0, be16(1, 33, 1536) + b"\x09\0")
        else: answer = None
        status, answer = (4, b"") if answer is None else (0, answer[:length])
        done = len(answer) if typ & 0x80 else len(data)
        self.put(100, struct.pack("<BBBBHHH", ep, req, typ, status, value, index, done) + answer, id)
    def plug(self):
        self.fresh()
        pad = lambda b: bytes(b) + bytes(32 - len(b))
        self.put(4, struct.pack("<I", 1) + pad([0]) + pad([255]) + pad([0]) + pad([0]))
        types, every, mps = [255] * 32, [0] * 32, [0] * 32
        types[0] = types[16] = 0
        for a, t, s, e in self.ENDS:
            i = (a & 15) + (a >> 3 & 16)
            types[i], every[i], mps[i] = t, e, s
        self.put(5, bytes(types + every) + bytes(32) + struct.pack("<32H", *mps))
        self.put(1, struct.pack("<BBBBHH", 2, 255, 255, 255, *self.ids))
    def run(self):
        while True:
            self.sock, _ = self.server.accept()
            with self.lock:
                self.put(0, b"arcane tests".ljust(64, b"\0") + struct.pack("<I", 0x70))
                self.plug()
            try:
                self.take(struct.unpack("<III", self.take(12))[1])
                while True:
                    kind, length, id = struct.unpack("<IIQ", self.take(16))
                    body = self.take(length)
                    with self.lock: self.one(kind, id, body)
            except (EOFError, OSError, AttributeError): self.sock = None
    def one(self, kind, id, body):
        if kind == 6: self.put(8, bytes([0, body[0]]), id)
        elif kind == 9: self.put(11, bytes([0, body[0], body[1]]), id)
        elif kind in (15, 16): self.put(17, bytes([0, body[0]]), id)
        elif kind == 100: self.control(id, body)
        elif kind == 101:
            ep, _, length, _, high = struct.unpack("<BBHIH", body[:10])
            if ep & 0x80:
                self.asked.append((id, length | high << 16, body[:10]))
                self.give()
            else:
                self.put(101, body[:10], id)
                # An empty transfer ends one of full packets.
                if self.runs and body[10:]: self.frames(body[10:])
        elif kind == 21:
            self.asked = [a for a in self.asked if a[0] != id]
            self.put(101, struct.pack("<BBHIH", 0x82, 1, 0, 0, 0), id)
        elif kind == 103:
            self.put(103, body[:4], id)
            if body[4:] == b"\xff" * 4:
                self.log("starts again, as asked")
                self.put(2, b"")
                threading.Timer(0.5, self.plug).start()
            elif self.runs: self.command(body[4:])
    def take(self, n):
        out = b""
        while len(out) < n:
            more = self.sock.recv(n - len(out))
            if not more: raise EOFError
            out += more
        return out
    def say(self, what):
        what, _, n = what.partition(":")
        if what == "ids":
            self.ids = struct.unpack(">HH", h(n))
            return
        ap = self.air.aps[int(n) - 1] if n else self.air.with_us()
        if what == "attack": threading.Thread(target=self.air.attack, daemon=True).start()
        elif what == "gone": self.put(2, b"")
        elif what == "back": self.plug()
        elif what == "mute": ap.mute, ap.sta = True, None
        elif what == "loud": ap.mute = False
        elif what == "faint": ap.signal = -88
        elif what == "deauth" and ap:
            ap.tell(ap.sealed_manage(0xC0, le16(3)))
            ap.sta = None
        self.log(f"told: {what} {n}")

def main():
    if sys.argv[1] == "check": check(); sys.exit()
    folder = sys.argv[1]
    os.makedirs(folder, exist_ok=True)
    open(f"{folder}/say", "w").close()
    if sys.argv[2] in rtwifi.CHIPS: adapter = rtwifi.make(Adapter, GUEST, sys.argv[2], folder)
    elif sys.argv[2] in mtwifi.CHIPS: adapter = mtwifi.make(Adapter, GUEST, sys.argv[2], folder)
    else: adapter = Adapter(folder, sys.argv[2])
    with open(f"{folder}/say") as f:
        while True:
            line = f.readline()
            if line.startswith("wifi="): adapter.say(line[5:].strip())
            elif not line: time.sleep(0.02)

if __name__ == "__main__": main()
