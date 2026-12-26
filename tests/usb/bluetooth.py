"""A Bluetooth adapter and the devices around it, for tests/usb/devices.py:
written from the Core specification (6.0), the HID profile (1.1.1) and HID
over GATT (1.0), and not from jinxed's own code: two readings of the same
text have to agree. Slow and plain: P-256 and AES as the standards say them.

The adapter speaks HCI; the devices (PEERS) are pairing and typing for real,
except for the radio and what the adapter's own hardware does with the keys
(encryption, classic pairing's digits), which is played.

What it is told (devices.py's "dongle=..." lines), words split by commas:
  show,NAME...     only these devices are near now
  code,FILE        whoever is asked for six digits reads them there: "type
                   123456 on", the last ones
  type,NAME,TEXT   a keyboard types TEXT and Enter ("_": a space)
  move,NAME,X,Y,B  a mouse moves, with buttons B
  lose,NAME        its link is lost; it is still near
  call,NAME        it calls the PC (classic)
  key,NAME         the adapter gives a key for it that nobody asked for
  junk             packets nobody should send, on every link
  buffers,LEN,N    what it says of its room for data, before it starts
  slow,N           its radio carries N bytes a second (0: any)
  voice,NAME,FILE  the voice a headset was sent, as a WAV
  press,NAME,KEY   a button of headphones (AVRCP's number, in hex)
  volume,NAME,N    their volume is turned to N of 127
  pause,NAME       they stop the sound
  wav,NAME,FILE    what they heard since the last time, written to FILE
"""
import hashlib, os, re, struct, threading, time
import headphones

# ---- AES-128 (FIPS 197), CMAC (RFC 4493), P-256 (FIPS 186), the toolbox.

def _box():
    p, q, s = 1, 1, [0] * 256
    while True:
        p ^= (p << 1 & 0xFF) ^ (0x1B if p & 0x80 else 0)
        for k in (1, 2, 4): q ^= q << k & 0xFF
        if q & 0x80: q ^= 9
        r = lambda n: (q << n | q >> 8 - n) & 0xFF
        s[p] = q ^ r(1) ^ r(2) ^ r(3) ^ r(4) ^ 0x63
        if p == 1: break
    s[0] = 0x63
    return s
BOX = _box()
_x2 = lambda b: (b << 1 ^ (0x11B if b & 0x80 else 0)) & 0xFF

def aes(key, block):
    w, rcon = [list(key[i:i + 4]) for i in range(0, 16, 4)], 1
    for i in range(4, 44):
        t = w[i - 1]
        if i % 4 == 0:
            t = [BOX[t[1]] ^ rcon, BOX[t[2]], BOX[t[3]], BOX[t[0]]]
            rcon = _x2(rcon)
        w.append([a ^ b for a, b in zip(w[i - 4], t)])
    rk = [sum(w[i:i + 4], []) for i in range(0, 44, 4)]
    s = [a ^ b for a, b in zip(block, rk[0])]
    for n in range(1, 11):
        s = [BOX[s[(i + 4 * (i % 4)) % 16]] for i in range(16)]
        if n < 10:
            out = []
            for c in range(0, 16, 4):
                a = s[c:c + 4]
                all_ = a[0] ^ a[1] ^ a[2] ^ a[3]
                out += [a[i] ^ all_ ^ _x2(a[i] ^ a[(i + 1) % 4]) for i in range(4)]
            s = out
        s = [a ^ b for a, b in zip(s, rk[n])]
    return bytes(s)

def cmac(key, m):
    def double(b):
        n = int.from_bytes(b, "big") << 1
        return ((n & (1 << 128) - 1) ^ (0x87 if n >> 128 else 0)).to_bytes(16, "big")
    k = double(aes(key, bytes(16)))
    whole = m and len(m) % 16 == 0
    if not whole: k, m = double(k), m + b"\x80" + bytes(-len(m) - 1 & 15)
    x = bytes(16)
    for i in range(0, len(m), 16):
        b = m[i:i + 16]
        if i + 16 == len(m): b = bytes(p ^ q for p, q in zip(b, k))
        x = aes(key, bytes(p ^ q for p, q in zip(x, b)))
    return x

P = 2**256 - 2**224 + 2**192 + 2**96 - 1
B = 0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b
G = (0x6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296, 0x4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5)

def add(p, q):
    if p is None: return q
    if q is None: return p
    if p[0] == q[0]:
        if (p[1] + q[1]) % P == 0: return None
        m = (3 * p[0] * p[0] - 3) * pow(2 * p[1], -1, P)
    else: m = (q[1] - p[1]) * pow(q[0] - p[0], -1, P)
    x = (m * m - p[0] - q[0]) % P
    return x, (m * (p[0] - x) - p[1]) % P

def times(k, p):
    out = None
    while k:
        if k & 1: out = add(out, p)
        p, k = add(p, p), k >> 1
    return out

b32 = lambda n: n.to_bytes(32, "big")
def f4(u, v, x, z): return cmac(x, u + v + bytes([z]))
def f5(w, n1, n2, a1, a2):
    t = cmac(bytes.fromhex("6C888391AAF5A53860370BDB5A6083BE"), w)
    part = lambda i: cmac(t, bytes([i]) + b"btle" + n1 + n2 + a1 + a2 + b"\x01\x00")
    return part(0), part(1)
def f6(w, n1, n2, r, io, a1, a2): return cmac(w, n1 + n2 + r + io + a1 + a2)

# The samples of the Core specification (volume 3, part H, appendix D).
_h = bytes.fromhex
assert cmac(_h("2b7e151628aed2a6abf7158809cf4f3c"), _h("6bc1bee22e409f96e93d7e117393172a")) == _h("070a16b46b4d4144f79bdd9dd04a287c")
assert f5(_h("ec0234a357c8ad05341010a60a397d9b99796b13b4f866f1868d34f373bfa698"), _h("d5cb8454d177733effffb2ec712baeab"),
          _h("a6e8e7cc25a75f6e216583f7ff3dc4cf"), _h("0056123737bfce"), _h("00a713702dcfc1"))[1] == _h("6986791169d7cd23980522b594750a38")
# The key everybody knows, for looking at packets.
DEBUG = 0x3f49f6d4a3c55f3874c9b3e3d2103f504aff607beb40b7995899b8a6cd3c1abd
assert b32(times(DEBUG, G)[0]).hex().startswith("20b003d2f297be2c5e2c83a7e9f9a5b9")

# ---- The devices.

KEYS_MAP = _h("05010906a1018501" "050719e029e71500250175019508 8102" "75089501 8101" "0508190129059505 7501 9102 9501 7503 9101"
              "0507190029651500256575089506 8100 c0")
MOUSE_MAP = _h("05010902a10185020901a100" "05091901290315002501 75019503 8102 9501 7505 8101" "05010930093115812 57f75089502 8106 c0c0".replace(" ", ""))

class Peer:
    def __init__(self, name, addr, le, io=3, kind=0, map=KEYS_MAP, **odd):
        self.name, self.le, self.io, self.map, self.odd = name, le, io, map, odd
        self.addr = _h(addr)[::-1]           # As sent: the low byte first.
        self.kind = kind                     # Of an LE address: 1 is random.
        self.key = None                      # What it knows of the PC.
        self.irk = hashlib.sha256(name.encode()).digest()[:16]

    def appears(self):
        """Its address now: one that changes, once it is paired."""
        if not self.le or not self.key or self.odd.get("plain"): return self.kind, self.addr
        r = bytes([0x40 | os.urandom(1)[0] & 0x3F]) + os.urandom(2)
        return 1, aes(self.irk, bytes(13) + r)[13:][::-1] + r[::-1]

PEERS = {p.name.lower(): p for p in (
    Peer("Keys", "C1A0B0C0D001", True, io=2, kind=1),
    Peer("Mouse", "0C1122334401", False, map=MOUSE_MAP, look=0x002580),
    # Those nobody should be paired with: the debug key, one's own key sent
    # back, a short key, no digits, a short key made by the radio (KNOB), an
    # old PIN.
    Peer("Debug", "C1A0B0C0D002", True, io=2, kind=1, debug=True),
    Peer("Echo", "C1A0B0C0D003", True, io=2, kind=1, echo=True),
    Peer("Short", "C1A0B0C0D004", True, io=2, kind=1, size=7),
    Peer("Plain", "C1A0B0C0D005", True, io=3, kind=1, plain=True),
    Peer("Knob", "0C1122334402", False, look=0x002540, radio=7),
    Peer("Pin", "0C1122334403", False, look=0x002540, pin=True),
    # Headphones: all they should have; from before absolute volume and delay
    # reports, at 44.1 kHz only; and some that nobody can play to.
    Peer("Phones", "0C1122334410", False, look=0x240418, sound=dict(volume=64)),
    Peer("Old", "0C1122334411", False, look=0x240404, sound=dict(rate=44100)),
    Peer("Caps", "0C1122334412", False, look=0x240418, sound=dict(odd="caps")),
    Peer("Mute", "0C1122334413", False, look=0x240418, sound=dict(odd="mute")),
    # Headsets with a microphone: one of today, one of long ago.
    Peer("Talker", "0C1122334414", False, look=0x240404, sound=dict(volume=64, hfp=dict(wide=True, refuse=1))),
    Peer("Elder", "0C1122334415", False, look=0x240404, sound=dict(hfp=dict())),
    # It has the mouse's address, and not its key.
    Peer("Thief", "0C1122334401", False, look=0x002580, map=MOUSE_MAP),
)}

class Link:
    def __init__(self, radio, handle, peer, addr):
        self.radio, self.handle, self.peer, self.addr = radio, handle, peer, addr
        self.safe, self.part, self.on, self.notes = False, b"", False, False
        self.channels, self.next = {}, 0x40  # Classic: ours -> [psm, theirs, done].
        self.asked = set()                   # Channels it asked for.
        self.owed, self.count = 0, threading.Lock()  # Packets sent and not said yet.
        self.phones = headphones.Headphones(self, **peer.odd["sound"]) if "sound" in peer.odd else None

    def send(self, cid, data):
        """A packet, cut as a radio cuts it."""
        whole, first = struct.pack("<HH", len(data), cid) + data, 2
        for i in range(0, len(whole), 27):
            self.radio.data(struct.pack("<HH", self.handle | first << 12, len(whole[i:i + 27])) + whole[i:i + 27])
            first = 1

    def receive(self, first, data):
        self.part = self.part + data if first == 1 else data
        if len(self.part) < 4: return
        n, cid = struct.unpack("<HH", self.part[:4])
        if len(self.part) < 4 + n: return
        packet, self.part = self.part[4:4 + n], b""
        if self.peer.le: {4: self.att, 5: lambda p: None, 6: self.smp}.get(cid, self.strange)(packet)
        elif cid == 1: self.signals(packet)
        elif cid in self.channels: self.channel(cid, packet)
        else: self.strange(packet)

    def strange(self, packet): self.radio.log(f"{self.peer.name}: not expected: {packet.hex()}")

    # Pairing over LE, as the one who answers; secure connections only.
    def smp(self, p):
        peer, odd, say = self.peer, self.peer.odd, lambda *b: self.send(6, b"".join(b))
        op, p = p[0], p[1:]
        if op == 1:
            self.asked = p
            self.answer = bytes([peer.io, 0, 0x0D, odd.get("size", 16), 0, 2])
            if not p[2] & 8 or p[3] != 16: self.radio.log(f"{peer.name}: a request that is not safe: {p.hex()}")
            say(b"\x02", self.answer)
        elif op == 12:
            self.theirs = int.from_bytes(p[:32], "little"), int.from_bytes(p[32:], "little")
            x, y = self.theirs
            assert (y * y - x * x * x + 3 * x - B) % P == 0
            own = DEBUG if odd.get("debug") else int.from_bytes(os.urandom(32), "big") >> 1 | 1
            self.ours = self.theirs if odd.get("echo") else times(own, G)
            say(b"\x0c", self.ours[0].to_bytes(32, "little"), self.ours[1].to_bytes(32, "little"))
            self.secret = b32(times(own, self.theirs)[0])
            self.round, self.held, self.digits = 0, None, None
            self.code = bytes(16)
            if peer.io == 2: self.radio.wants = self
            else: self.confirm()
        elif op == 3:
            self.held = p
            if self.digits is not None: self.confirm()
        elif op == 4:
            na, z = p[::-1], self.bit() if peer.io == 2 else 0
            if peer.io == 2 and f4(b32(self.theirs[0]), b32(self.ours[0]), na, z) != self.held[::-1]:
                self.radio.log(f"{peer.name}: a wrong confirm")
                say(b"\x05\x04")
                return
            say(b"\x04", self.nonce[::-1])
            self.na, self.held = na, None
            if peer.io == 2: self.round += 1
        elif op == 13:
            a = bytes([0]) + self.radio.addr[::-1]
            b = bytes([self.addr[0]]) + self.addr[1][::-1]
            mac, ltk = f5(self.secret, self.na, self.nonce, a, b)
            io = lambda f: f[:3][::-1]
            if f6(mac, self.na, self.nonce, self.code, io(self.asked), a, b) != p[::-1]:
                self.radio.log(f"{peer.name}: a wrong check")
                say(b"\x05\x0b")
                return
            self.ltk = ltk
            say(b"\x0d", f6(mac, self.nonce, self.na, self.code, io(self.answer), b, a)[::-1])
        elif op == 5: self.radio.log(f"{peer.name}: told that pairing failed: {p[0]}")
        else: self.strange(bytes([op]) + p)

    def bit(self): return 0x80 | self.digits >> self.round & 1

    def confirm(self):
        """The next round, or the only one with no digits."""
        self.nonce = os.urandom(16)
        self.send(6, b"\x03" + f4(b32(self.ours[0]), b32(self.theirs[0]), self.nonce, self.bit() if self.peer.io == 2 else 0)[::-1])

    def typed(self, digits):
        self.digits, self.code = digits, digits.to_bytes(16, "big")
        if self.held: self.confirm()

    def encrypted(self, key):
        """The PC starts to encrypt with `key`: is it the one we have?"""
        fresh = getattr(self, "ltk", None)
        if key not in (fresh, self.peer.key) or key is None: return False
        self.safe = True
        if fresh:
            self.peer.key, self.ltk = fresh, None
            self.send(6, b"\x08" + self.peer.irk[::-1])
            self.send(6, b"\x09" + bytes([self.peer.kind]) + self.peer.addr)
        return True

    # HID over GATT: handle -> (type, value, needs encryption).
    def table(self):
        u = lambda n: struct.pack("<H", n)
        c = lambda props, handle, uuid: (0x2803, bytes([props]) + u(handle) + u(uuid), False)
        return {1: (0x2800, u(0x1800), False), 2: c(2, 3, 0x2A00), 3: (0x2A00, self.peer.name.encode(), False),
            10: (0x2800, u(0x1812), False), 11: c(2, 12, 0x2A4A), 12: (0x2A4A, b"\x11\x01\x00\x02", True),
            13: c(2, 14, 0x2A4B), 14: (0x2A4B, self.peer.map, True),
            15: c(0x12, 16, 0x2A4D), 16: (0x2A4D, bytes(8), True), 17: (0x2902, b"\0\0", True), 18: (0x2908, b"\1\1", True),
            19: c(0x0E, 20, 0x2A4D), 20: (0x2A4D, b"\0", True), 21: (0x2908, b"\1\2", True),
            22: c(4, 23, 0x2A4C), 23: (0x2A4C, b"", True),
            30: (0x2800, u(0x180F), False), 31: c(0x12, 32, 0x2A19), 32: (0x2A19, bytes([87]), True), 33: (0x2902, b"\0\0", True)}

    def att(self, p):
        op, t = p[0], self.table()
        say = lambda *b: self.send(4, b"".join(b))
        def no(handle, why): say(struct.pack("<BBHB", 1, op, handle, why))
        ends = {1: 3, 10: 23, 30: 33}
        if op == 2: say(b"\x03", struct.pack("<H", 23))
        elif op == 6:
            a, z, of = struct.unpack("<HHH", p[1:7])
            found = [h for h, v in t.items() if a <= h <= z and v[0] == of and v[1] == p[7:]]
            if found: say(b"\x07", b"".join(struct.pack("<HH", h, ends[h]) for h in found))
            else: no(a, 0x0A)
        elif op in (0x10, 0x08, 0x04):
            a, z = struct.unpack("<HH", p[1:5])
            of = struct.unpack("<H", p[5:7])[0] if op != 4 else None
            found = [(h, v) for h, v in sorted(t.items()) if a <= h <= z and of in (None, v[0])]
            if not found: return no(a, 0x0A)
            if op == 4: return say(b"\x05\x01", b"".join(struct.pack("<HH", h, v[0]) for h, v in found[:5]))
            if found[0][1][2] and not self.safe: return no(found[0][0], 0x0F)
            each = lambda h, v: struct.pack("<H", h) + (struct.pack("<H", ends[h]) if op == 0x10 else b"") + v[1][:19]
            all_ = [each(h, v) for h, v in found]
            same = [e for e in all_ if len(e) == len(all_[0])][:21 // len(all_[0])]
            say(bytes([op + 1, len(same[0])]), b"".join(same))
        elif op in (0x0A, 0x0C):
            h = struct.unpack("<H", p[1:3])[0]
            at = struct.unpack("<H", p[3:5])[0] if op == 0x0C else 0
            if h not in t: no(h, 1)
            elif t[h][2] and not self.safe: no(h, 0x0F)
            elif at > len(t[h][1]): no(h, 7)
            else: say(bytes([op + 1]), t[h][1][at:at + 22])
        elif op in (0x12, 0x52):
            h = struct.unpack("<H", p[1:3])[0]
            if h == 17: self.on = p[3] & 1 == 1
            if h == 20: self.radio.log(f"{self.peer.name}: lights {p[3:].hex()}")
            if op == 0x12: say(b"\x13") if h in t and self.safe else no(h, 0x0F)
        elif op == 0x1E: pass
        else: no(0, 6)

    # Classic: L2CAP's signals, SDP and HID.
    def signal(self, code, id, *b):
        data = b"".join(b)
        self.send(1, struct.pack("<BBH", code, id, len(data)) + data)

    def signals(self, p):
        while len(p) >= 4:
            code, id, n = struct.unpack("<BBH", p[:4])
            d, p = p[4:4 + n], p[4 + n:]
            if code == 2:
                psm, theirs = struct.unpack("<HH", d)
                if not self.safe and psm != 1: self.radio.log(f"{self.peer.name}: a channel before the link is safe")
                ours, self.next = self.next, self.next + 1
                self.channels[ours] = [psm, theirs, 0]
                self.signal(3, id, struct.pack("<HHHH", ours, theirs, 0, 0))
                self.signal(4, 0x70 + ours - 0x40, struct.pack("<HHBBH", theirs, 0, 1, 2, 672 if self.phones else 128))
            elif code == 3:
                theirs, ours, result, _ = struct.unpack("<HHHH", d)
                if result == 0:
                    self.channels[ours][1] = theirs
                    self.signal(4, 0x70 + ours - 0x40, struct.pack("<HH", theirs, 0))
                elif result > 1: self.radio.log(f"{self.peer.name}: a channel refused: {result}")
            elif code == 4:
                ours, flags = struct.unpack("<HH", d[:4])
                self.signal(5, id, struct.pack("<HHH", self.channels[ours][1], 0, 0))
                self.done(ours)
            elif code == 5: self.done(struct.unpack("<H", d[:2])[0])
            elif code == 6:
                ours, theirs = struct.unpack("<HH", d)
                if self.phones: self.phones.closed(ours)
                self.channels.pop(ours, None)
                self.signal(7, id, d)
            elif code == 10: self.signal(11, id, d[:2], b"\1\0")
            elif code == 8: self.signal(9, id, d)
            elif code == 1: self.radio.log(f"{self.peer.name}: a signal refused: {d.hex()}")

    def open(self, psm):
        ours, self.next = self.next, self.next + 1
        self.channels[ours] = [psm, 0, 0]
        self.asked.add(ours)
        self.signal(2, 0x50 + ours - 0x40, struct.pack("<HH", psm, ours))

    def done(self, ours):
        c = self.channels[ours]
        c[2] += 1
        if c[2] == 2 and self.phones: self.phones.open(c[0], ours) if c[0] != 1 or ours in self.asked else None
        if c[2] == 2 and getattr(self, "calls", False) and c[0] == 0x11: self.open(0x13)
        self.on = any(c[0] == 0x13 and c[2] == 2 for c in self.channels.values())

    def channel(self, cid, p):
        psm, theirs, _ = self.channels[cid]
        if self.phones and (psm != 1 or cid in self.asked): return self.phones.receive(cid, p)
        if psm == 1 and p[0] == 6:
            tid, n = struct.unpack(">HH", p[1:5])
            assert n == len(p) - 5
            seq = lambda b: bytes([0x35, len(b)]) + b
            if self.phones and b"\x19\x11\x1e" in p:
                h = self.phones.headset
                record = seq(b"\x09\x00\x04" + seq(seq(b"\x19\x01\x00") + seq(b"\x19\x00\x03\x08\x07"))) if h else b""
            elif self.phones: record = seq(b"\x09\x00\x04" + seq(seq(b"\x19\x01\x00\x09\x00\x19") + seq(b"\x19\x00\x19\x09\x01\x03")))
            else: record = seq(b"\x09\x00\x01" + seq(b"\x19\x11\x24") + b"\x09\x02\x06" + seq(seq(b"\x08\x22\x25" + bytes([len(self.peer.map)]) + self.peer.map)))
            whole, at = seq(record), p[-1] if p[-2] == 1 else 0
            piece = whole[at:at + 40]
            more = bytes([1, at + 40]) if at + 40 < len(whole) else b"\0"
            body = struct.pack(">H", len(piece)) + piece + more
            self.send(theirs, struct.pack(">BHH", 7, tid, len(body)) + body)
        elif psm == 0x13 and p[0] == 0xA2: self.radio.log(f"{self.peer.name}: lights {p[1:].hex()}")
        elif psm != 0x11: self.strange(p)

    def report(self, id, data):
        if not self.on: return self.radio.log(f"{self.peer.name}: nobody listens")
        if self.peer.le: self.send(4, struct.pack("<BH", 0x1B, 16) + data)
        else: self.send(next(c[1] for c in self.channels.values() if c[0] == 0x13), bytes([0xA1, id]) + data)

# ---- The adapter.

USAGES = {" ": 0x2C, ".": 0x37, "/": 0x38, "\n": 0x28, "0": 0x27, "-": 0x2D, "_": 0x2C}

class Radio:
    addr = _h("0A0B0C0D0E0F")[::-1]

    def __init__(self, event, data, log):
        self.raw, self.data, self.log = event, data, log
        self.near = []
        self.room, self.slow, self.heard = (60, 4), 0, {}
        self.reset()

    def reset(self):
        self.links, self.handle, self.wants, self.calling, self.scan, self.waiting = {}, 0x40, None, None, False, None
        self.inquiry = 0
        self.sco = 0x100

    def voice(self):
        """The headset that talks."""
        return next((l.phones.headset for l in list(self.links.values()) if l.phones and l.phones.headset and l.phones.headset.link), None)

    def event(self, code, *b):
        data = b"".join(b)
        self.raw(bytes([code, len(data)]) + data)

    def link(self, peer): return next((l for l in self.links.values() if l.peer is peer), None)

    def answer(self, op, *b): self.event(0x0E, b"\x01", struct.pack("<H", op), *b)
    def begun(self, op, status=0): self.event(0x0F, bytes([status, 1]), struct.pack("<H", op))

    def command(self, b):
        op, p = struct.unpack("<H", b[:2])[0], b[3:]
        assert b[2] == len(p)
        simple = {0x1001: _h("0c0000 0c 5d00 0000".replace(" ", "")), 0x1009: self.addr, 0x1003: _h("ffffffffdfffffff"),
                  0x1005: struct.pack("<HBHH", self.room[0], 0, self.room[1], 0), 0x2002: struct.pack("<HB", 27, 3)}
        by = lambda: next((l for l in self.links.values() if l.peer.addr == p[:6] and not l.peer.le), None)
        if op == 0x0C03:
            self.reset()
            self.answer(op, b"\0")
        elif op in simple: self.answer(op, b"\0", simple[op])
        elif op == 0x0401:
            self.begun(op)
            self.log(f"searched for, with {len(self.near)} near")
            for n in [n for n in self.near if not n.le]:
                eir = bytes([1 + len(n.name), 9]) + n.name.encode()
                self.event(0x2F, b"\1", n.addr, b"\1\0", n.odd["look"].to_bytes(3, "little"), b"\0\0", b"\xc4", eir.ljust(240, b"\0"))
            self.inquiry = 4
        elif op == 0x0402:
            self.inquiry = 0
            self.answer(op, b"\0")
        elif op == 0x0405:
            self.begun(op)
            n = next((n for n in self.near if not n.le and n.addr == p[:6]), None)
            if n: self.linked(n)
            else: self.event(0x03, b"\x04\0\0", p[:6], b"\1\0")
        elif op == 0x0408:
            self.answer(op, b"\x0b", p[:6])
        elif op == 0x0409:
            self.begun(op)
            self.linked(self.waiting).calls = True
        elif op == 0x040A:
            self.begun(op)
            self.log(f"a call refused: {p[6]}")
        elif op == 0x0406 and self.voice() and self.voice().link[0] == struct.unpack("<H", p[:2])[0]:
            self.begun(op)
            self.log("voice ended")
            handle, self.voice().link = self.voice().link[0], None
            self.event(0x05, b"\0", struct.pack("<HB", handle, 0x16))
        elif op == 0x0406:
            handle, why = struct.unpack("<HB", p)
            self.begun(op)
            if handle in self.links:
                self.log(f"{self.links[handle].peer.name}: ended by the PC: {why}")
                self.lose(self.links[handle], 0x16)
        elif op == 0x0428:
            handle, tx, rx, delay, voice, again, kinds = struct.unpack("<HIIHHBH", p)
            l = self.links.get(handle)
            h = l and l.phones and l.phones.headset
            wide = voice & 3 == 3
            self.log(f"a link for {'mSBC' if wide else 'CVSD'}: {delay:04x} {voice:04x} {again:02x} {kinds:04x}")
            self.begun(op, 0 if h and tx == rx == 8000 else 0x12)
            if h and h.call(wide):
                self.sco += 1
                h.link = (self.sco, wide)
                self.event(0x2C, b"\0", struct.pack("<H", self.sco), l.peer.addr, b"\2", b"\0\0", struct.pack("<HH", 60, 60), b"\2" if not wide else b"\3")
            elif h: self.event(0x2C, b"\x1a", b"\0\0", l.peer.addr, b"\2", bytes(7))
        elif op == 0x0411:
            self.begun(op)
            l = self.links[struct.unpack("<H", p)[0]]
            self.event(0x17, l.peer.addr)
        elif op == 0x040B:
            self.answer(op, b"\0", p[:6])
            good = p[6:] == by().peer.key
            if good: by().proved = True
            self.event(0x06, b"\0" if good else b"\x05", struct.pack("<H", by().handle))
        elif op == 0x040C:
            self.answer(op, b"\0", p[:6])
            if by().peer.odd.get("pin"): self.event(0x16, p[:6])
            else: self.event(0x31, p[:6])
        elif op == 0x040E:
            self.answer(op, b"\0", p[:6])
            self.event(0x06, b"\x18", struct.pack("<H", by().handle))
        elif op == 0x042B:
            self.answer(op, b"\0", p[:6])
            self.event(0x32, p[:6], bytes([by().peer.io, 0, 4]))
            self.event(0x33, p[:6], struct.pack("<I", 123456))
        elif op == 0x042C:
            self.answer(op, b"\0", p[:6])
            l = by()
            l.peer.key, l.proved = os.urandom(16), True
            self.event(0x36, b"\0", p[:6])
            self.event(0x18, p[:6], l.peer.key, b"\7")
            self.event(0x06, b"\0", struct.pack("<H", l.handle))
        elif op in (0x042D, 0x0434):
            self.answer(op, b"\0", p[:6])
            self.event(0x36, b"\x05", p[:6])
            self.event(0x06, b"\x05", struct.pack("<H", by().handle))
        elif op == 0x0413:
            self.begun(op)
            l = self.links[struct.unpack("<HB", p)[0]]
            l.safe = getattr(l, "proved", False)
            self.event(0x08, b"\0" if l.safe else b"\x06", struct.pack("<H", l.handle), b"\2" if l.safe else b"\0")
        elif op == 0x1408:
            l = self.links[struct.unpack("<H", p)[0]]
            self.answer(op, b"\0", p, bytes([l.peer.odd.get("radio", 16)]))
            if getattr(l, "calls", False):
                l.open(0x19 if l.phones else 0x11)
                # What is this PC? And buttons, which some open first.
                if l.phones:
                    l.open(1)
                    l.open(0x17)
        elif op == 0x200C:
            self.scan = p[0] == 1
            self.answer(op, b"\0")
            self.advertise()
        elif op == 0x200D:
            self.begun(op)
            self.calling = (p[5], p[6:12])
            self.advertise()
        elif op == 0x200E:
            self.answer(op, b"\0")
            self.event(0x3E, b"\1\2", bytes(17))
            self.calling = None
        elif op == 0x2013: self.begun(op)
        elif op == 0x2019:
            handle = struct.unpack("<H", p[:2])[0]
            self.begun(op)
            l = self.links[handle]
            good = p[2:12] == bytes(10) and l.encrypted(p[12:][::-1])
            self.event(0x08, b"\0" if good else b"\x06", p[:2], b"\1" if good else b"\0")
        elif op >> 10 in (2, 3, 8): self.answer(op, b"\0")
        else:
            self.log(f"an unknown command {op:04x}")
            self.answer(op, b"\1")

    def tick(self):
        """Twice a second."""
        if self.inquiry:
            self.inquiry -= 1
            if not self.inquiry: self.event(0x01, b"\0")
        self.advertise()

    def advertise(self):
        """Every LE device near says that it is there, once more."""
        for n in [n for n in self.near if n.le and not self.link(n)]:
            if self.calling and getattr(n, "last", n.appears()) == self.calling:
                self.linked(n, self.calling)
                self.calling = None
            elif self.scan and not self.calling:
                n.last = n.appears()
                ad = _h("020106" "0303 1218 0319 c103".replace(" ", "")) + bytes([1 + len(n.name), 9]) + n.name.encode()
                self.event(0x3E, b"\2\1\0", bytes([n.last[0]]), n.last[1], bytes([len(ad)]), ad, b"\xc8")

    def linked(self, peer, addr=None):
        self.handle += 1
        l = self.links[self.handle] = Link(self, self.handle, peer, addr)
        # What they heard before is not lost with their link.
        if l.phones: l.phones.packets = self.heard.setdefault(peer.name, [])
        if peer.le: self.event(0x3E, b"\1\0", struct.pack("<HBB", self.handle, 0, addr[0]), addr[1], struct.pack("<HHHB", 12, 0, 200, 0))
        else: self.event(0x03, b"\0", struct.pack("<H", self.handle), peer.addr, b"\1\0")
        return l

    def lose(self, l, why):
        del self.links[l.handle]
        self.event(0x05, b"\0", struct.pack("<HB", l.handle, why))

    def acl(self, b):
        head, n = struct.unpack("<HH", b[:4])
        l = self.links.get(head & 0xFFF)
        if len(b) != 4 + n or n > (27 if l and l.peer.le else self.room[0]): self.log(f"a packet of data the adapter has no room for: {n}")
        if self.slow: time.sleep(n / self.slow)
        # Those sent before the event leaves are said with it.
        def sent():
            with l.count: k, l.owed = l.owed, 0
            return bytes([0x13, 5, 1]) + struct.pack("<HH", l.handle, k)
        if l:
            with l.count:
                l.owed += 1
                if l.owed > self.room[1]: self.log("more packets than it has room for")
                if l.owed == 1: self.raw(sent)
            l.receive(head >> 12 & 3, b[4:])

    def say(self, line):
        what, *more = line.split(",")
        if what == "show": self.near = [PEERS[n] for n in more]
        elif what == "code":
            codes = re.findall(rb"type (\d{6}) on", open(more[0], "rb").read())
            if self.wants and codes: self.wants.typed(int(codes[-1]))
            else: self.log("no digits to type")
        elif what in ("type", "move", "lose"):
            l = self.link(PEERS[more[0]])
            if not l: return self.log(f"{more[0]}: not connected")
            if what == "lose": self.lose(l, 8)
            elif what == "move": l.report(2, struct.pack("<Bbb", int(more[3]), int(more[1]), int(more[2])))
            else:
                for c in more[1] + "\n":
                    l.report(1, bytes([0, 0, USAGES.get(c) or (4 + ord(c) - ord("a") if c.isalpha() else 0x1E + ord(c) - ord("1"))] + [0] * 5))
                    l.report(1, bytes(8))
        elif what == "call":
            self.waiting = PEERS[more[0]]
            self.event(0x04, self.waiting.addr, self.waiting.odd["look"].to_bytes(3, "little"), b"\1")
        elif what == "buffers": self.room = int(more[0]), int(more[1])
        elif what == "slow": self.slow = int(more[0])
        elif what in ("press", "volume", "pause", "wav", "voice"):
            peer = PEERS[more[0]]
            l = self.link(peer)
            if what == "wav":
                headphones.write(self.heard.get(peer.name, []), more[1], lambda text: self.log(f"{peer.name}: {text}"))
                self.heard.get(peer.name, []).clear()
            elif what == "voice" and l: l.phones.headset.write(more[1], lambda text: self.log(f"{peer.name}: {text}"))
            elif not l: self.log(f"{more[0]}: not connected")
            elif what == "press": l.phones.press(int(more[1], 16))
            elif what == "volume": l.phones.turn(int(more[1]))
            else:
                l.phones.state = "open"
                l.phones.ask(9, bytes([4]))
        elif what == "junk":
            for l in list(self.links.values()):
                if l.phones: l.phones.junk()
                h = lambda first, n: struct.pack("<HH", l.handle | first << 12, n)
                for b in (h(2, 0), h(1, 27) + b"\xff" * 27, h(2, 2) + b"\xff\xff", h(2, 8) + b"\xff\xff\x04\0abcd", h(1, 27) + bytes(27),
                          h(2, 5) + b"\1\0\4\0\x1b", h(2, 5) + b"\1\0\1\0\2", h(2, 4) + b"\0\0\6\0", h(2, 8) + b"\4\0\1\0\4\1\xff\xff"): self.data(b)
                self.data(struct.pack("<HH", 0xFFF, 1) + b"x")
            for code in (0x03, 0x05, 0x06, 0x08, 0x13, 0x18, 0x22, 0x2F, 0x31, 0x33, 0x3B, 0x3E, 0xFF):
                self.event(code)
                self.event(code, b"\xff" * 3)
            for sub in range(1, 13): self.event(0x3E, bytes([sub]), b"\xff" * 40)
        elif what == "key": self.event(0x18, PEERS[more[0]].addr, bytes(16), b"\3")
