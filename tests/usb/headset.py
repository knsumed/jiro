#!/usr/bin/env python3
"""headset.py one|two|mic SOCKET WAV: a USB headset for QEMU's usb-redir device
(-chardev socket,id=c,path=SOCKET,server=on,wait=off -device usb-redir,chardev=c).
QEMU's own usb-audio is class 1, only plays, and has no clock of its own;
these two have what real headsets have:
  one: audio class 1, full speed, 44 100 Hz only, 24 bits, one mono 16 kHz
       microphone (it hears 500 Hz), a clock a little slow
  two: audio class 2, high speed, a packet each 125 us, 32 bits, a clock
       with three rates behind a selector, a volume of each side, a stereo
       24-bit microphone (700 Hz), a clock a little fast
  mic: the microphone of the first one alone, as a webcam's, that refuses to
       be started the first time, and a boot keyboard that types "volume 35"
The first two say how fast they play (feedback). What they play goes to WAV, what
they are asked and how fast they were fed is printed.
The protocol is usbredir's (docs/usb-redirection-protocol.md there)."""
import math, socket, struct, sys, time, wave

HELLO, CONNECT, INTERFACES, ENDPOINTS = 0, 1, 4, 5
SET_CONFIG, CONFIG_STATUS, SET_ALT, ALT_STATUS = 6, 8, 9, 11
START_ISO, STOP_ISO, ISO_STATUS = 12, 13, 14
START_KEYS, KEYS_STATUS = 15, 17
STALL = 4
CONTROL, ISO, INTERRUPT = 100, 102, 103
# What QEMU's xHCI wants of us: the size of packets, 64-bit ids, 32-bit bulk
# lengths (there is no bulk here).
CAPS = 1 << 4 | 1 << 5 | 1 << 6

ONE = [
    [9, 4, 0, 0, 0, 1, 1, 0, 0],
    [10, 36, 1, 0, 1, 0, 0, 2, 1, 2],
    [12, 36, 2, 1, 1, 1, 0, 2, 3, 0, 0, 0],
    [10, 36, 6, 2, 1, 1, 3, 0, 0, 0],
    [9, 36, 3, 3, 2, 4, 0, 2, 0],
    [12, 36, 2, 4, 1, 2, 0, 1, 0, 0, 0, 0],
    [9, 36, 6, 5, 4, 1, 1, 2, 0],
    [9, 36, 3, 7, 1, 1, 0, 5, 0],
    [9, 4, 1, 0, 0, 1, 2, 0, 0],
    [9, 4, 1, 1, 2, 1, 2, 0, 0],
    [7, 36, 1, 1, 1, 1, 0],
    [11, 36, 2, 1, 2, 3, 24, 1, 0x44, 0xAC, 0],
    [9, 5, 1, 5, 0x20, 1, 1, 0, 0x81],
    [7, 37, 1, 1, 0, 0, 0],
    [9, 5, 0x81, 1, 3, 0, 1, 2, 0],
    [9, 4, 2, 0, 0, 1, 2, 0, 0],
    [9, 4, 2, 1, 1, 1, 2, 0, 0],
    [7, 36, 1, 7, 1, 1, 0],
    [11, 36, 2, 1, 1, 2, 16, 1, 0x80, 0x3E, 0],
    [9, 5, 0x82, 5, 34, 0, 1, 0, 0],
    [7, 37, 1, 0, 0, 0, 0],
]
TWO = [
    [8, 11, 0, 3, 1, 0, 0x20, 0],
    [9, 4, 0, 0, 0, 1, 1, 0x20, 0],
    [9, 36, 1, 0, 2, 4, 114, 0, 0],
    [8, 36, 10, 40, 1, 7, 0, 0],
    [8, 36, 11, 41, 1, 40, 3, 0],
    [17, 36, 2, 1, 1, 1, 0, 41, 2, 3, 0, 0, 0, 0, 0, 0, 0],
    [18, 36, 6, 2, 1, 3, 0, 0, 0, 12, 0, 0, 0, 12, 0, 0, 0, 0],
    [12, 36, 3, 3, 1, 3, 0, 2, 41, 0, 0, 0],
    [17, 36, 2, 4, 1, 2, 0, 41, 2, 3, 0, 0, 0, 0, 0, 0, 0],
    [12, 36, 3, 5, 1, 1, 0, 4, 41, 0, 0, 0],
    [9, 4, 1, 0, 0, 1, 2, 0x20, 0],
    [9, 4, 1, 1, 2, 1, 2, 0x20, 0],
    [16, 36, 1, 1, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0, 0, 0],
    [6, 36, 2, 1, 4, 32],
    [7, 5, 1, 5, 104, 0, 1],
    [8, 37, 1, 0, 0, 0, 0, 0],
    [7, 5, 0x81, 0x11, 4, 0, 4],
    [9, 4, 2, 0, 0, 1, 2, 0x20, 0],
    [9, 4, 2, 1, 1, 1, 2, 0x20, 0],
    [16, 36, 1, 5, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0, 0, 0],
    [6, 36, 2, 1, 3, 24],
    [7, 5, 0x82, 5, 0x2C, 1, 4],
    [8, 37, 1, 0, 0, 0, 0, 0],
]

MIC = [
    [9, 4, 0, 0, 0, 1, 1, 0, 0],
    [9, 36, 1, 0, 1, 0, 0, 1, 2],
    *ONE[5:8],
    *ONE[15:],
    [9, 4, 3, 0, 1, 3, 1, 1, 0],
    [9, 33, 0x11, 1, 0, 1, 34, 63, 0],
    [7, 5, 0x83, 3, 8, 0, 10],
]


class Headset:
    def __init__(self, kind, sock, wav):
        two = kind == "two"
        self.two, self.sock, self.buf = two, sock, b""
        self.refuse = self.mic_only = kind == "mic"
        self.keys = []  # reports to send, and when
        parts = b"".join(bytes(p) for p in {"one": ONE, "two": TWO, "mic": MIC}[kind])
        self.config = struct.pack("<BBHBBBBB", 9, 2, 9 + len(parts), 3, 1, 0, 0x80, 50) + parts
        self.device = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x200, 0xEF if two else 0, 2 if two else 0, 1 if two else 0, 64, 0x6A69, 0x0001 + two, 0x100, 0, 0, 0, 1)
        self.rate = 96000 if two else 44100
        self.set = {}  # what was set: (request type, value, index) -> bytes
        self.wav = wav
        self.streams = set()
        self.packets = self.frames = 0
        self.odd = 0
        self.mic = 0
        self.next = time.monotonic()

    def send(self, kind, data, id=0):
        self.sock.sendall(struct.pack("<III" if kind == HELLO else "<IIQ", kind, len(data), id) + data)

    def endpoints(self):
        kinds, every, where, size = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        kinds[0] = kinds[16] = 0
        size[0] = size[16] = 64
        for ep, iface, n in [(1, 1, 104 if self.two else 288), (17, 1, 4 if self.two else 3), (18, 2, 300 if self.two else 34)]:
            if not self.mic_only or ep == 18:
                kinds[ep], every[ep], where[ep], size[ep] = 1, 1, iface, n
        if self.mic_only:
            kinds[19], every[19], where[19], size[19] = 3, 10, 3, 8
        return bytes(kinds + every + where) + struct.pack("<32H", *size)

    def control(self, kind, request, value, index, length, data):
        """The answer to a request, or None: refused."""
        if (kind, request) == (0x80, 6):
            what = {0x100: self.device, 0x200: self.config}.get(value)
            return what and what[:length]
        name = {0x21: "interface", 0x22: "endpoint"}.get(kind & 0x7F)
        if not name:
            return b"" if kind & 0x80 == 0 else bytes(length)
        entity, cs, ch = index >> 8, value >> 8, value & 0xFF
        if kind & 0x80 == 0:
            self.set[kind, value, index] = data
            if name == "endpoint":
                self.rate = int.from_bytes(data, "little")
                print(f"rate {self.rate}")
            elif entity in (2, 5):
                if cs == 2:
                    print(f"unit {entity} channel {ch} volume {struct.unpack('<h', data)[0] / 256:.2f} dB")
                else:
                    print(f"unit {entity} channel {ch} mute {data[0]}")
            elif entity == 41:
                print(f"clock {data[0]} chosen")
            elif entity == 40:
                self.rate = int.from_bytes(data, "little")
                print(f"rate {self.rate}")
            return b""
        if self.two:
            if entity == 40 and request == 2:
                return (struct.pack("<H", 3) + b"".join(struct.pack("<III", r, r, 0) for r in (44100, 48000, 96000)))[:length]
            if entity == 40:
                return struct.pack("<I", self.rate)[:length]
            if entity == 2 and request == 2 and ch in (1, 2):
                return struct.pack("<Hhhh", 1, -60 * 256, 0, 128)[:length]
        elif entity in (2, 5) and cs == 2 and request in (0x82, 0x83):
            low, high = (-20, 0) if entity == 2 else (-10, 12)
            return struct.pack("<h", 256 * (low if request == 0x82 else high))
        return None

    def played(self, data):
        frame = 8 if self.two else 6
        self.packets += 1
        self.frames += len(data) // frame
        self.odd += len(data) % frame != 0
        n = frame // 2
        out = bytearray()
        for i in range(0, len(data) - len(data) % n, n):
            out += data[i + n - 2:i + n]
        self.wav.writeframes(bytes(out))

    def tick(self):
        """Each ms: what the microphone hears, and how fast it plays."""
        while self.keys and self.keys[0][0] < self.next:
            self.send(INTERRUPT, struct.pack("<BBH", 0x83, 0, 8) + bytes([0, 0, self.keys.pop(0)[1], 0, 0, 0, 0, 0]))
        if 0x82 in self.streams:
            rate, hz = (48000, 700) if self.two else (16000, 500)
            out = b""
            for _ in range(rate // 1000):
                v = int(12000 * math.sin(2 * math.pi * hz * self.mic / rate))
                self.mic += 1
                out += (struct.pack("<i", v << 8)[:3] * 2) if self.two else struct.pack("<h", v)
            self.send(ISO, struct.pack("<BBH", 0x82, 0, len(out)) + out)
        if 0x81 in self.streams and not self.mic_only:
            # Frames in 125 us, in 16.16; frames in a ms, in 10.14.
            v = struct.pack("<I", int(48.1 / 8 * 65536)) if self.two else struct.pack("<I", int(43.95 * 16384))[:3]
            self.send(ISO, struct.pack("<BBH", 0x81, 0, len(v)) + v)

    def packet(self, kind, id, d):
        if kind == HELLO:
            speed = 2 if self.two else 1
            self.send(ENDPOINTS, self.endpoints())
            table = lambda v: bytes(v + [0] * 29)
            if self.mic_only:
                self.send(INTERFACES, struct.pack("<I", 3) + table([0, 2, 3]) + table([1, 1, 3]) + table([1, 2, 1]) + table([0, 0, 1]))
            else:
                self.send(INTERFACES, struct.pack("<I", 3) + table([0, 1, 2]) + table([1] * 3) + table([1, 2, 2]) + table([0x20 * self.two] * 3))
            self.send(CONNECT, struct.pack("<BBBBHH", speed, 0xEF if self.two else 0, 2 * self.two, 1 * self.two, 0x6A69, 1))
        elif kind == SET_CONFIG:
            self.send(ENDPOINTS, self.endpoints())
            self.send(CONFIG_STATUS, bytes([0, d[0]]), id)
        elif kind == SET_ALT and d[1] and self.refuse:
            self.refuse = False
            print("refused")
            self.send(ALT_STATUS, bytes([STALL, d[0], 0]), id)
        elif kind == START_KEYS:
            self.send(KEYS_STATUS, bytes([0, d[0]]), id)
            if not self.keys:
                codes = [40 if c == "\n" else 44 if c == " " else 29 + (int(c) or 10) if c.isdigit() else ord(c) - 93 for c in "volume 35\n"]
                at = self.next + 1
                self.keys = [(at + 0.05 * i, k) for i, k in enumerate(x for c in codes for x in (c, 0))]
        elif kind == SET_ALT:
            print(f"interface {d[0]} setting {d[1]}")
            self.send(ENDPOINTS, self.endpoints())
            self.send(ALT_STATUS, bytes([0, d[0], d[1]]), id)
        elif kind == START_ISO:
            print(f"stream {d[0]:x}")
            self.streams.add(d[0])
            self.send(ISO_STATUS, bytes([0, d[0]]), id)
        elif kind == STOP_ISO:
            self.streams.discard(d[0])
            self.send(ISO_STATUS, bytes([0, d[0]]), id)
        elif kind == ISO:
            self.played(d[4:])
        elif kind == CONTROL:
            ep, request, rtype, _, value, index, length = struct.unpack("<BBBBHHH", d[:10])
            a = self.control(rtype, request, value, index, length, d[10:])
            n = length if rtype & 0x80 == 0 and a is not None else len(a or b"")
            head = struct.pack("<BBBBHHH", ep, request, rtype, 0 if a is not None else 4, value, index, n)
            self.send(CONTROL, head + (a or b"" if rtype & 0x80 else b""), id)

    def run(self):
        self.send(HELLO, b"arcane headset".ljust(64, b"\0") + struct.pack("<I", CAPS))
        while True:
            now = time.monotonic()
            if self.next < now - 1:
                self.next = now
            while self.next <= now:
                self.tick()
                self.next += 0.001
            self.sock.settimeout(max(self.next - now, 0.0002))
            try:
                got = self.sock.recv(1 << 16)
            except TimeoutError:
                continue
            except OSError:
                return
            if not got:
                return
            self.buf += got
            while len(self.buf) >= 16:
                kind, n = struct.unpack("<II", self.buf[:8])
                head = 12 if kind == HELLO else 16
                if len(self.buf) < head + n:
                    break
                id = int.from_bytes(self.buf[8:head], "little")
                d, self.buf = self.buf[head:head + n], self.buf[head + n:]
                self.packet(kind, id, d)


def main():
    kind, path = sys.argv[1:3]
    s = socket.socket(socket.AF_UNIX)
    for _ in range(600):
        try:
            s.connect(path)
            break
        except OSError:
            time.sleep(0.1)
    wav = wave.open(sys.argv[3], "wb")
    wav.setnchannels(2)
    wav.setsampwidth(2)
    wav.setframerate(48000 if kind == "two" else 44100)
    h = Headset(kind, s, wav)
    try:
        h.run()
    except (BrokenPipeError, ConnectionResetError):
        pass
    wav.close()
    print(f"fed {h.frames / max(h.packets, 1):.3f} frames a packet, {h.packets} packets, {h.odd} odd")


if __name__ == "__main__":
    main()
