"""MediaTek's MT7921 as a USB stick made of software, for wifi.py: its
registers, its loader, its program's commands and events, frames with its
descriptors, and Bluetooth beside it as real ones have. What a chip would not
forgive is WRONG in the log. Written from the same public driver as jinxed's
own (Linux' mt76), so it shows that jinxed does what that does, not that a real
stick likes it."""
import os, random, struct, threading, time

le16 = lambda *v: struct.pack(f"<{len(v)}H", *v)
le32 = lambda *v: struct.pack(f"<{len(v)}I", *v)
u16 = lambda b, at: struct.unpack_from("<H", b, at)[0]
u32 = lambda b, at: struct.unpack_from("<I", b, at)[0]
CHIPS = {"7961": (0x0E8D, 0x7961), "a8000": (0x0846, 0x9060)}
FOLDER = "build/wifi-mediatek/"
PATCH, PROGRAM = FOLDER + "WIFI_MT7961_patch_mcu_1_2_hdr.bin", FOLDER + "WIFI_RAM_CODE_MT7961_1.bin"
AP, OWN = 1, 19

def pieces():
    """What of both files goes where."""
    a, z = open(PATCH, "rb").read(), open(PROGRAM, "rb").read()
    out = []
    for i in range(struct.unpack(">I", a[44:48])[0]):
        _, at, _, to, n = struct.unpack(">5I", a[96 + 64 * i:116 + 64 * i])
        out.append((to, a[at:at + n]))
    n, at = z[-34], 0
    for r in (z[len(z) - 36 - 40 * (n - i):][:40] for i in range(n)):
        to, size = struct.unpack("<II", r[16:24])
        if not r[24] & 0x40: out.append((to, z[at:at + size]))
        at += size
    return out

def tlvs(b):
    out = []
    while b:
        kind, n = struct.unpack("<HH", b[:4])
        if n < 4 or n > len(b): return None
        out.append((kind, b[4:n]))
        b = b[n:]
    return out

def make(Adapter, GUEST, name, folder):
    class Stick(Adapter):
        ENDS = ((0x81, 3, 16, 1), (0x82, 2, 512, 0), (0x02, 2, 512, 0), (0x84, 2, 512, 0), (0x85, 2, 512, 0)) + tuple((i, 2, 512, 0) for i in range(4, 10))
        def fresh(self):
            super().fresh()
            self.ids = CHIPS[name]
            self.regs = {0x70010200: 0x7961, 0x70010204: 0x8A10}
            self.power, self.locked, self.patched, self.into, self.target = False, False, False, [], None
            self.on, self.scan, self.device, self.peer, self.stalls, self.fastest = 0, None, False, None, 0, False
        def descriptor(self, kind, index):
            if kind != 2: return super().descriptor(kind, index)
            face = lambda i, k, ends: bytes([9, 4, i, 0, len(ends), *k, 0]) + b"".join(struct.pack("<BBBBHB", 7, 5, a, t, s, e) for a, t, s, e in ends)
            # Bluetooth, sound for it in many sizes, then Wi-Fi: more than 255 bytes.
            sound = b"".join(bytes([9, 4, 1, i, 2, 0xE0, 1, 1, 0]) + struct.pack("<BBBBHBBBBBHB", 7, 5, 0x83, 1, 9 * i, 1, 7, 5, 3, 1, 9 * i, 1) for i in range(7))
            out = face(0, (0xE0, 1, 1), self.ENDS[:3]) + sound + face(2, (0xFF, 0xFF, 0xFF), self.ENDS[3:])
            return struct.pack("<BBHBBBBB", 9, 2, 9 + len(out), 3, 1, 0, 0x80, 250) + out

        # Registers.
        def control(self, id, body):
            ep, req, typ, _, value, index, length = struct.unpack("<BBBBHHH", body[:10])
            if not typ & 0x40: return super().control(id, body)
            data, r, answer, status = body[10:], value << 16 | index, b"", 0
            own = r in (0x70002600, 0x74000A20, 0x74000A24, 0x74011890)
            if self.stalls: self.stalls, status = self.stalls - 1, 4
            elif (typ, req, value, index, length) == (0x5F, 4, 0, 1, 0): self.power = True
            elif (typ, req, length) == ((0xDE, 1, 4) if own else (0xDF, 0x63, 4)): answer = le32(self.reading(r))
            elif (typ, req, length) == ((0x5E, 2, 4) if own else (0x5F, 0x66, 4)): self.writing(r, u32(data, 0))
            else: self.log(f"WRONG request {typ:x} {req:x} {r:x} {length}"); status = 4
            self.put(100, struct.pack("<BBBBHHH", ep, req, typ, status, value, index, len(answer) if typ & 0x80 else len(data)) + answer, id)
        def reading(self, r):
            if r == 0x7C0600F0: return 3 if self.runs else int(self.power)
            return self.regs.get(r, 0)
        def writing(self, r, v):
            if r == 0x820D4230:
                if v & 0x3FF >= 20: self.log("WRONG station's place")
                v &= 0x7FFFFFFF
            if r == 0x70002600 and v & 1:
                # What the computer waits for in the pipes stays asked for.
                ids, asked = self.ids, self.asked
                self.fresh()
                self.ids, self.asked = ids, asked
                self.regs[0x74000A20] = 1 << 22
                self.log("the chip starts again")
            self.regs[r] = v

        # Its pipes.
        def one(self, kind, id, body):
            if kind != 101 or body[0] & 0x80: return super().one(kind, id, body)
            self.put(101, body[:10], id)
            ep, b = body[0], body[10:]
            if len(b) < 4: return self.log("WRONG empty transfer")
            n = u16(b, 0)
            if u16(b, 2) or len(b) != (n + 7) // 4 * 4 + 4 or any(b[4 + n:]): return self.log("WRONG length of a transfer")
            b = b[4:4 + n]
            with self.lock:
                if ep == 4: self.command(b)
                elif ep == 5 and self.target is not None: self.piece(b)
                elif ep in (5, 9): self.frames(b, ep)
                else: self.log(f"WRONG pipe {ep}")
        def give(self):
            while self.asked and self.queue:
                id, length, head = self.asked.pop(0)
                b = self.queue.pop(0)
                self.put(101, struct.pack("<BBHIH", 0x84, 0, len(b) & 0xFFFF, 0, len(b) >> 16) + b, id)
        def event(self, eid, seq, body, option=0, ext=0):
            m = bytes(24) + le16(len(body) + 12, 0) + bytes([eid, seq, option, 0, ext, 0, 0, 0]) + body
            self.queue.append(le32(len(m) | 7 << 27) + m[4:])
            self.give()
        def piece(self, b):
            to, left = self.target
            self.into[-1] = (to, self.into[-1][1] + b)
            if len(b) > left: self.log("WRONG length of its program")
            self.target = (to, left - len(b)) if left > len(b) else None

        def command(self, m):
            if u32(m, 0) != len(m) | 2 << 23 | 0x20 << 25 or u32(m, 4) != 0x80010000 or u16(m, 32) != len(m) - 32 or m[37] != 0xA0: return self.log("WRONG head of a command")
            seq = m[39]
            if u16(m, 34) != 0x8000: return self.uni(m[34], seq, m[48:])
            cid, how, ext, b = m[36], m[38], m[41], m[64:]
            if self.runs == (how == 3): self.log(f"WRONG command {cid:x} at this time")
            if how == 3: self.loader(cid, seq, b)
            elif cid == 0xED:
                if ext in (8, 0x4E):
                    if len(b) != 76 or b[:5] != bytes([b[0], b[0], 0, 2, 2 if ext == 8 else 3]) or b[10] != (b[0] > 14): self.log("WRONG channel")
                    self.on = b[0]
                self.event(0xED, seq, bytes(8), ext=ext)
            elif (cid, how) == (0x8A, 1):
                t = lambda k, v: le32(k, len(v)) + v
                self.event(0x8A, seq, le16(2, 0) + t(7, GUEST) + t(8, bytes([1, 1, 1, 2, 2, 0, 1, 1, 1, 1, 3, 1])))
            elif cid == 0x1B: self.scan = None
            elif cid == 3: self.search(b)
            elif cid not in (0x0A, 0x0F, 0x1D, 0x5D, 0xC5, 0xCA): self.log(f"WRONG command {cid:x}")
        def loader(self, cid, seq, b):
            result = 0
            if self.target: self.log("WRONG command inside its program")
            if cid == 0x10:
                get = u32(b, 0)
                if self.locked == bool(get): self.log("WRONG lock")
                self.locked, result = bool(get), 3 if not get else 1 if self.patched else 2
            elif cid in (1, 5):
                to, n, mode = struct.unpack("<3I", b)
                if (cid == 5) != (to in (0x900000, 0x200000)) or not mode >> 31: self.log("WRONG place of its program")
                self.target = (to, n)
                self.into.append((to, b""))
            elif cid == 7: self.patched = True
            elif cid == 2:
                self.runs = self.into == pieces() and self.patched and not self.locked and struct.unpack("<II", b) == (1, 0x915000)
                self.log(f"program {'starts' if self.runs else 'WRONG'}, {sum(len(p[1]) for p in self.into)} bytes")
            self.event(cid, seq, bytes(4), ext=result)
        def uni(self, cid, seq, b):
            parts = tlvs(b[4:]) if cid == 2 else tlvs(b[8:]) if cid == 3 else []
            if parts is None or not self.runs: return self.log("WRONG parts of a command")
            if cid == 1: self.device = b[8] == 1 and b[10:16] == GUEST
            elif cid == 3 and b[1] == AP:
                basic = dict(parts)[0]
                if len(parts) != u16(b, 2): self.log("WRONG number of parts")
                self.peer = basic[8:14] if basic[4] else None
                if basic[4]: self.log(f"rates for it: {u16(dict(parts)[1], 0):x}, state {dict(parts)[7][4]}")
            self.event(0, seq, bytes([cid, 0, 0, 0]) + le32(0))
        def search(self, b):
            if len(b) != 1186 or b[7] != 1 or b[158:160] != b"\4\1" or self.scan: return self.log("WRONG search")
            seq, asks, on = b[0], b[2] == 1, b[161]
            self.scan = (seq, on)
            for i in range(b[4] + 1 if asks else 0):
                ssid = b"" if i == b[4] else b[8 + 36 * i:][:36]
                ssid = ssid and ssid[4:4 + u32(ssid, 0)]
                q = b"\x40\0\0\0" + b"\xff" * 6 + GUEST + b"\xff" * 6 + b"\0\0\0" + bytes([len(ssid)]) + ssid + b[226:226 + u16(b, 224)]
                threading.Timer(0.005, self.air.up, (q, on)).start()
            def over():
                with self.lock:
                    if self.scan == (seq, on):
                        self.scan = None
                        self.event(0x0D, 0, bytes([seq, 0, 0, 0]))
            threading.Timer((u16(b, 154) + 20) / 1000, over).start()

        # The air.
        def hear(self, ap, f):
            with self.lock:
                if not self.runs or not self.device or (self.scan[1] if self.scan else self.on) != ap.channel: return
                if not f[4] & 1 and f[4:10] != GUEST: return
                rcpi = 2 * ap.signal + 220
                f = le32(0, 0, rcpi | 0xFFFFFF00)[4:] + f
                if len(self.queue) < 200: self.queue.append(le32(24 + len(f) | 2 << 27, 1 << 13, 0, ap.channel << 8, 0, 0) + f)
                self.give()
        def frames(self, b, ep):
            d, f = struct.unpack("<9I", b[:36]), b[64:]
            kind, sub, data = f[0] >> 2 & 3, f[0] >> 4, f[0] & 12 == 8
            head = 26 if f[0] & 0x8C == 0x88 else 24
            if d[0] != len(b) | 1 << 23 | (1 if data else 0x10) << 25 or ep != (5 if data else 9): self.log(f"WRONG queue {d[0]:x} in pipe {ep}")
            if d[1] & ~(7 << 20) != 1 << 31 | 2 << 16 | head // 2 << 11 | (AP if f[4:10] == self.peer else OWN): self.log(f"WRONG head {d[1]:x}")
            if d[2] & 0x3F != kind << 4 | sub or d[8] != kind << 4 | sub or d[3] & 2: self.log("WRONG kind")
            if self.scan or not self.peer: self.log("WRONG time for a frame")
            if data and f[1] & 0x40 and not d[2] >> 31: self.fastest = True
            self.air.up(f, self.on)

        def say(self, what):
            if what == "stall": self.stalls = 1
            elif what == "junk": threading.Thread(target=self.junk, daemon=True).start()
            elif what == "breaks":
                with self.lock: self.event(0xF0, 0, bytes(64))
            elif what == "fastest": self.log("it chooses the rate" if self.fastest else "WRONG the rate stays low"); return
            else: return super().say(what)
            self.log(f"told: {what}")
        def junk(self):
            """Transfers a stick would never send."""
            r = random.Random(3)
            for i in range(2000):
                b = bytearray(os.urandom(r.choice([0, 1, 3, 4, 23, 24, 25, 36, 60, 200, 1000, 4000])))
                if len(b) >= 4: b[:4] = le32(r.choice([0, 1, 9, 24, 36, 0xFFFF, len(b), len(b) + 1]) | r.randrange(16) << 16 | r.randrange(9) << 27)
                # Not that it broke down, which would be believed.
                if len(b) > 28 and b[28] == 0xF0: b[28] = 0
                with self.lock:
                    self.queue.append(bytes(b))
                    self.give()
                if i % 20 == 0: time.sleep(0.02)
            time.sleep(0.5)
            ap = self.air.with_us()
            self.air.lan.pongs.clear()
            for _ in range(30):
                if ap: ap.data(ap.sta["mac"], self.air.lan.echo(0x2011))
                time.sleep(0.1)
                if self.air.lan.pongs.get(0x2011): break
            self.log("junk: it still answers" if self.air.lan.pongs.get(0x2011) else "WRONG junk: no answer any more")
    stick = Stick(folder, PATCH)
    stick.air.aps.append(type(stick.air.aps[0])(stick.air, 8, b"upstairs", 40, -48, b"correct horse", akms=(2,)))
    return stick
