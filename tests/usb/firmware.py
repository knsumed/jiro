"""Bluetooth adapters that do nothing before they have their firmware, for
devices.py. Each asks for it as its maker's do, and compares every byte with
the file of build/bluetooth; then it is an adapter as any other
(bluetooth.py). Written from the same sources as jinxed/src/bt/firmware."""
import os, random, struct

FILES = os.path.join(os.path.dirname(__file__), "../../build/bluetooth")
def file(name): return open(f"{FILES}/{name}", "rb").read()

class Maker:
    """`event` and `data` send by the endpoint for events, or for data."""
    def __init__(self, event, data, log):
        self.event, self.data, self.log = event, data, log
        self.ready, self.got = False, b""

    def answer(self, op, b, how=None): (how or self.event)(struct.pack("<BBBH", 0x0E, 3 + len(b), 1, op) + b)

    def whole(self, name, want):
        good = self.got == want
        self.log(f"{name}: {len(self.got)} bytes, " + ("as they should be" if good else f"not the {len(want)} it needs"))
        return good

    def command(self, op, p): pass
    def bulk(self, b): pass
    def request(self, typ, req, value, index, length, b): return None

class Intel(Maker):
    """AX200, that answers the old way, and AX211, that answers the new way
    and has the other signature."""
    name, version, head = "ibt-20-1-3", bytes([0, 0x37, 0x14, 1, 6, 3, 7, 8, 21, 0]), 644
    def __init__(self, *a):
        super().__init__(*a)
        self.parts, self.running, self.ddc, self.wire = {}, False, b"", b""

    def command(self, op, p):
        if self.running and op == 0xFC8B:
            self.ddc += p
            if self.ddc == file(self.name + ".ddc"):
                self.log(self.name + ".ddc: as it should be")
                self.ready = True
            return self.answer(op, b"\0")
        if op == 0xFC05: self.answer(op, self.version)
        elif op == 0xFC0D: self.answer(op, bytes([0, 0, 0, 0, 0, 1, 1] + [0] * 5 + [1, 2, 3, 4, 5, 6] + [0] * 5))
        elif op == 0xFC01:
            assert p[:4] == b"\0\0\0\1"
            self.log(f"starts at {struct.unpack('<I', p[4:])[0]:#x}")
            self.running = True
            self.event(b"\xff\x02\x02\0")

    def bulk(self, b):
        # A UHCI brings it a packet at a time.
        self.wire += b
        if len(self.wire) < 3 or len(self.wire) < 3 + self.wire[2]: return
        b, self.wire = self.wire, b""
        op, n, kind = struct.unpack("<HBB", b[:4])
        assert op == 0xFC09 and n == len(b) - 3 and n < 254
        self.parts[kind] = self.parts.get(kind, b"") + b[4:]
        self.answer(op, b"\0", self.data)
        want = file(self.name + ".sfi")
        if kind == 1 and len(self.parts[1]) == len(want) - self.head:
            h = self.head - 320
            signs = (want[:128], want[388:644], want[128:384]) if h < 644 else (want[h:h + 128], want[h + 224:h + 320], want[h + 128:h + 224])
            self.got = self.parts[1]
            good = self.whole(self.name + ".sfi", want[self.head:]) and (self.parts[0], self.parts[2], self.parts[3]) == signs
            self.event(bytes([0xFF, 5, 6, not good, 9, 0xFC, 0]))

class Intel2(Intel):
    name, head = "ibt-0040-0041", 964
    version = bytes([0, 0x10, 4]) + struct.pack("<I", 0x400) + bytes([0x11, 4]) + struct.pack("<I", 0x410) + bytes([0x12, 4]) + struct.pack("<I", 0x173700) \
        + bytes([0x1C, 1, 1, 0x2E, 1, 0, 0x2F, 1, 1])

class Newer(Intel):
    """One whose file is not there."""
    version = bytes([0, 0x37, 0x14, 1, 6, 9, 7, 8, 21, 0])

class Realtek(Maker):
    """RTL8761BU, ROM version 1; its patch ends with the file's version."""
    refuses = None
    def command(self, op, p):
        if op == 0x1001: return self.answer(op, struct.pack("<BBHBHH", 0, 10, 0xB, 10, 0x5D, 0x8761))
        if op == 0xFC6D: return self.answer(op, b"\0\1")
        if op != 0xFC20: return self.answer(op, b"\0")
        self.pieces = getattr(self, "pieces", 0) + 1
        if self.pieces == self.refuses: return self.answer(op, b"\x12")
        n = self.pieces - 1
        assert p[0] & 0x7F == (n and (n - 1) % 127 + 1)
        self.got += p[1:]
        if p[0] & 0x80:
            f = file("rtl8761bu_fw.bin")
            n = struct.unpack("<H", f[12:14])[0]
            i = struct.unpack(f"<{n}H", f[14:14 + 2 * n]).index(2)
            size, at = struct.unpack("<H", f[14 + 2 * (n + i):][:2])[0], struct.unpack("<I", f[14 + 4 * (n + i):][:4])[0]
            self.ready = self.whole("rtl8761bu_fw.bin", f[at:at + size - 4] + f[8:12] + file("rtl8761bu_config.bin"))
        self.answer(op, b"\0" + p[:1])

class Refuse(Realtek): refuses = 5

class MediaTek(Maker):
    """MT7921."""
    def __init__(self, *a):
        super().__init__(*a)
        self.registers, self.said, self.asked = {}, b"", 0

    def command(self, op, p):
        if op != 0xFC6F: return
        assert p[0] == 1 and struct.unpack("<H", p[2:4])[0] == len(p) - 4
        what, flag, data = p[1], p[4], p[5:]
        f = file("BT_RAM_CODE_MT7961_1_2_hdr.bin")
        if what == 1 and flag == 0:
            self.asked += 1
            flag = 1 if self.asked == 1 else 0
        elif what == 1: self.got += data
        elif what == 6:
            want = b""
            for i in range(struct.unpack("<I", f[44:48])[0]):
                at, size = struct.unpack("<I", f[100 + 64 * i:][:4])[0], struct.unpack("<I", f[112 + 64 * i:][:4])[0]
                want += f[at:at + size]
            self.ready = self.whole("BT_RAM_CODE_MT7961_1_2_hdr.bin", want)
        self.said = bytes([0xE4, 5, 2, what, 1, 0, flag])

    def request(self, typ, req, value, index, length, b):
        r = value << 16 | index
        if (typ, req) == (0xC0, 0x63): return struct.pack("<I", {0x70010200: 0x7961, 0x80021004: 1}.get(r, 0))
        if (typ, req) == (0xDE, 1): return struct.pack("<I", 0x100 if r == 0x70002510 else self.registers.get(r, 0))
        if (typ, req) == (0x5E, 2): self.registers[r] = struct.unpack("<I", b)[0]
        elif (typ, req) == (0xC0, 1): b, self.said = self.said, b""; return b
        else: return None
        return b""

class Atheros(Maker):
    """QCA6174."""
    def command(self, op, p):
        if op == 0x1001: self.answer(op, struct.pack("<BBHBHH", 0, 7, 0, 7, 29, 0))
        else: self.answer(op, b"\0")

    def request(self, typ, req, value, index, length, b):
        if (typ, req) == (0xC0, 9): return struct.pack("<IIBBH8x", 0x302, 0x111, 1, 0, 0)
        if (typ, req) == (0xC0, 5): return b"\0"
        if (typ, req) != (0x40, 1): return None
        self.bulk(b)
        return b""

    def bulk(self, b):
        self.got += b
        want = file("rampatch_usb_00000302.bin") + file("nvm_usb_00000302.bin")
        if len(self.got) >= len(want): self.ready = self.whole("rampatch_usb_00000302.bin", want)

class Wild(Maker):
    """Says anything, at any time."""
    def __init__(self, *a):
        super().__init__(*a)
        self.random = random.Random(56)

    def some(self):
        b = self.random.randbytes(self.random.randrange(1, 90))
        self.event(b)
        self.event(bytes([0xFF, len(b)]) + b)

    def command(self, op, p):
        self.some()
        self.answer(op, b"\0" + self.random.randbytes(self.random.randrange(40)))

    def bulk(self, b): self.some()
    def request(self, typ, req, value, index, length, b): return self.random.randbytes(length) if self.random.random() < 0.7 else None

MAKERS = {"intel": Intel, "intel2": Intel2, "newer": Newer, "realtek": Realtek, "refuse": Refuse, "mediatek": MediaTek, "atheros": Atheros, "wild": Wild}
IDS = {"intel": (0x8087, 0x0029), "intel2": (0x8087, 0x0033), "newer": (0x8087, 0x0029),
       "realtek": (0x0BDA, 0x8771), "refuse": (0x0BDA, 0x8771),
       "mediatek": (0x0E8D, 0x7961), "atheros": (0x0CF3, 0xE300), "wild": (0x8087, 0x0032)}
