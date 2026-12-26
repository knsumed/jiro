#!/usr/bin/env python3
"""USB input devices QEMU has none of, for tools/test-boot.sh: gamepads, a
keyboard that sends one bit a key, media keys, a mouse with five buttons and
two wheels, a touch screen, a Precision touchpad, and two keyboards that do not
answer. Each is behind a socket that QEMU's `usb-redir`
connects to (the usbredir protocol, 0.7, with the extensions it
wants on xHCI: packet sizes, ids of 64 bits, long transfers). "dongle" is a
Bluetooth adapter, with devices around it: bluetooth.py says what it is told.
"ax179", "ax772" and "r8153" are Ethernet adapters, with wifi.py's small
network at the other end of the cable.

  devices.py FOLDER NAME...   listens on FOLDER/NAME.sock for each device;
      a line "NAME=HEX" added to FOLDER/say makes it send that report (from
      its second interface with "NAME:2=HEX"), "NAME=gone" unplugs it and
      "NAME=back" plugs it in again. "ptp" does what fingers do instead:
      "ptp=WHAT", WHAT as in Pad.say. What is written to it (a keyboard's
      lights), and the requests it does not answer, go to FOLDER/NAME.log.
  devices.py type TEXT        prints the reports of "keys" that type TEXT and
      Enter, as words for test-boot.sh's send.
"""
import os, queue, socket, struct, sys, threading, time
import bluetooth, firmware, wifi

def h(s): return bytes.fromhex(s)

# A gamepad as most HID ones are: two sticks, a hat, 12 buttons; report 1.
PAD = h("05010905a1018501" "0901a10009300931093209351500 26ff00 75089504 8102c0"
        "0939 1500 2507 3500 463b01 6514 7504 9501 8142"
        "0509 1901 290c 1500 2501 7501 950c 8102 c0")
# Keys as a set of bits, after the modifiers; the lights are report 1.
NKRO = h("05010906a1018501" "050719e029e71500250175019508 8102"
         "190029671500250175019568 8102" "0508190129039503 9102 95059101 c0")
# Media keys: one usage at a time, report 2; and a volume wheel's bits, 3.
MEDIA = h("050c0901a1018502 1500 269c02 1900 2a9c02 7510 9501 8100 c0")
# 5 buttons, X and Y in 16 bits, a wheel, and a wheel sideways.
MOUSE = h("05010902a1010901a100" "0509190129051500250195057501 8102 95017503 8101"
          "0501 0930 0931 160180 26ff7f 7510 9502 8106" "0938 1581 257f 7508 9501 8106"
          "050c 0a3802 9501 8106 c0c0")
# One finger: on the glass, and where.
TOUCH = h("050d0904a1010922a102" "0942 1500 2501 7501 9501 8102 95078103"
          "0501 0930 150026ff0f 7510 9501 8102 0931 8102 c0c0")

# A Precision touchpad, 101 by 70 mm, as Microsoft's sample descriptor for
# them has it ("Windows Precision Touchpad Collection"), with two fingers: a
# mouse (report 5) until the host asks for the fingers (1) with feature 3.
PTP = h("050d0905a10185010922a10215002501094709429502750181029501750225020951810275019504"
        "81030501150026ff0f7510550e6513093035004690019501810246130109318102c0050d0922a102"
        "1500250109470942950275018102950175022502095181027501950481030501150026ff0f751055"
        "0e6513093035004690019501810246130109318102c0550c66011047ffff000027ffff0000751095"
        "01050d095681020954257f9501750881020509090109020903250175019503810295058103050d85"
        "020955095975049502250fb1020600ff850809c5150026ff007508960001b102c0050d090ea10185"
        "030922a10209521500250a75089501b102c00922a100850609570958750195022501b1029506b103"
        "c0c005010902a10185050901a1000509190129022501750195028102950681030501093009317510"
        "9502250a8106c0c0")

# Class, subclass, protocol, report descriptor (None: not HID), packet size.
FACES = {
    "xbox": (0x045E, 0x028E, "Controller", [(0xFF, 0x5D, 0x01, None, 32)]),
    "pad": (0x0079, 0x0011, "Test Gamepad", [(3, 0, 0, PAD, 64)]),
    "keys": (0x1209, 0x0001, "Keyboard", [(3, 1, 1, NKRO, 32), (3, 0, 0, MEDIA, 8)]),
    "mouse": (0x1209, 0x0002, "Mouse", [(3, 1, 2, MOUSE, 8)]),
    "touch": (0x1209, 0x0003, "Screen", [(3, 0, 0, TOUCH, 64)]),
    "ptp": (0x1209, 0x0007, "Touchpad", [(3, 0, 0, PTP, 64)]),
    # One that does not answer when told its lights; one that says nothing
    # at all once configured.
    "deaf": (0x1209, 0x0004, "Deaf", [(3, 1, 1, NKRO, 32)]),
    "mute": (0x1209, 0x0005, "Mute", [(3, 1, 1, NKRO, 32)] * 4),
    "ax179": (0x0B95, 0x1790, "AX88179", [(0xFF, 0xFF, 0, None, 8)]),
    "ax772": (0x0B95, 0x772B, "AX88772B", [(0xFF, 0xFF, 0, None, 8)]),
    "r8153": (0x0BDA, 0x8153, "USB 10/100/1000 LAN", [(0xFF, 0xFF, 0, None, 2)]),
    "dongle": (0x1209, 0x0006, "Radio", [(0xE0, 1, 1, None, 16)]),
    # Others that want their firmware first.
    **{n: (*ids, "Radio", [(0xE0, 1, 1, None, 16)]) for n, ids in firmware.IDS.items()},
}

class Device(threading.Thread):
    def __init__(self, folder, name):
        super().__init__(daemon=True)
        self.name, self.log = name, open(f"{folder}/{name}.log", "w", buffering=1)
        self.vendor, self.product, self.text, self.faces = FACES[name]
        path = f"{folder}/{name}.sock"
        if os.path.exists(path): os.unlink(path)
        self.server = socket.socket(socket.AF_UNIX)
        self.server.bind(path)
        self.server.listen(1)
        self.sock, self.lock, self.configured = None, threading.Lock(), False

    def put(self, kind, body, id=0):
        with self.lock:
            if self.sock: self.sock.sendall(struct.pack("<IIQ" if kind else "<III", kind, len(body), id) + body)

    def descriptor(self, kind, index):
        if kind == 1:
            return struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x200, 0, 0, 0, 64, self.vendor, self.product, 0x0114, 1, 2, 0, 1)
        if kind == 2:
            out = b""
            for i, (c, s, p, hid, mps) in enumerate(self.faces):
                out += struct.pack("<BBBBBBBBB", 9, 4, i, 0, 1, c, s, p, 0)
                if hid: out += struct.pack("<BBHBBBH", 9, 0x21, 0x111, 0, 1, 0x22, len(hid))
                else: out += h("112100010125811400000000130208 0000".replace(" ", ""))
                out += struct.pack("<BBBBHB", 7, 5, 0x81 + i, 3, mps, 4)
            return struct.pack("<BBHBBBBB", 9, 2, 9 + len(out), len(self.faces), 1, 0, 0x80, 50) + out
        if kind == 3:
            text = {0: "\u0409", 1: "arcane tests", 2: self.text}.get(index)
            if text: return struct.pack("<BB", 2 + 2 * len(text), 3) + text.encode("utf-16-le")
        return None

    def control(self, id, body):
        ep, req, typ, _, value, index, length = struct.unpack("<BBBBHHH", body[:10])
        data, answer, status = body[10:], b"", 0
        if self.name == "mute" and self.configured or self.name == "deaf" and (typ, req) == (0x21, 9):
            self.log.write(f"no answer to {typ:02x} {req:02x}\n")
            return
        if typ & 0x80 and req == 6:
            if typ == 0x81: answer = self.faces[index][3] if value >> 8 == 0x22 and index < len(self.faces) else None
            else: answer = self.descriptor(value >> 8, value & 0xFF)
        elif typ == 0x21 and req in (9, 10, 11):
            if req == 9: self.log.write(f"report {value & 0xFF}: {data.hex()}\n")
        else: answer = None
        if answer is None: answer, status = b"", 4
        answer = answer[:length]
        done = len(answer) if typ & 0x80 else len(data)
        self.put(100, struct.pack("<BBBBHHH", ep, req, typ, status, value, index, done) + answer, id)

    def plug(self):
        self.configured = False
        n = len(self.faces)
        pad = lambda b, fill=0: bytes(b) + bytes([fill]) * (32 - len(b))
        self.put(4, struct.pack("<I", n) + pad(range(n)) + b"".join(pad([f[k] for f in self.faces]) for k in range(3)))
        types, every, face, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        types[0] = types[16] = 0
        for i in range(n): types[17 + i], every[17 + i], face[17 + i], mps[17 + i] = 3, 4, i, self.faces[i][4]
        self.put(5, bytes(types + every + face) + struct.pack("<32H", *mps))
        self.put(1, struct.pack("<BBBBHH", 1, 0, 0, 0, self.vendor, self.product))

    def configure(self, n): pass
    def setting(self, n): pass

    def run(self):
        while True:
            sock, _ = self.server.accept()
            self.sock = sock
            self.put(0, b"arcane tests".ljust(64, b"\0") + struct.pack("<I", 0x70))
            self.plug()
            try:
                # Its greeting still has the short ids.
                self.read(struct.unpack("<III", self.read(12))[1])
                while True:
                    kind, length, id = struct.unpack("<IIQ", self.read(16))
                    body = self.read(length)
                    if kind == 6:
                        self.configured = True
                        self.configure(body[0])
                        self.put(8, bytes([0, body[0]]), id)
                    elif kind == 9 and hasattr(self, "set"): self.put(11, bytes([0, body[0], body[1]]) if self.set(body[0], body[1]) else bytes([4, body[0], 0]), id)
                    elif kind in (12, 13):
                        (self.iso.add if kind == 12 else self.iso.discard)(body[0])
                        self.put(14, bytes([0, body[0]]), id)
                    elif kind == 102: self.spoken(body[4:])
                    elif kind == 9:
                        self.setting(body[1])
                        self.put(11, bytes([0, body[0], body[1]]), id)
                    elif kind in (15, 16):
                        if hasattr(self, "polled"): self.polled.set() if kind == 15 else self.polled.clear()
                        if kind == 16: self.log.write("QEMU listens no more, for now\n")
                        self.put(17, bytes([0, body[0]]), id)
                    elif kind == 100: self.control(id, body)
                    elif kind == 101: self.bulk(id, body)
                    elif kind == 21 and hasattr(self, "cancel"): self.cancel(id)
                    elif kind == 103:
                        self.log.write(f"out {body[4:].hex()}\n")
                        self.put(103, body[:4], id)
            except (EOFError, OSError):
                self.sock = None

    def read(self, n):
        out = b""
        while len(out) < n:
            more = self.sock.recv(n - len(out))
            if not more: raise EOFError
            out += more
        return out

    def say(self, face, what):
        if what == "gone": self.put(2, b"")
        elif what == "back": self.plug()
        else:
            data = h(what)
            self.put(103, struct.pack("<BBH", 0x81 + face, 0, len(data)) + data)

class Pad(Device):
    """A touchpad: it counts what it is told of its settings, and moves."""
    fingers = clock = 0

    def control(self, id, body):
        # Feature report 3, the input mode; 6, which of its parts are on.
        typ, req, value = body[2], body[1], struct.unpack("<H", body[4:6])[0]
        if (typ, req, value) == (0x21, 9, 0x303): self.fingers = body[11:12] == b"\3"
        super().control(id, body)

    def frame(self, at, button=0):
        """The places of its fingers, in mm; those that are lifted have to be
        told of once more."""
        b = b"\1"
        for i in range(2):
            on = i < len(at)
            x, y = at[i] if on else self.last[i] if i < len(self.last) else (0, 0)
            b += struct.pack("<BHH", i << 2 | (3 if on else 1), int(x * 4095 / 101.6), int(y * 4095 / 69.85))
        n = max(len(at), len(self.last))
        self.last = at
        self.clock = self.clock + 100 & 0xFFFF
        if self.fingers: super().say(0, (b + struct.pack("<HBB", self.clock, n, button)).hex())
        time.sleep(0.01)

    last = []

    def say(self, face, what):
        """tap:N, press:N (N fingers), move:X:Y, scroll:X:Y and drag:X:Y (mm,
        after a tap), all from the middle of the pad."""
        if what in ("gone", "back"):
            self.fingers = 0
            return super().say(face, what)
        what, *n = what.split(":")
        n = [int(v) for v in n]
        fingers = {"move": 1, "drag": 1, "scroll": 2}.get(what) or n[0]
        at = lambda k=0: [(40 + 15 * i + n[0] * k / 40, 35 + n[1] * k / 40) for i in range(fingers)] if len(n) == 2 else [(40 + 15 * i, 35) for i in range(fingers)]
        if what == "drag":
            for _ in range(4): self.frame(at())
            self.frame([])
            time.sleep(0.05)
        for k in range(41 if len(n) == 2 else 4): self.frame(at(k), what == "press")
        self.frame([])

class Dongle(Device):
    """Commands on endpoint 0, events on 81, data on 82 and 02, voice on 83
    and 03, in the settings of table 2.1 of volume 4, part B."""
    VOICE = [0, 9, 17, 25, 33, 49, 63]
    def __init__(self, folder, name):
        super().__init__(folder, name)
        self.maker = None
        born = time.monotonic()
        self.radio = bluetooth.Radio(self.event, self.data, lambda text: self.log.write(f"{time.monotonic() - born:7.2f} {text}\n"))
        self.asked, self.ready, self.turn, self.wire = [], [], threading.RLock(), threading.RLock()
        # Its USB side answers at once, however long the devices think.
        self.told, self.events, self.polled = queue.Queue(), queue.Queue(), threading.Event()
        self.setting, self.iso, self.piece, self.heard, self.debt = 0, set(), b"", b"", 0
        for work in (self.time, self.work, self.pump, self.voice): threading.Thread(target=work, daemon=True).start()

    def work(self):
        while True:
            do, b = self.told.get()
            with self.turn: do(b)

    def command(self, b):
        if self.maker and not self.maker.ready: self.maker.command(struct.unpack("<H", b[:2])[0], b[3:])
        else: self.radio.command(b)

    def acl(self, b):
        if self.maker and not self.maker.ready: self.maker.bulk(b)
        else: self.radio.acl(b)

    def pump(self):
        """Events, no faster than a slow controller takes them: QEMU throws
        away what waits too long, or comes before it listens, which no wire
        does."""
        while True:
            b = self.events.get()
            self.polled.wait()
            if callable(b):
                b = b()
                b = struct.pack("<BBH", 0x81, 0, len(b)) + b
            self.put(103, b)
            time.sleep(0.012)

    def time(self):
        while True:
            time.sleep(0.5)
            with self.turn: self.radio.tick()

    def descriptor(self, kind, index):
        if kind != 2: return super().descriptor(kind, index)
        ends = b"".join(struct.pack("<BBBBHB", 7, 5, *e) for e in ((0x81, 3, 16, 1), (0x82, 2, 64, 0), (0x02, 2, 64, 0)))
        calls = b"".join(struct.pack("<BBBBBBBBB", 9, 4, 1, n, 2, 0xE0, 1, 1, 0)
                         + struct.pack("<BBBBHB", 7, 5, 0x83, 1, size, 1) + struct.pack("<BBBBHB", 7, 5, 3, 1, size, 1) for n, size in enumerate(self.VOICE))
        out = struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 3, 0xE0, 1, 1, 0) + ends + calls
        return struct.pack("<BBHBBBBB", 9, 2, 9 + len(out), 2, 1, 0, 0x80, 50) + out

    def plug(self):
        with self.wire: self.asked, self.ready = [], []
        self.polled.clear()
        with self.turn:
            for q in (self.told, self.events):
                while not q.empty(): q.get()
            self.radio.reset()
            # Without power it forgets it.
            if self.name in firmware.MAKERS: self.maker = firmware.MAKERS[self.name](self.event, self.data, self.radio.log)
        pad = lambda b: bytes(b) + bytes(32 - len(b))
        self.put(4, struct.pack("<I", 2) + pad([0, 1]) + pad([0xE0] * 2) + pad([1] * 2) + pad([1] * 2))
        self.setting, self.iso = 0, set()
        self.ends()
        self.put(1, struct.pack("<BBBBHH", 1, 0xE0, 1, 1, self.vendor, self.product))

    def ends(self):
        types, every, face, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        types[0] = types[16] = 0
        types[17], every[17], mps[17] = 3, 1, 16
        for i in (2, 18): types[i], mps[i] = 2, 64
        for i in (3, 19): types[i], every[i], face[i], mps[i] = 1, 1, 1, self.VOICE[self.setting]
        self.put(5, bytes(types + every + face) + struct.pack("<32H", *mps))

    def set(self, face, setting):
        if face != 1 or setting >= len(self.VOICE): return False
        self.log.write(f"voice: setting {setting}\n")
        self.setting, self.piece, self.heard, self.debt = setting, b"", b"", 0
        self.ends()
        return True

    def voice(self):
        """Every millisecond a packet of what the microphone hears."""
        next = time.monotonic()
        while True:
            next = max(next + 0.001, time.monotonic() - 1)
            time.sleep(max(next - time.monotonic(), 0))
            h, size = self.radio.voice(), self.VOICE[self.setting]
            if not size or 0x83 not in self.iso: continue
            link = h and h.link
            if link:
                self.debt += 8 if link[1] else 16
                n = 60 if size == 63 else size * 3 - 3
                if not self.piece and self.debt >= n:
                    self.debt -= n
                    self.piece = struct.pack("<HB", link[0], n) + h.voice(n)
            b, self.piece = self.piece[:size], self.piece[size:]
            self.put(102, struct.pack("<BBH", 0x83, 0, len(b)) + b)

    def spoken(self, b):
        """A packet for it came: pieces begin with one."""
        h, size = self.radio.voice(), self.VOICE[self.setting]
        if len(b) > size: self.log.write(f"voice: {len(b)} bytes in a packet of {size}\n")
        self.heard += b
        if len(self.heard) < 3 or len(self.heard) < 3 + self.heard[2]: return
        handle, n = struct.unpack("<HB", self.heard[:3])
        piece, self.heard = self.heard[3:], b""
        link = h and h.link
        if not link: return
        if handle != link[0] or len(piece) != n or n != (60 if size == 63 else size * 3 - 3): return self.log.write(f"voice: a wrong piece {handle:x} {n} {len(piece)}\n")
        h.played(piece)

    def event(self, b):
        # In packets of the endpoint, as an adapter does.
        # One that is a function is made when its turn comes.
        if callable(b): return self.events.put(b)
        for i in range(0, len(b), 16): self.events.put(struct.pack("<BBH", 0x81, 0, len(b[i:i + 16])) + b[i:i + 16])

    def data(self, b):
        with self.wire:
            self.ready += [b[i:i + 64] for i in range(0, len(b), 64)]
            self.flow()

    def flow(self):
        while self.asked and self.ready:
            (id, head), b = self.asked.pop(0), self.ready.pop(0)
            self.put(101, struct.pack("<BBHIH", head[0], 0, len(b), head[3], 0) + b, id)

    def bulk(self, id, body):
        head = struct.unpack("<BBHIH", body[:10])
        if head[0] & 0x80:
            with self.wire:
                self.asked.append((id, head))
                return self.flow()
        self.put(101, body[:10], id)
        self.told.put((self.acl, body[10:]))

    def cancel(self, id):
        with self.wire:
            for a in [a for a in self.asked if a[0] == id]:
                self.asked.remove(a)
                self.put(101, struct.pack("<BBHIH", a[1][0], 1, 0, a[1][3], 0), id)

    def control(self, id, body):
        if body[2] >> 5 & 3 == 2 and self.maker:
            _, req, typ, _, value, index, length = struct.unpack("<BBBBHHH", body[:10])
            with self.turn: b = self.maker.request(typ, req, value, index, length, body[10:])
            n = len(b or b"") if typ & 0x80 else len(body) - 10
            return self.put(100, body[:3] + (b"\4" if b is None else b"\0") + body[4:8] + struct.pack("<H", n) + (b or b""), id)
        if body[2] != 0x20: return super().control(id, body)
        self.put(100, body[:3] + b"\0" + body[4:10], id)
        self.told.put((self.command, body[10:]))

    def say(self, face, what):
        if what in ("gone", "back"): return super().say(face, what)
        with self.turn: self.radio.say(what)

class Adapter(Device):
    """An Ethernet adapter: data on 82 and 03. ASIX's have the registers that
    OpenBSD's and FreeBSD's drivers know; Realtek's has its maker's language in
    configuration 1, which it only counts, and CDC ECM in 2. "=out" and "=in"
    pull its cable and put it back; what it is told out of turn is WRONG."""
    MAC = h("02a51c010203")

    def __init__(self, folder, name):
        super().__init__(folder, name)
        self.turn = threading.RLock()
        self.cable, self.config = True, 1
        self.lan = wifi.Lan(self.log_line, lambda guest, b: self.hear(guest + wifi.GATE + b))
        self.fresh()
        threading.Thread(target=self.time, daemon=True).start()

    def log_line(self, text): self.log.write(text + "\n")

    def fresh(self):
        self.mac, self.two, self.phy = {}, {}, [0] * 32
        self.host_phy, self.sync, self.asked, self.stream, self.frames = False, None, [], b"", []
        self.on = self.name != "r8153" and None

    def time(self):
        while True:
            time.sleep(0.05)
            with self.turn: self.lan.tick()

    def descriptor(self, kind, index):
        ends = lambda n: b"".join(struct.pack("<BBBBHB", 7, 5, *e) for e in ((0x81, 3, 8, 11), (0x82, 2, 512, 0), (3, 2, 512, 0))[-n:])
        if kind == 1: return super().descriptor(1, 0)[:17] + (b"\2" if self.name == "r8153" else b"\1")
        if kind == 3 and index == 3: return struct.pack("<BB", 26, 3) + self.MAC.hex().upper().encode("utf-16-le")
        if kind != 2: return super().descriptor(kind, index)
        own = h("0904000003ffff0000") + ends(3)
        if index == 0: return struct.pack("<BBHBBBBB", 9, 2, 9 + len(own), 1, 1, 0, 0x80, 50) + own
        if index > 1 or self.name != "r8153": return None
        ecm = h("090400000102060000 0524001001 0524060001 0d240f0300000000ea05000000") + ends(3)[:7] + h("0904010000 0a000000 0904010102 0a000000") + ends(2)
        return struct.pack("<BBHBBBBB", 9, 2, 9 + len(ecm), 2, 2, 0, 0x80, 50) + ecm

    def told_of(self):
        """Its interfaces and endpoints, as QEMU wants them after each change."""
        pad = lambda b, fill=0: bytes(b) + bytes([fill]) * (32 - len(b))
        self.put(4, struct.pack("<I", self.config) + (pad([0]) + pad([0xFF]) + pad([0xFF]) + pad([0]) if self.config == 1 else pad([0, 1]) + pad([2, 10]) + pad([6, 0]) + pad([0, 0])))
        types, every, face, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        types[0] = types[16] = 0
        types[17], every[17], mps[17] = 3, 11, 8
        for i in (3, 18): types[i], mps[i], face[i] = 2, 512, self.config - 1
        self.put(5, bytes(types + every + face) + struct.pack("<32H", *mps))

    def plug(self):
        with self.turn: self.fresh()
        self.config = 1
        self.told_of()
        self.put(1, struct.pack("<BBBBHH", 2, 0, 0, 0, self.vendor, self.product))

    def configure(self, n):
        with self.turn:
            self.fresh()
            self.config = max(n, 1)
            self.log_line(f"configuration {n}")
        self.told_of()

    # What it is asked over endpoint 0.
    def link(self): return self.cable and self.phy[0] == 0x1200 and time.monotonic() > self.begun + 1
    def mii(self, at):
        both = self.link()
        return {1: 0x7949 | (0x24 if both else 0), 5: 0x41E1 if both else 0, 10: 0x3800 if both else 0}.get(at, self.phy[at])
    def mii_set(self, at, v):
        self.phy[at] = v & 0x7FFF if at == 0 else v
        if at == 0: self.begun = time.monotonic()
    def medium(self, v):
        right = {"ax179": 0x10F, "ax772": 0x306}[self.name]
        self.log_line(f"medium {v:04x}" if v == right and self.link() else f"WRONG medium {v:04x}")
        self.on = v == right
    def filter(self, v, right): self.log_line("listens" if v == right else f"WRONG filter {v:04x}")

    def vendor_in(self, req, value, index, n):
        if self.name == "ax772":
            if req == 7 and self.host_phy and value == 16: return struct.pack("<H", self.mii(index))
            return {0x19: b"\xe0\x10", 0x13: bytes(6), 0x11: h("150c12"), 0x0B: self.MAC[2 * value - 8:][:2]}.get(req)
        if req == 2 and value == 3: return struct.pack("<H", self.mii(index))
        if req == 1 and index == n: return {0x10: self.MAC, 2: b"\2"}.get(value)
    def vendor_out(self, req, value, index, b):
        if self.name == "ax772":
            if req in (6, 10): self.host_phy = req == 6
            elif req == 8 and self.host_phy: self.mii_set(index, struct.unpack("<H", b)[0])
            elif req == 0x1B: self.medium(value)
            elif req == 0x10 and value: self.filter(value, 0x18A)
            elif req == 0x14 and b != self.MAC: self.log_line("WRONG address")
        elif req == 2: self.mii_set(index, struct.unpack("<H", b)[0])
        elif req == 1 and index != len(b): self.log_line(f"WRONG length for {value:02x}")
        elif req == 1 and value == 0x22: self.medium(struct.unpack("<H", b)[0])
        elif req == 1 and value == 0x0B: self.filter(struct.unpack("<H", b)[0], 0x18A)
        elif req == 1 and value == 0x2E: self.log_line(f"gathers {b.hex()}")

    def control(self, id, body):
        ep, req, typ, _, value, index, length = struct.unpack("<BBBBHHH", body[:10])
        if self.name != "r8153" and typ in (0x40, 0xC0):
            with self.turn: a = self.vendor_in(req, value, index, length) if typ == 0xC0 else self.vendor_out(req, value, index, body[10:]) or b""
            if a is None: self.log_line(f"WRONG request {typ:02x} {req:02x} {value:04x} {index:04x}")
            n = len(a or b"") if typ == 0xC0 else length
            return self.put(100, struct.pack("<BBBBHHH", ep, req, typ, 0 if a is not None else 4, value, index, n) + (a or b""), id)
        if (typ, req) == (0x21, 0x43):
            self.filter(value, 0xE)
            return self.put(100, body[:3] + b"\0" + body[4:10], id)
        super().control(id, body)
    def setting(self, n):
        with self.turn: self.on = self.config == 2 and n == 1

    # Frames.
    def hear(self, frame):
        if not self.on or not self.cable: return
        frame = frame.ljust(60, b"\0")
        self.stream += struct.pack("<HH", len(frame), len(frame) ^ 0xFFFF) + frame + bytes(len(frame) % 2)
        self.frames.append(frame)
        self.flow()
    def flow(self):
        while self.asked and self.frames:
            id, head, n = self.asked.pop(0)
            if self.name == "ax772":
                # A stream: it breaks off wherever a transfer is full.
                b, self.stream = self.stream[:n], self.stream[n:]
                if not self.stream: self.frames = []
            elif self.name == "r8153": b = self.frames.pop(0)
            else:
                b = heads = b""
                while self.frames and len(b) < 2048:
                    f = self.frames.pop(0)
                    b, heads = b + f + bytes(-len(f) % 8), heads + struct.pack("<II", len(f) << 16, 0)
                b += heads + struct.pack("<HH", len(heads) // 4, len(b))
                if len(b) > n: self.log_line("WRONG: no room for what it gathered")
            self.put(101, struct.pack("<BBHIH", head[0], 0, len(b), head[3], 0) + b, id)
    def bulk(self, id, body):
        head = struct.unpack("<BBHIH", body[:10])
        with self.turn:
            if head[0] & 0x80:
                self.asked.append((id, head, head[2]))
                return self.flow()
            self.put(101, body[:10], id)
            b = body[10:]
            if len(b) % 512 == 0: self.log_line("WRONG: the end of a transfer is not seen")
            if self.name == "ax772":
                n, no = struct.unpack("<HH", b[:4])
                good, b = n ^ no == 0xFFFF and n == len(b) - 4, b[4:]
            elif self.name == "ax179":
                n, more = struct.unpack("<II", b[:8])
                good, b = n == len(b) - 8 and more == 0, b[8:]
            else: good = True
            if not good: self.log_line("WRONG header of a frame")
            elif self.on and self.cable and b[6:12] == self.MAC: self.lan.heard(b[6:12], b[:6], struct.unpack(">H", b[12:14])[0], b[14:])
    def cancel(self, id):
        with self.turn:
            for a in [a for a in self.asked if a[0] == id]:
                self.asked.remove(a)
                self.put(101, struct.pack("<BBHIH", a[1][0], 1, 0, a[1][3], 0), id)

    def say(self, face, what):
        if what in ("out", "in"): self.cable, self.begun = what == "in", time.monotonic()
        else: super().say(face, what)

if sys.argv[1] == "type":
    usages = {" ": 0x2C, ".": 0x37, "/": 0x38, "\n": 0x28, "0": 0x27, "^": 0x39}
    for c in sys.argv[2] + "\n":
        u = usages.get(c) or (4 + ord(c) - ord("a") if c.isalpha() else 0x1E + ord(c) - ord("1"))
        print(f"usb:keys=0100{(1 << u).to_bytes(13, 'little').hex()} usb:keys=0100{'00' * 13}", end=" ")
    sys.exit()
folder, names = sys.argv[1], sys.argv[2:]
os.makedirs(folder, exist_ok=True)
open(f"{folder}/say", "w").close()
devices = {n: {"dongle": Dongle, **dict.fromkeys(firmware.IDS, Dongle), "ptp": Pad, "ax179": Adapter, "ax772": Adapter, "r8153": Adapter}.get(n, Device)(folder, n) for n in names}
for d in devices.values(): d.start()
with open(f"{folder}/say") as f:
    while True:
        line = f.readline()
        if not line:
            time.sleep(0.02)
            continue
        name, _, what = line.partition("=")
        name, _, face = name.partition(":")
        devices[name].say(int(face or 1) - 1, what.strip())
