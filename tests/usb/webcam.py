#!/usr/bin/env python3
"""webcam.py iso|bulk|hostile SOCKET: a USB webcam for QEMU's usb-redir device
(headset.py has the protocol, and how to start QEMU).
  iso:     video class 1.1, high speed, YUY2 320x240 and MJPEG 640x480 over an
           isochronous endpoint with settings of 1024 and 3 x 1024 bytes a ms,
           and a microphone (16 kHz, it hears 500 Hz)
  bulk:    video class 1.5, NV12 and MJPEG over a bulk endpoint
  hostile: one bad camera after the other, 5 s each: see BAD; then a good one
The picture is eight bars of colour, each 1/8 wide; the darkest one's place
moves twice a second among the first four. MJPEG has no Huffman tables, as real ones. What it is
asked is printed. The numbers are the USB Video Class specification's."""
import io, socket, struct, sys, time
from headset import *
from PIL import Image

BULK, CANCEL = 101, 21
BARS = [(235, 128, 128), (210, 16, 146), (170, 166, 16), (145, 54, 34), (106, 202, 222), (81, 90, 240), (41, 240, 110), (16, 128, 128)]
CONTROL_IF, STREAM_IF = 0, 1
YUY2 = b"YUY2\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71"
NV12 = b"NV12\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71"
BAD = [
    "short",      # the configuration ends inside a descriptor, whose length says 200
    "zero",       # a descriptor of no bytes amid the others
    "sizes",      # 65535 x 65535, times of 0, a frame that says 255 times
    "agree-0",    # agrees to payloads of 0 bytes
    "agree-huge", # agrees to payloads of 4 GiB
    "agree-other",# agrees to another format than it was asked for
    "refuse",     # refuses to agree at all
    "header",     # payloads whose header says it is longer than they are
    "long",       # pictures of three times their size
    "endless",    # a picture that never ends
    "noise",      # random bytes for payloads
    "jpeg",       # JPEGs with random bytes in them
    "bulk-huge",  # bulk payloads longer than was agreed
    "good",
]


def colours(turn):
    bars = list(BARS)
    k = turn // 16 % 4
    bars[k], bars[7] = bars[7], bars[k]
    return bars


def yuy2(w, h, turn):
    row = b"".join(struct.pack("4B", y, u, y, v) * (w // 16) for y, u, v in colours(turn))
    return row * h


def nv12(w, h, turn):
    c = colours(turn)
    return b"".join(bytes([y]) * (w // 8) for y, _, _ in c) * h + b"".join(bytes([u, v]) * (w // 16) for _, u, v in c) * (h // 2)


def mjpeg(w, h, turn):
    im = Image.new("YCbCr", (w, h))
    for i, c in enumerate(colours(turn)):
        # Full range, as JPEG has them.
        y = min(255, max(0, (c[0] - 16) * 255 // 219))
        im.paste((y, 128 + (c[1] - 128) * 255 // 224, 128 + (c[2] - 128) * 255 // 224), (i * w // 8, 0, (i + 1) * w // 8, h))
    f = io.BytesIO()
    im.save(f, "JPEG", quality=85, subsampling=1)
    b, out, at = f.getvalue(), b"\xff\xd8", 2
    while b[at + 1] != 0xDA:
        end = at + 2 + int.from_bytes(b[at + 2:at + 4], "big")
        if b[at + 1] != 0xC4:
            out += b[at:end]
        at = end
    return out + b[at:]


def frame(kind, n, w, h, times):
    return struct.pack("<BBBBBHHIIIIB", 26 + 4 * len(times), 36, kind, n, 0, w, h, 0, 0, 2 * w * h & 0xFFFFFFFF, times[0], len(times)) + b"".join(struct.pack("<I", t) for t in times)


class Webcam(Headset):
    def __init__(self, kind, sock, bad="good"):
        super().__init__("mic", sock, None)
        self.refuse = False
        self.bad, self.bulk, self.mic_there = bad, kind == "bulk" or bad == "bulk-huge", kind == "iso"
        self.version = 0x150 if self.bulk else 0x110
        raw, self.raw = (NV12, nv12) if self.bulk else (YUY2, yuy2)
        third = [333333, 666666]
        formats = struct.pack("BBBBB", 27, 36, 4, 1, 1) + raw + bytes([12 if self.bulk else 16, 1, 0, 0, 0, 0])
        formats += frame(5, 1, 320, 240, third)
        if bad == "sizes":
            formats += frame(5, 2, 65535, 65535, third) + frame(5, 3, 320, 240, [0]) + frame(5, 4, 320, 240, third)[:25] + b"\xff"
        formats += bytes([11, 36, 6, 2, 1, 1, 1, 0, 0, 0, 0]) + frame(7, 1, 640, 480, third)
        if bad == "zero":
            formats += b"\0" + formats
        parts = [bytes([8, 11, 0, 2, 14, 3, 0, 0]), bytes([9, 4, 0, 0, 0, 14, 1, 0, 0]),
                 struct.pack("<BBBHHIBB", 13, 36, 1, self.version, 13 + 18 + 9, 48000000, 1, 1),
                 bytes([18, 36, 2, 1, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0]), bytes([9, 36, 3, 2, 1, 1, 0, 1, 0]),
                 bytes([9, 4, 1, 0, int(self.bulk), 14, 2, 0, 0]),
                 struct.pack("<BBBBHBBBBBBBBB", 15, 36, 1, 2, 15 + len(formats), 0x81, 0, 2, 0, 0, 0, 1, 0, 0), formats]
        if self.bulk:
            parts.append(bytes([7, 5, 0x81, 2, 0, 2, 0]))
        else:
            for setting, size in [(1, 1024), (2, 1024 | 2 << 11)]:
                parts += [bytes([9, 4, 1, setting, 1, 14, 2, 0, 0]), struct.pack("<BBBBHB", 7, 5, 0x81, 5, size, 4)]
        if self.mic_there:
            # The headset's, as interfaces 2 and 3, and at high speed.
            mic = [list(p) for p in MIC[:-3]]
            for p in mic:
                if p[1] == 4:
                    p[2] = 2 if p[6] == 1 else 3
                if p[1:3] == [36, 1] and p[0] == 9:
                    p[8] = 3
                if p[1] == 5:
                    p[6] = 4
            parts += [bytes([8, 11, 2, 2, 1, 0, 0, 0])] + [bytes(p) for p in mic]
        parts = b"".join(parts)
        n = 4 if self.mic_there else 2
        self.config = struct.pack("<BBHBBBBB", 9, 2, 9 + len(parts), n, 1, 0, 0x80, 250) + parts
        if bad == "short":
            at = len(self.config) - 4
            self.config = self.config[:at - 7] + bytes([200, 36]) + self.config[at - 5:at]
        self.device = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x200, 0xEF, 2, 1, 64, 0x6A69, 0x0010, 0x100, 0, 0, 0, 1)
        self.setting = 0
        self.shape = None
        self.asked = []
        self.turn = self.sent = 0
        self.left = b""
        self.due = 0
        self.fid = 0

    def endpoints(self):
        kinds, every, where, size = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        kinds[0] = kinds[16] = 0
        size[0] = size[16] = 64
        kinds[17], every[17], where[17], size[17] = (2, 0, 1, 512) if self.bulk else (1, 8, 1, 1024 | 2 << 11 if self.setting == 2 else 1024)
        if self.mic_there:
            kinds[18], every[18], where[18], size[18] = 1, 8, 3, 34
        return bytes(kinds + every + where) + struct.pack("<32H", *size)

    def payload_max(self):
        return 16384 if self.bulk else [1024, 1024, 3072][self.setting]

    def control(self, kind, request, value, index, length, data):
        if kind & 0x7F == 0x21 and index == STREAM_IF and value >> 8 in (1, 2):
            what = "probe" if value >> 8 == 1 else "commit"
            if self.bad == "refuse":
                return None
            if kind & 0x80 == 0:
                want = 48 if self.version >= 0x150 else 34
                if len(data) != want or length != want:
                    print(f"BAD {what} of {len(data)} bytes")
                    return None
                self.shape = data
                form, fr, t = data[2], data[3], int.from_bytes(data[4:8], "little")
                print(f"{what} format {form} frame {fr} time {t}")
                return b""
            b = bytearray(self.shape or bytes(48))
            size = 153600 if b[2] == 1 else 614400
            b[18:22] = struct.pack("<I", size)
            b[22:26] = struct.pack("<I", {"agree-0": 0, "agree-huge": 0xFFFFFFFF}.get(self.bad, 16384 if self.bulk else 3072))
            if self.bad == "agree-other":
                b[2] = 7
            return bytes(b[:length])
        return super().control(kind, request, value, index, length, data)

    def picture(self):
        self.turn += 1
        self.fid ^= 1
        form = self.shape[2] if self.shape else 1
        b = self.raw(320, 240, self.turn) if form == 1 else mjpeg(640, 480, self.turn)
        rnd = bytes(b[i] ^ (i * 7919 + self.turn * 31 >> 3) & 0xFF for i in range(0, len(b), 97))
        if self.bad == "jpeg":
            c = bytearray(b)
            c[200::97] = rnd[:len(c[200::97])]
            b = bytes(c)
        if self.bad == "noise":
            b = (rnd * 98)[:len(b)]
        return b * (3 if self.bad == "long" else 1)

    def payload(self):
        """The next piece of the picture with its header, or b"" between two."""
        now = time.monotonic()
        if not self.left:
            if now < self.due:
                return b""
            self.due = max(self.due + 1 / 15, now - 0.1)
            self.left = self.picture()
        n = self.payload_max() - 12
        piece, self.left = self.left[:n], self.left[n:]
        last = not self.left
        if last:
            self.sent += 1
            if self.bad == "endless":
                last, self.left = False, piece
        if self.bad == "noise":
            return piece
        head = 250 if self.bad == "header" else 12
        return bytes([head, 0x80 | self.fid | last * 2]) + bytes(10) + piece

    def tick(self):
        super().tick()
        if self.bulk:
            while self.asked:
                if not self.now:
                    self.now = self.payload()
                    if not self.now:
                        return
                    if self.bad == "bulk-huge":
                        self.now += bytes(20000)
                id, room = self.asked.pop(0)
                part, self.now = self.now[:room], self.now[room:]
                self.send(BULK, struct.pack("<BBHIH", 0x81, 0, len(part) & 0xFFFF, 0, len(part) >> 16) + part, id)
        elif 0x81 in self.streams:
            b = self.payload() or bytes([12, 0x80 | self.fid]) + bytes(10)
            self.send(ISO, struct.pack("<BBH", 0x81, 0, len(b)) + b)

    now = b""

    def packet(self, kind, id, d):
        if kind == HELLO:
            table = lambda v: bytes(v + [0] * (32 - len(v)))
            n = 4 if self.mic_there else 2
            self.send(ENDPOINTS, self.endpoints())
            self.send(INTERFACES, struct.pack("<I", n) + table([0, 1, 2, 3][:n]) + table([14, 14, 1, 1][:n]) + table([1, 2, 1, 2][:n]) + table([0] * n))
            self.send(CONNECT, struct.pack("<BBBBHH", 2, 0xEF, 2, 1, 0x6A69, 0x10))
        elif kind == BULK:
            _, _, n, _, high = struct.unpack("<BBHIH", d[:10])
            self.asked.append((id, n | high << 16))
        elif kind == CANCEL:
            self.asked = [a for a in self.asked if a[0] != id]
            self.now = b""
            self.send(BULK, struct.pack("<BBHIH", 0x81, 1, 0, 0, 0), id)
        else:
            if kind == SET_ALT and d[0] == STREAM_IF:
                self.setting, self.left = d[1], b""
            super().packet(kind, id, d)

    def run(self):
        if self.every:
            print(f"now {self.bad}")
        super().run()
        print(f"{self.sent} pictures sent")

    every = False  # one of all of them


def connect(path):
    for _ in range(600):
        s = socket.socket(socket.AF_UNIX)
        try:
            s.connect(path)
            return s
        except OSError:
            time.sleep(0.1)
    sys.exit("no QEMU")


class Until:
    """A socket that is over at a time."""
    def __init__(self, s, end):
        self.s, self.end = s, end
        self.sendall, self.settimeout = s.sendall, s.settimeout

    def recv(self, n):
        return b"" if time.monotonic() > self.end else self.s.recv(n)


def main():
    kind, path = sys.argv[1:3]
    for bad in BAD if kind == "hostile" else ["good"]:
        s = connect(path)
        end = time.monotonic() + (5 if bad != "good" else 1e6)
        w = Webcam(kind, Until(s, end), bad)
        w.every = kind == "hostile"
        try:
            w.run()
        except (BrokenPipeError, ConnectionResetError):
            if time.monotonic() < end - 1 and bad == "good":
                return
        s.close()
        time.sleep(1)


main()
