"""Headphones for tests/usb/bluetooth.py, written from the specifications
(AVDTP 1.3, A2DP 1.3 with SBC's appendix B, AVCTP 1.4, AVRCP 1.6), and not
from jinxed's code: they agree on a stream, or ask for one themselves, and
what they are sent is decoded and kept, to be written as a WAV.

A peer with odd["sound"] has them on its links. What it can be:
  rate=44100       only that rate; else both
  volume=N         an absolute volume, N of 127 at first
  odd="caps"       it lies about the length of all it can do
  odd="mute"       it never answers a signal
  hfp=dict(...)    a headset with a microphone, which hears 500 Hz, and a
                   serial line (RFCOMM 1.2, HFP 1.7): wide=True: it knows
                   mSBC, and calls the PC; else it waits to be called;
                   refuse=N: of the ways the PC asks for a link, the first N
"""
import struct, threading, time, wave
import numpy as np

# ---- SBC (A2DP, appendix B), 8 bands by loudness.

HALF = [0, 1.56575398E-04, 3.43256425E-04, 5.54620202E-04, 8.23919506E-04, 1.13992507E-03, 1.47640169E-03, 1.78371725E-03,
    2.01182542E-03, 2.10371989E-03, 1.99454554E-03, 1.61656283E-03, 9.02154502E-04, -1.78805361E-04, -1.64973098E-03, -3.49717454E-03,
    5.65949473E-03, 8.02941163E-03, 1.04584443E-02, 1.27472335E-02, 1.46525263E-02, 1.59045603E-02, 1.62208471E-02, 1.53184106E-02,
    1.29371806E-02, 8.85757540E-03, 2.92408442E-03, -4.91578024E-03, -1.46404076E-02, -2.61098752E-02, -3.90751381E-02, -5.31873032E-02,
    6.79989431E-02, 8.29847578E-02, 9.75753918E-02, 1.11196689E-01, 1.23264548E-01, 1.33264415E-01, 1.40753505E-01, 1.45389847E-01, 1.46955068E-01]
D = -8 * np.array(HALF + [-HALF[80 - i] if i % 16 == 0 else HALF[80 - i] for i in range(41, 80)])
N = np.cos((np.arange(8)[None] + 0.5) * (np.arange(16)[:, None] + 4) * np.pi / 8)

def crc8(bits):
    c = 0x0F
    for b in bits: c = (c << 1 ^ (0x1D if (c >> 7) ^ b else 0)) & 0xFF
    return c

def shares(scf, pool, loud=(-4, 0, 0, 0, 0, 0, 1, 2)):
    """12.6.3: the bits of each band of each side."""
    need = [[-5 if s == 0 else (s - l) // 2 if s > l else s - l for s, l in zip(side, loud)] for side in scf]
    flat = [(b, c) for b in range(8) for c in range(len(scf))]
    top = max(map(max, need))
    count, slice_, step = 0, top + 1, 0
    while True:
        slice_ -= 1
        count += step
        step = sum(2 if need[c][b] == slice_ + 1 else 1 if slice_ + 1 < need[c][b] < slice_ + 16 else 0 for b, c in flat)
        if count + step >= pool: break
    if count + step == pool: count, slice_ = count + step, slice_ - 1
    out = [[0 if n < slice_ + 2 else min(n - slice_, 16) for n in side] for side in need]
    for b, c in flat:
        if count >= pool: break
        if 2 <= out[c][b] < 16: out[c][b], count = out[c][b] + 1, count + 1
        elif need[c][b] == slice_ + 1 and pool > count + 1: out[c][b], count = 2, count + 2
    for b, c in flat:
        if count >= pool: break
        if out[c][b] < 16: out[c][b], count = out[c][b] + 1, count + 1
    return out

def frame(b):
    """The frame `b` starts with: (bytes, rate, bitpool, samples of the bands [2][blocks][8])."""
    assert b[0] == 0x9C, "no sync word"
    rate, blocks, mode, pool = [16000, 32000, 44100, 48000][b[1] >> 6], ((b[1] >> 4 & 3) + 1) * 4, b[1] >> 2 & 3, b[2]
    assert b[1] & 3 == 1, "not 8 bands by loudness"
    sides = 1 if mode == 0 else 2
    size = 4 + 4 * sides + ((8 if mode == 3 else 0) + blocks * pool * (2 if mode == 1 else 1) + 7) // 8
    bits = [x >> i & 1 for x in b[4:size] for i in range(7, -1, -1)]
    at = 0
    def take(n):
        nonlocal at
        at += n
        return int("".join(map(str, bits[at - n:at])), 2)
    join = [take(1) for _ in range(8)] if mode == 3 else [0] * 8
    scf = [[take(4) for _ in range(8)] for _ in range(sides)]
    assert crc8([x >> i & 1 for x in b[1:3] for i in range(7, -1, -1)] + bits[:at]) == b[3], "a wrong check"
    share = [shares([s], pool)[0] for s in scf] if mode == 1 else shares(scf, pool)
    s = np.zeros((2, blocks, 8))
    for k in range(blocks):
        for c in range(sides):
            for i in range(8):
                n = share[c][i]
                if n: s[c, k, i] = 2.0 ** (scf[c][i] + 1) * ((2 * take(n) + 1) / (2 ** n - 1) - 1)
    for i in range(8):
        if join[i]: s[0, :, i], s[1, :, i] = s[0, :, i] + s[1, :, i], s[0, :, i] - s[1, :, i]
    if sides == 1: s[1] = s[0]
    return size, rate, pool, s

# mSBC (HFP 1.7, appendix A): one side at 16 kHz, 15 blocks, 26 bits each.
LOUD16 = (-2, 0, 0, 0, 0, 0, 0, 1)

def msbc(bands):
    """Samples of the bands [15][8] as a frame of 57 bytes."""
    most = np.abs(bands).max(axis=0)
    scf = [next(s for s in range(16) if m < 2 ** (s + 1)) for m in most]
    bits = lambda v, n: [v >> i & 1 for i in range(n - 1, -1, -1)]
    head = [b for s in scf for b in bits(s, 4)]
    share, body = shares([scf], 26, LOUD16)[0], []
    for block in bands:
        for v, s, n in zip(block, scf, share):
            if n: body += bits(min(max(int((v / 2 ** (s + 1) + 1) * (2 ** n - 1) / 2), 0), 2 ** n - 2 + 1), n)
    all = head + body
    assert len(all) == 32 + 15 * 26
    all += [0] * (-len(all) % 8)
    return bytes([0xAD, 0, 0, crc8([0] * 16 + head)]) + bytes(int("".join(map(str, all[i:i + 8])), 2) for i in range(0, len(all), 8))

def msbc_bands(b):
    bits = [x >> i & 1 for x in b[4:57] for i in range(7, -1, -1)]
    if b[0] != 0xAD or crc8([0] * 16 + bits[:32]) != b[3]: return None
    value = lambda at, n: int("".join(map(str, bits[at:at + n])), 2)
    scf = [value(4 * i, 4) for i in range(8)]
    share, at, out = shares([scf], 26, LOUD16)[0], 32, np.zeros((15, 8))
    for k in range(15):
        for i, n in enumerate(share):
            if n: out[k, i], at = 2.0 ** (scf[i] + 1) * ((2 * value(at, n) + 1) / (2 ** n - 1) - 1), at + n
    return out

M = np.cos((np.arange(8)[:, None] + 0.5) * (np.arange(16)[None] - 4) * np.pi / 8)

def analysis(sound):
    """Sound as bands [blocks][8] (12.5.1)."""
    window = D.copy()
    x = np.concatenate([np.zeros(72), sound])
    out = []
    for at in range(0, len(sound) - 7, 8):
        z = x[at:at + 80][::-1] * window / -8
        out.append(M @ z.reshape(5, 16).sum(axis=0))
    return np.array(out)

def synthesis(s):
    """The bands of a whole stream, [2][blocks][8], as sound."""
    v = np.concatenate([np.zeros((2, 10, 16)), s @ N.T], axis=1)
    n = s.shape[1]
    past = lambda k: v[:, 10 - k:10 - k + n]
    out = sum(past(2 * i)[:, :, :8] * D[16 * i:16 * i + 8] + past(2 * i + 1)[:, :, 8:] * D[16 * i + 8:16 * i + 16] for i in range(5))
    return out.reshape(2, -1)

# ---- The two profiles.

SOURCE, SIG = 1, b"\x00\x19\x58"

class Headphones:
    def __init__(self, link, rate=0, volume=None, odd=None, hfp=None):
        self.headset = Headset(self, **hfp) if hfp is not None else None
        self.link, self.rate, self.volume, self.odd = link, rate, volume, odd
        self.signals = self.media = self.buttons = None
        self.state, self.config, self.label, self.watch, self.pdus = "idle", None, 0, None, 0
        self.packets = []                    # (when it came, the packet)

    def log(self, text): self.link.radio.log(f"{self.link.peer.name}: {text}")
    def say(self, cid, *b): self.link.send(self.link.channels[cid][1], b"".join(b))

    def open(self, psm, cid):
        if psm == 0x19 and self.signals is None:
            self.signals = cid
            if getattr(self.link, "calls", False): self.ask(1)
        elif psm == 0x19: self.media = cid
        elif psm == 0x17:
            self.buttons = cid
            # Is something playing? Told when that changes.
            self.command(3, 0x31, b"\1\0\0\0\0")
        elif psm == 1: self.say(cid, _find(0x110A))
        elif psm == 3 and self.headset: self.headset.open(cid)

    def closed(self, cid):
        for n in ("signals", "media", "buttons"):
            if getattr(self, n) == cid: setattr(self, n, None)

    def receive(self, cid, p):
        if cid == self.signals: self.signal(p)
        elif cid == self.media:
            if self.state != "streaming": self.log("sound that nobody asked for")
            self.packets.append((time.monotonic(), p))
        elif cid == self.buttons: self.control(p)
        elif self.headset and cid == self.headset.cid: self.headset.receive(p)
        elif self.link.channels[cid][0] == 1: self.log("the PC gives sound" if b"\x19\x11\x0a" in p and b"\x19\x00\x19\x09\x01\x03" in p else f"the PC is something else: {p.hex()}")

    def ask(self, signal, *b):
        self.label = (self.label + 1) % 16
        self.say(self.signals, bytes([self.label << 4, signal]), *b)

    def codecs(self):
        rates = {44100: 0x20, 48000: 0x10, 0: 0x30}[self.rate]
        return b"\1\0" + bytes([7, 6, 0, 0, rates | 0x0F, 0xFF, 2, 53])

    def signal(self, p):
        kind, s, label, d = p[0] & 3, p[1], p[0] >> 4, p[2:]
        if self.odd == "mute": return
        yes = lambda *b: self.say(self.signals, bytes([label << 4 | 2, s]), *b)
        no = lambda *b: self.say(self.signals, bytes([label << 4 | 3, s]), bytes(b))
        if kind == 2:                        # Of what we asked: on to the next.
            if s == 1: self.ask(2, bytes([d[0] & 0xFC]))
            elif s == 2: self.ask(3, bytes([SOURCE << 2, 5 << 2]), b"\1\0\7\6\0\0", bytes([(0x20 if self.rate == 44100 else 0x10) | 1, 0x15, 2, 53]))
            elif s == 3: self.ask(6, bytes([SOURCE << 2]))
            elif s == 6:
                self.state = "open"
                self.link.open(0x19)
            return
        if kind: return self.log(f"refused: signal {s}: {d.hex()}")
        if s == 1: yes(b"" if self.odd == "none" else bytes([4 << 2, 8, 5 << 2, 8]))
        elif s in (2, 12) and self.odd == "caps": yes(b"\7\xff\0\0" + b"\xff" * 20)
        # One for another codec before the one for SBC.
        elif s in (2, 12) and d[0] >> 2 == 4: yes(b"\1\0\7\x08\0\2\x80\1\x8c\4\xe2\0")
        elif s == 2 or s == 12 and self.volume is not None: yes(self.codecs(), b"\x08\0" if s == 12 else b"")
        elif s == 12: no(0x19)
        elif s == 3:
            self.config, self.state = d[2:], "configured"
            self.log(f"stream {d[2:].hex()}")
            yes()
        elif s == 6:
            self.state = "open"
            yes()
            if self.headset: self.headset.soon()
            # 180 ms late.
            if b"\x08\0" == self.config[-2:]: self.ask(13, bytes([SOURCE << 2, 1800 >> 8, 1800 & 0xFF]))
        elif s == 7:
            self.state = "streaming"
            self.log("start")
            yes()
        elif s == 9:
            self.state = "open"
            self.log("suspend")
            yes()
        elif s in (8, 10):
            self.state = "idle"
            yes()
        else: self.say(self.signals, bytes([label << 4 | 1, s]))

    # AVRCP: commands to the PC, and its own.
    def command(self, kind, pdu, data):
        self.label = (self.label + 1) % 16
        self.say(self.buttons, bytes([self.label << 4, 0x11, 0x0E, kind, 0x48, 0]), SIG, bytes([pdu, 0, 0, len(data)]), data)

    def control(self, p):
        label, answer, kind, op = p[0] >> 4, p[0] & 2, p[3], p[5]
        if op != 0: return self.log(f"button: {kind}") if op == 0x7C and not p[6] & 0x80 else None
        pdu, d = p[9], p[13:]
        if answer:
            if pdu == 0x31: self.log(f"the PC {'plays' if d[1] == 1 else 'is paused'}")
            if pdu == 0x31 and kind == 13: self.command(3, 0x31, b"\1\0\0\0\0")
            return
        back = lambda kind, *b: self.say(self.buttons, bytes([label << 4 | 2, 0x11, 0x0E, kind, 0x48, 0]), SIG, bytes([pdu, 0, 0, len(b"".join(b))]), *b)
        if pdu == 0x10: back(12, b"\3" + (b"\1\1" if self.volume is None else b"\2\1\x0d"))
        elif pdu == 0x31 and self.volume is not None:
            self.watch = label
            back(15, bytes([13, self.volume]))
        elif pdu == 0x50 and self.volume is not None:
            self.volume = d[0]
            self.log(f"volume {d[0]}")
            back(9, d)
        else: back(10, b"\0")

    def press(self, key):
        for b in (key, key | 0x80):
            self.label = (self.label + 1) % 16
            self.say(self.buttons, bytes([self.label << 4, 0x11, 0x0E, 0, 0x48, 0x7C, b, 0]))

    def turn(self, volume):
        """Its own volume wheel."""
        self.volume = volume
        self.say(self.buttons, bytes([self.watch << 4 | 2, 0x11, 0x0E, 13, 0x48, 0]), SIG, bytes([0x31, 0, 0, 2, 13, volume]))

    def junk(self):
        for cid in (self.signals, self.media, self.buttons):
            if cid is None: continue
            for n in range(0, 40):
                self.say(cid, b"\xff" * n)
                self.say(cid, bytes([n << 4 & 0xF0, n]) + bytes([4]) * n)
                self.say(cid, bytes([n << 4 & 0xF0, 0x11, 0x0E, 1, 0x48, 0]) + SIG + bytes([0x10 + n, 0, 0xFF, 0xFF]) + b"\3" * n)

def fcs(b):
    c = 0xFF
    for x in b:
        c ^= x
        for _ in range(8): c = c >> 1 ^ (0xE0 if c & 1 else 0)
    return 0xFF - c

class Headset:
    """The hands-free side: its line, what it says there, and its voice."""
    def __init__(self, phones, wide=False, refuse=0):
        self.phones, self.wide, self.refuse, self.left = phones, wide, refuse, refuse
        self.cid, self.first, self.dlci, self.credits, self.text, self.todo = None, False, None, 0, "", []
        self.link = None                     # The voice: (handle, wide).
        self.said, self.at, self.part, self.owed = [], 0, b"", b""
        n = 15 * 8 * 40                      # 300 ms: 150 periods of 500 Hz.
        tone = 9000 * np.sin(2 * np.pi * 500 * np.arange(3 * n) / 16000)
        self.frames = [msbc(b) for b in analysis(tone)[2 * n // 8:].reshape(-1, 15, 8)] if wide else []

    def log(self, text): self.phones.log(text)
    def frame(self, dlci, kind, info=b"", asks=True, more=None):
        head = bytes([dlci << 2 | (asks == self.first) << 1 | 1, kind | (0x10 if more is not None else 0)])
        size = bytes([len(info) << 1 | 1])
        body = head + size + (bytes([more]) if more else b"") + info
        self.phones.say(self.cid, body + bytes([fcs(head if kind == 0xEF else head + size)]))

    def soon(self):
        """Its sound is there: it calls, if it is one that does."""
        if self.wide: threading.Timer(0.5, lambda: self.phones.link.open(3) if self.cid is None else None).start()

    def open(self, cid):
        self.cid, self.first, self.text = cid, cid in self.phones.link.asked, ""
        if self.first: self.frame(0, 0x2F, more=0)

    def receive(self, p):
        dlci, kind, asks = p[0] >> 2, p[1] & 0xEF, bool(p[0] >> 1 & 1) != self.first
        n, at = (p[2] >> 1, 3) if p[2] & 1 else (p[2] >> 1 | p[3] << 7, 4)
        if fcs(p[:2] if kind == 0xEF else p[:at]) != p[-1]: return self.log(f"a wrong check: {p.hex()}")
        more = 0
        if kind == 0xEF and p[1] & 0x10: more, at = p[at], at + 1
        info = p[at:-1]
        if len(info) != n: return self.log(f"a wrong length: {p.hex()}")
        if kind == 0x2F:
            self.frame(dlci, 0x63, asks=False, more=0)
            if dlci: self.up(dlci)
        elif kind == 0x63 and dlci == 0: self.frame(0, 0xEF, bytes([0x83, 0x11, 6, 0xF0, 7, 0, 100, 0, 0, 3]))
        elif kind == 0x63: self.up(dlci)
        elif kind == 0xEF and dlci == 0:
            if info[0] == 0x81: self.frame(6, 0x2F, more=0)
            elif info[0] == 0x83:
                self.credits = info[9]
                self.frame(0, 0xEF, bytes([0x81, 0x11, info[2], 0xE0, info[4], 0, 100, 0, 0, 3]))
            elif info[0] & 2: self.frame(0, 0xEF, bytes([info[0] & ~2]) + info[1:])
        elif kind == 0xEF:
            self.credits += more
            if info:
                self.frame(dlci, 0xEF, more=1)
                self.text += info.decode()
                while "\r\n" in self.text:
                    line, _, self.text = self.text.partition("\r\n")
                    if line: self.heard(line)
        elif kind == 0x0F: self.log("no line there")

    def up(self, dlci):
        if self.dlci is None or not self.todo:
            self.dlci = dlci
            self.frame(0, 0xEF, bytes([0xE3, 5, dlci << 2 | 3, 0x8D]))
            self.todo = ["AT+BRSF=" + str(0x280 if self.wide else 8)] + (["AT+BAC=1,2"] if self.wide else []) + ["AT+CIND=?", "AT+CIND?", "AT+CMER=3, 0, 0, 1"]
            self.todo += ["AT+BIND=1,2", "AT+BIEV=2,85"] if self.wide else ["AT+XAPL=1234-5678-0100,2", "AT+IPHONEACCEV=2,1,3,2,0"]
            self.ask()

    def ask(self):
        if self.todo: self.command(self.todo[0])
    def command(self, text): self.frame(self.dlci, 0xEF, text.encode() + b"\r")

    def heard(self, line):
        if line in ("OK", "ERROR"):
            if line == "ERROR": self.log(f"refused: {self.todo[:1]}")
            if self.todo: self.todo.pop(0)
            if not self.todo: self.log("its questions are answered")
            self.ask()
        elif line.startswith("+BCS:"):
            self.log(f"codec {line[5:].strip()}")
            self.command("AT+BCS=" + line[5:].strip())
        elif line.startswith("+"): self.log(line)

    def call(self, wide):
        """The PC asks for a link: is it taken?"""
        if self.left:
            self.left -= 1
            return False
        self.left, self.at, self.part, self.owed = self.refuse, 0, b"", b""
        return True

    def voice(self, n):
        """What the microphone hears, `n` bytes."""
        if not self.link[1]:
            t = np.arange(self.at, self.at + n // 2)
            self.at += n // 2
            return (9000 * np.sin(2 * np.pi * 500 * t / 8000)).astype("<i2").tobytes()
        while len(self.owed) < n:
            f = self.frames[self.at % len(self.frames)]
            self.owed += bytes([1, (0x08, 0x38, 0xC8, 0xF8)[self.at % 4]]) + f + b"\0"
            self.at += 1
        out, self.owed = self.owed[:n], self.owed[n:]
        return out

    def played(self, b):
        self.said.append((self.link[1], b))

    def write(self, path, log):
        """The voice it was sent, as a WAV."""
        if not self.said: return log("no voice was heard")
        wide, b = self.said[-1][0], b"".join(b for w, b in self.said if w == self.said[-1][0])
        if wide:
            frames = [b[i:i + 60] for i in range(0, len(b) - 59, 60)]
            bad = sum(f[0] != 1 or f[1] != (0x08, 0x38, 0xC8, 0xF8)[i % 4] for i, f in enumerate(frames))
            bands = [msbc_bands(f[2:59]) for f in frames]
            bad += sum(x is None for x in bands)
            s = np.concatenate([np.zeros((15, 8)) if x is None else x for x in bands])[None]
            sound = synthesis(np.concatenate([s, s]))[0]
        else: sound, bad = np.frombuffer(b[:len(b) // 2 * 2], "<i2"), 0
        log(f"{len(b)} bytes of voice ({'mSBC' if wide else 'CVSD'}), {bad} frames wrong")
        with wave.open(path, "wb") as w:
            w.setparams((1, 2, 16000 if wide else 8000, 0, "NONE", ""))
            w.writeframes(np.clip(np.round(sound), -32768, 32767).astype("<i2").tobytes())
        self.said.clear()

def _find(uuid):
    """SDP: everything of the services with `uuid`."""
    body = b"\x35\x03\x19" + struct.pack(">H", uuid) + b"\x02\x00\x35\x05\x0a\x00\x00\xff\xff\x00"
    return struct.pack(">BHH", 6, 7, len(body)) + body

def write(packets, path, log):
    """What was heard, each packet where its time says, as a WAV; and how
    well it came."""
    parts, at, last, pools, lost = [], None, None, [], 0
    for when, p in packets:
        head, number, stamp, _ = struct.unpack(">HHII", p[:12])
        if head != 0x8060: return log(f"no RTP: {p[:12].hex()}")
        # A new stream, after a pause: its numbers start again.
        if last is None or number == 0 and stamp == 0: parts.append((when, []))
        elif number != (last + 1) % 65536: lost += 1
        last, b, n = number, p[13:], p[12] & 15
        for _ in range(n):
            size, rate, pool, s = frame(b)
            b = b[size:]
            parts[-1][1].append((when, stamp, s))
            pools.append(pool)
            stamp += s.shape[1] * 8
        if b: return log(f"{len(b)} bytes too many in a packet")
    if not parts: return log("nothing was heard")
    out = np.zeros((2, 0))
    for first, frames in parts:
        s = np.zeros((2, max(t + x.shape[1] * 8 for _, t, x in frames) // 8, 8))
        for _, t, x in frames: s[:, t // 8:t // 8 + x.shape[1]] = x
        sound = synthesis(s)
        gap = max(int((first - parts[0][0]) * rate) - out.shape[1], 0)
        out = np.concatenate([out, np.zeros((2, gap)), sound], axis=1)
        # When a packet came, against when it is to be heard.
        late = [w - first - t / rate for w, t, _ in frames]
        log(f"heard {sound.shape[1] / rate:.2f} s, the latest packet {max(late) * 1000:.0f} ms after its time, the last {late[-1] * 1000:.0f}")
    log(f"{len(packets)} packets, {rate} Hz, bitpool {min(pools)} to {max(pools)}, {pools[-1]} at the end, {lost} times some were lost")
    with wave.open(path, "wb") as w:
        w.setparams((2, 2, rate, 0, "NONE", ""))
        w.writeframes(np.clip(np.round(out.T), -32768, 32767).astype("<i2").tobytes())
    log(f"written")
