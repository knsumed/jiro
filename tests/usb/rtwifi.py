"""Realtek's USB sticks made of software, for wifi.py: their registers, the
factory's memory, the window their program goes through, the list of pages,
the radio behind its two registers, and frames with the chip's descriptors.
What a chip would not forgive is WRONG in the log. Written from the same
public drivers as jinxed's own (OpenBSD's urtwn), so it shows that jinxed does
what they do, not that a real stick likes it."""
import os, random, struct, threading, time

le16 = lambda *v: struct.pack(f"<{len(v)}H", *v)
le32 = lambda *v: struct.pack(f"<{len(v)}I", *v)
CHIPS = {
    # Numbers, program, register 0xF0, bytes between frames, pages for frames out.
    "8188eu": dict(ids=(0x0BDA, 0x8179), file="rtl8188eufw.bin", cfg=0x00000000, late=False, outs=2, mac=0xD7, pages=168),
    "8188cu": dict(ids=(0x0BDA, 0x8176), file="rtl8192cufw_TMSC.bin", cfg=0x00000000, late=False, outs=2, mac=0x16, pages=248),
    "8192cu": dict(ids=(0x0BDA, 0x8178), file="rtl8192cufw_TMSC.bin", cfg=0x08000000, late=False, outs=3, mac=0x16, pages=248),
    "8188fu": dict(ids=(0x0BDA, 0xF179), file="rtl8188fufw.bin", cfg=0x00000000, late=True, outs=2, mac=0xD7, pages=247),
    "8192eu": dict(ids=(0x0BDA, 0x818B), file="rtl8192eu_nic.bin", cfg=0x01000000, late=True, outs=3, mac=0xD7, pages=248),
    # 802.11ac, the first: a radio like the later ones'.
    "8812au": dict(ids=(0x0BDA, 0x8812), file="rtw8812a_fw.bin", cfg=0x08001000, late=True, outs=3, mac=0xD7, pages=246, first=True),
    "8811au": dict(ids=(0x0BDA, 0xA811), file="rtw8821a_fw.bin", cfg=0x00001000, late=True, outs=2, mac=0x107, pages=247, first=True),
    # 802.11ac: their program goes through the memory for frames.
    "8811cu": dict(ids=(0x0BDA, 0xC811), file="rtw8821c_fw.bin", cfg=0x00003000, late=True, outs=2, mac=0x107, pages=459, wiring=0, cd=True),
    "8812bu": dict(ids=(0x0BDA, 0xB812), file="rtw8822b_fw.bin", cfg=0x08003000, late=True, outs=3, mac=0x107, pages=1995, wiring=3),
    "8812cu": dict(ids=(0x0BDA, 0xC812), file="rtw8822c_fw.bin", cfg=0x08003000, late=True, outs=3, mac=0x157, pages=1937, wiring=0),
}

def fuses(name, mac):
    """The factory's memory: what is not 0xFF, in pieces of eight bytes."""
    m = bytearray(b"\xff" * 768)
    if CHIPS[name]["mac"] == 0x16:
        m[0x5A:0x5A + 12] = bytes([40, 41, 42] * 4); m[0x60:0x60 + 6] = bytes([44] * 6)
        m[0x66:0x7A] = bytes([0] * 0x14)
    else:
        for at in (0x10, 0x3A): m[at:at + 12] = bytes([40, 40, 41, 41, 42, 42, 44, 44, 45, 45, 46, 0x02])
        m[0xB9] = 0x20
        if "wiring" in CHIPS[name]: m[0xCA], m[0xC1] = CHIPS[name]["wiring"], 0
    m[CHIPS[name]["mac"]:CHIPS[name]["mac"] + 6] = mac
    out = b""
    for block in range(96):
        b = m[block * 8:block * 8 + 8]
        words = [i for i in range(4) if b[2 * i:2 * i + 2] != b"\xff\xff"]
        if not words: continue
        skip = 15 & ~sum(1 << i for i in words)
        out += bytes([block << 4 | skip]) if block < 15 else bytes([(block & 7) << 5 | 15, block >> 3 << 4 | skip])
        out += b"".join(bytes(b[2 * i:2 * i + 2]) for i in words)
    return out + b"\xff" * (512 - len(out))

def make(Adapter, GUEST, name, folder):
    chip = CHIPS[name]
    class Stick(Adapter):
        ENDS = ((0x81, 2, 512, 0),) + tuple((2 + i, 2, 512, 0) for i in range(chip["outs"]))
        def fresh(self):
            super().fresh()
            self.ids, self.mem, self.rf = chip["ids"], bytearray(65536), [{0x18: 0xC07, 0: 0x33E60}, {0x18: 0xC07, 0: 0x33E60}]
            self.fuse, self.image, self.stalls = fuses(name, GUEST), bytearray(32768), 0
            self.poke(0xF0, 4, chip["cfg"]); self.poke(4, 4, 0x20002); self.poke(0x820, 4, 0x100)
            self.links, self.sum = {}, False

        # Its registers.
        def peek(self, r, n=4): return int.from_bytes(self.mem[r:r + n], "little")
        def poke(self, r, n, v): self.mem[r:r + n] = v.to_bytes(n, "little")
        def reading(self, r, n):
            if r <= 0x80 < r + n or r == 0x80: # the program: whole, and running
                self.sum = self.image[:len(self.program) - 32] == self.program[32:]
                v = self.peek(0x80) & ~0x44 | (4 if self.sum else 0) | (0x40 if self.runs else 0)
                return v >> (r - 0x80) * 8 & (1 << 8 * n) - 1
            if r in (0x8A0, 0x8A4, 0x8B8, 0x8BC):
                chain = r >> 2 & 1
                return self.rf[chain].get(self.peek(0x824 + 8 * chain) >> 23 & 0xFF, 0)
            if r in (0xD08, 0xD48) and "first" in chip: return self.rf[r >> 6 & 1].get(self.mem[0x8B0], 0)
            return self.peek(r, n)
        def writing(self, r, b):
            if 0x1000 <= r < 0x2000:
                at = (self.peek(0x82, 1) & 7) * 4096 + r - 0x1000
                if not self.peek(0x80, 1) & 1: self.log("WRONG its program is not awaited")
                self.image[at:at + len(b)] = b
                return
            self.mem[r:r + len(b)] = b
            if r <= 5 < r + len(b): self.mem[5] &= ~1
            if r == 0x30 and len(b) == 4 and not b[3] & 0x80:
                self.mem[0x30], self.mem[0x33] = self.fuse[self.peek(0x31, 2) & 0x1FF], b[3] | 0x80
            if r == 0x80 and b[0] & 2 and not self.sum: self.log("WRONG program")
            if r <= 3 < r + len(b) and self.mem[3] & 4 and self.peek(0x80) & 2 and not self.runs:
                self.runs = self.sum
                if self.sum: self.log(f"program starts, {len(self.program)} bytes")
            if r == 0x1E0:
                v = self.peek(r)
                if v >> 30 == 1: self.links[v >> 8 & 255] = v & 255
                self.poke(r, 4, v & 0x3FFFFFFF)
            if r == 0x224: self.poke(r, 4, self.peek(r) & ~0x10000)
            if "first" in chip:
                if r in (0xC90, 0xE90): self.rf[r >> 9 & 1][self.peek(r) >> 20 & 0xFF] = self.peek(r) & 0xFFFFF
                if r == 0x1CC: self.mem[r] = 0
                if 0x1D0 <= r < 0x1E0 and self.runs and b[0] == 0x40: self.log(f"rates for it: {b[2] & 31}, {self.peek(r + 0x20):x}")
            elif r in (0x840, 0x844):
                v = self.peek(r)
                self.rf[r >> 2 & 1][v >> 20 & 0xFF] = v & 0xFFFFF
            if r == 0x200 and b[3] & 0x80:
                v = self.peek(r)
                pages = (v & 255) + (v >> 8 & 255) + (v >> 16 & 255) + self.peek(0x214, 1)
                if pages != chip["pages"]: self.log(f"WRONG pages: {pages}")
            if r == 0x209 and b[0] != chip["pages"] + 1: self.log("WRONG border")
        def channel(self): return self.rf[0].get(0x18, 0) & 0x3FF

        # What the station hears.
        def hear(self, ap, f):
            with self.lock:
                if not self.runs or not self.mem[0x100] & 0xC0 or self.channel() != ap.channel: return
                filter, group = self.peek(0x608), f[4] & 1
                mine, with_ = f[4:10] == self.mem[0x610:0x616], self.mem[0x618:0x61E]
                if not (filter & (8 if f[4:10] == b"\xff" * 6 else 4) if group else filter & 2 and mine): return
                if f[0] & 12 == 8 and not (self.peek(0x6A4, 2) and (not filter & 0x40 or f[10:16] == with_)): return
                if f[0] == 0x80 and filter & 0x80 and f[16:22] != with_: return
                # Beacons as 802.11b, the rest as g.
                status = bytearray(32)
                if "wiring" in chip: rate, status = (0, self.heard(ap, True)) if f[0] == 0x80 else (4, self.heard(ap, False))
                elif f[0] != 0x80:
                    rate, status[4] = 4, (ap.signal + 110) << 1
                    if "first" in chip: status[0] = status[1] = ap.signal + 110
                else:
                    rate = 0
                    if name.startswith("8188c") or name == "8192cu": status[5] = 2 << 6 | -26 - ap.signal & 0x3E
                    elif name == "8811au": status[5] = 2 << 5 | min(31, (-17 - ap.signal) // 2)
                    elif name == "8188fu": status[5] = 5 << 5 | min(31, (-32 - ap.signal) // 2)
                    else: status[5] = 4 << 5 | min(27, (-16 - ap.signal) // 2)
                self.queued(le32(len(f) | 4 << 16 | 1 << 26, 0, 0, rate, 0, 0) + status + f)
        def queued(self, m):
            if len(self.queue) < 200: self.queue.append(m + bytes(-len(m) % (8 if chip["late"] else 128)))
            self.give()
        def put(self, kind, body, id=0):
            # `give` answers for the AR9271's pipe.
            if kind == 101 and body[0] == 0x82: body = b"\x81" + body[1:]
            super().put(kind, body, id)

        def frames(self, b, ep=2):
            d = struct.unpack("<8I", b[:32])
            head, size = d[0] >> 16 & 255, d[0] & 0xFFFF
            s = 0
            for v in struct.unpack("<16H", b[:32]): s ^= v
            if s or head != (40 if chip["late"] else 32) or head + size != len(b) or not (d[0] >> 31 or "first" in chip): return self.log("WRONG descriptor")
            f = b[head:]
            queue, data = d[1] >> 8 & 31, f[0] & 0x4C == 8
            if queue != (0 if data and f[4:10] == self.mem[0x618:0x61E] else 0x12): self.log(f"WRONG queue {queue}")
            # Which pipe the queue is for: high, normal, low.
            to = self.peek(0x10C, 2) >> (12 if queue else 8) & 3
            if ep - 2 != min(3 - to, chip["outs"] - 1): self.log(f"WRONG pipe {ep} for queue {queue}")
            if d[2] >> 19 & 1:
                # How it was sent: at once.
                if chip["late"]: self.queued(le32(8, 0, 1 << 28, 0, 0, 0) + bytes([3, 0, 0, 0, 0, 0, 0, 0]))
                else: self.queued(le32(8, 0, 0, 1 << 14, 0, 0) + bytes(8))
            rate = (d[4] if chip["late"] else d[5]) & 0x3F
            if data and f[1] & 0x40: self.fastest = max(getattr(self, "fastest", 0), rate)
            self.air.up(f, self.channel())

        # USB.
        def control(self, id, body):
            ep, req, typ, _, value, index, length = struct.unpack("<BBBBHHH", body[:10])
            if typ & 0x7F != 0x40: return super().control(id, body)
            data, status, answer = body[10:], 0, b""
            if self.stalls: self.stalls, status = self.stalls - 1, 4
            elif req != 5 or index or not (length in (1, 2, 4) if typ & 0x80 or "wiring" in chip or not 0x1000 <= value < 0x2000 else 0 < length < 255) and length != 6:
                self.log(f"WRONG register {value:x} of {length}")
            elif typ & 0x80: answer = self.reading(value, length).to_bytes(length, "little")
            else: self.writing(value, data)
            self.put(100, struct.pack("<BBBBHHH", ep, req, typ, status, value, index, len(answer) if typ & 0x80 else len(data)) + answer, id)
        def one(self, kind, id, body):
            if kind == 101 and not body[0] & 0x80:
                self.put(101, body[:10], id)
                full = getattr(self, "full", set())
                if (body[0] in full) == (len(body) > 10): self.log("WRONG end of a transfer")
                self.full = full - {body[0]} if len(body) % 512 != 10 or len(body) == 10 else full | {body[0]}
                if len(body) > 10 and (self.runs or "wiring" in chip): self.frames(body[10:], body[0])
            else: super().one(kind, id, body)
        def say(self, what):
            if what == "stall": self.stalls = 1
            elif what == "junk": threading.Thread(target=self.junk, daemon=True).start()
            elif what == "fastest": self.log("the rate went up" if getattr(self, "fastest", 0) > 6 else "WRONG the rate stays low"); return
            else: return super().say(what)
            self.log(f"told: {what}")
        def junk(self):
            """Transfers a stick would never send: lengths that lie, parts
            that are cut, descriptors of nothing."""
            r = random.Random(3)
            for i in range(2000):
                b = bytearray(os.urandom(r.choice([0, 1, 23, 24, 25, 60, 200, 1000, 4000])))
                if len(b) >= 24: b[:4] = le32(r.choice([0, 1, 9, 24, 100, 0x3FFF, len(b), len(b) + 1]) | r.randrange(16) << 16 | r.randrange(4) << 24 | r.randrange(8) << 26)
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

    class Ac(Stick):
        """A chip whose program runs on a "3081"."""
        def fresh(self):
            super().fresh()
            self.page, self.memory, self.shared, self.owed, self.told = b"", {}, {}, None, 0
            self.poke(0x1700, 4, 1 << 29); self.poke(0x100, 1, 0xEA)
            # Until it is thrown out it is a CD with drivers for another system.
            self.cd = chip.get("cd") and not getattr(self, "thrown", False)
            if self.cd: self.ids = (0x0BDA, 0x1A2B)
        def descriptor(self, kind, index):
            d = super().descriptor(kind, index)
            if self.cd and kind == 2: d = d[:14] + b"\x08\x06\x50" + d[17:]
            if self.cd and kind == 1: d = d[:4] + bytes(3) + d[7:]
            return d
        def one(self, kind, id, body):
            if self.cd and kind == 101 and not body[0] & 0x80:
                self.put(101, body[:10], id)
                b = body[10:]
                if len(b) != 31 or b[:4] != b"USBC": return self.log("WRONG command for a CD")
                was = getattr(self, "thrown", False)
                want, cdb, bad = struct.unpack("<I", b[8:12])[0], b[15:31], 0
                if cdb[0] == 0x12: self.queue.append((b"\x05\x80\0\x02\x1f\0\0\0Realtek Driver Storage  1.00").ljust(want, b"\0")[:want])
                elif cdb[0] == 0x1B and cdb[4] & 3 == 2: self.thrown = True
                elif want: self.queue.append(bytes(want)); bad = 1
                else: bad = 1
                self.queue.append(b"USBS" + b[4:8] + bytes(4) + bytes([bad]))
                self.give()
                if getattr(self, "thrown", False) and not was:
                    self.log("the CD is thrown out")
                    threading.Timer(0.5, lambda: (self.put(2, b""), time.sleep(0.5), self.plug())).start()
            else: super().one(kind, id, body)

        def settle(self, r, first):
            """What is always on wants its first byte again."""
            if r == 0x4E0:
                if self.owed != first: self.log("WRONG byte written again")
                self.owed = None
            elif self.owed is not None: self.log(f"WRONG {r:x} before 4e0"); self.owed = None
            elif r <= 0xFF or 0x1000 <= r <= 0x10FF: self.owed = first
        def reading(self, r, n):
            late = chip["file"] == "rtw8822c_fw.bin"
            for i, at in enumerate((0x3C00, 0x4C00) if late else (0x2800, 0x2C00)):
                if at <= r < at + 0x400: self.poke(r & ~3, 4, self.rf[i].get((r - at) // 4, 0))
            v = self.peek(r, n)
            self.settle(r, v & 255)
            return v
        def writing(self, r, b):
            self.settle(r, b[0])
            late, on = chip["file"] == "rtw8822c_fw.bin", self.mem[0x1D] & 1 and self.mem[3] & 4
            has = lambda x: r <= x < r + len(b)
            self.mem[r:r + len(b)] = b
            self.mem[5] &= ~3; self.mem[0x208] &= ~1
            if r == 0x30 and len(b) == 4 and not b[3] & 0x80:
                self.mem[0x30], self.mem[0x33] = self.fuse[self.peek(0x31, 2) & 0x3FF], b[3] | 0x80
            if has(0x205): self.mem[0x205] &= 0x7F
            if has(0x120B) and self.mem[0x120B] & 0x80: self.move(self.peek(0x1208), on)
            if self.mem[0x1D] & 1 and self.mem[3] & 4 and not on and self.mem[0x81] & 0x40: self.awake()
            if r == 0x1700:
                v = self.peek(r)
                if v >> 16 == 0x800F: self.poke(0x1708, 4, self.shared.get(v & 0xFFFF, 0))
                elif v >> 16 == 0xC00F: self.shared[v & 0xFFFF] = self.peek(0x1704)
                else: self.log("WRONG shared register")
                self.mem[0x1703] |= 0x20
            for i, at in enumerate((0x1808, 0x4108) if late else (0xC90, 0xE90)):
                if r == at: self.rf[i][self.peek(r) >> 20 & 0xFF] = self.peek(r) & 0xFFFFF
            for i, at in enumerate((0x3C00, 0x4C00) if late else ()):
                if at <= r < at + 0x400: self.rf[i][(r - at) // 4] = self.peek(r & ~3) & 0xFFFFF
            if has(0x22F) and self.runs and self.mem[0x22F] & 0x80:
                pages = sum(self.peek(a, 2) for a in range(0x230, 0x244, 4))
                if pages != chip["pages"]: self.log(f"WRONG pages: {pages}")
            if r in (0x1D0, 0x1D4, 0x1D8, 0x1DC) and self.runs:
                v = self.peek(r)
                if (r - 0x1D0) // 4 != self.told % 4: self.log("WRONG box")
                self.told += 1
                if v & 0xFF == 0x40: self.log(f"rates for it: {v >> 16 & 31}, {self.peek(r + 0x20):x}")
        def move(self, v, on):
            """From the memory for frames to where the program runs."""
            n, to = v & 0x3FFFF, self.peek(0x1204)
            if on or self.peek(0x1200) != 0x18780030 or n > len(self.page): self.log("WRONG move of its program")
            if not v & 1 << 24: self.memory[to], self.part = b"", to
            if to != self.part + len(self.memory[self.part]): self.log("WRONG place of its program")
            self.memory[self.part] += self.page[:n]
            self.poke(0x1208, 4, v & 0x03FFFFFF)
        def awake(self):
            p, at, whole = self.program, 64, {}
            words = struct.unpack("<16I", p[:64])
            for a, n in ((8, 9), (15, 12), (14, 13))[:3 if p[0x18] & 0x10 else 2]:
                whole[words[a] & 0x7FFFFFFF] = p[at:at + words[n] + 8]
                at += words[n] + 8
            if self.memory != whole or at != len(p) or self.mem[0x80] != 0x78: return self.log("WRONG program")
            self.runs, self.mem[0x81], self.mem[0x1A0] = True, self.mem[0x81] | 0xC0, 0x19
            self.log(f"program starts, {len(p)} bytes")
        def channel(self): return self.rf[0].get(0x18, 0) & 0xFF
        def heard(self, ap, slow):
            s, v = bytearray(32), ap.signal + 110
            if slow and chip["file"] == "rtw8821c_fw.bin":
                # 22 for the first step of its amplifier, 2 for each of the next.
                s[13] = 5 << 5 | min(31, (-40 - ap.signal) // 2)
            else: s[1] = s[2] = v
            return s
        def frames(self, b, ep=2):
            d = struct.unpack("<12I", b[:48])
            s = 0
            for v in struct.unpack("<24H", b[:48])[:24 if chip["file"] == "rtw8822c_fw.bin" else 16]: s ^= v
            f, queue, data = b[48:], d[1] >> 8 & 31, len(b) > 48 and b[48] & 0x4C == 8
            if s or d[0] >> 16 & 255 != (0 if queue == 19 else 48) or d[0] & 0xFFFF != len(f): return self.log("WRONG descriptor")
            if queue == 16:
                if ep != 2 or self.runs: self.log("WRONG page")
                self.page = f
                self.mem[0x205] |= 0x80
            elif not self.runs: self.log("WRONG frame before its program runs")
            elif queue == 19:
                what = f[2]
                self.log(f"message {what:x}")
                if ep != 2 or len(f) != 32 or f[:2] != b"\x01\xff": self.log("WRONG message")
                if what == 0x0E: self.poke(0x2D9C, 1, 0xAA); self.rf[0][8] = 0xABCDE
            else:
                if queue != (0 if data and f[4:10] == self.mem[0x618:0x61E] else 0x12): self.log(f"WRONG queue {queue}")
                to = self.peek(0x10C, 2) >> (12 if queue else 8) & 3
                if ep - 2 != {3: 0, 2: 1, 1: 2}.get(to): self.log(f"WRONG pipe {ep} for queue {queue}")
                self.air.up(f, self.channel())
    return (Ac if "wiring" in chip else Stick)(folder, f"build/wifi/{chip['file']}")
