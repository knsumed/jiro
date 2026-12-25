#!/usr/bin/env python3
"""The host's window of the virtual machine, for the tests: a small VNC
client (RFC 6143, and the community's "extended desktop size").

  vnc.py SOCKET size W H    makes the window W x H, as its user would
  vnc.py SOCKET pointer     says what the screen's own pointer looks like:
                            its size, and its first row's colours
"""
import socket
import struct
import sys

RAW, POINTER, EXTENDED = 0, -239, -308


def main():
    path, what, *rest = sys.argv[1:]
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(20)
    s.connect(path)

    def take(n):
        b = b""
        while len(b) < n:
            more = s.recv(n - len(b))
            if not more:
                sys.exit("vnc: closed")
            b += more
        return b

    take(12)
    s.sendall(b"RFB 003.008\n")
    take(take(1)[0])
    s.sendall(b"\1")
    if take(4) != b"\0" * 4:
        sys.exit("vnc: refused")
    s.sendall(b"\1")
    w, h = struct.unpack(">HH", take(4))
    take(16)
    take(struct.unpack(">I", take(4))[0])
    # 32 bits a pixel, blue first.
    s.sendall(struct.pack(">BxxxBBBBHHHBBBxxx", 0, 32, 24, 0, 1, 255, 255, 255, 16, 8, 0))
    s.sendall(struct.pack(">BxHiii", 2, 3, RAW, POINTER, EXTENDED))
    asked = False
    for _ in range(100):
        s.sendall(struct.pack(">BBHHHH", 3, 0, 0, 0, w, h))
        while True:
            kind = take(1)[0]
            if kind == 0:
                break
            if kind == 3:
                take(3)
                take(struct.unpack(">I", take(4))[0])
            elif kind != 2:
                sys.exit(f"vnc: message {kind}")
        take(1)
        for _ in range(struct.unpack(">H", take(2))[0]):
            x, y, rw, rh, enc = struct.unpack(">HHHHi", take(12))
            if enc == RAW:
                take(rw * rh * 4)
            elif enc == POINTER:
                px, mask = take(rw * rh * 4), take((rw + 7) // 8 * rh)
                if what == "pointer":
                    row = " ".join(px[i:i + 3][::-1].hex() if mask[i // 32] >> (7 - i // 4 % 8) & 1 else "-" for i in range(0, 32, 4))
                    lit = sum(bin(b).count("1") for b in mask)
                    print(f"{rw}x{rh}, {lit} pixels, at {x},{y}: {row}")
                    return
            elif enc == EXTENDED:
                screens = take(4)[0]
                all_ = take(16 * screens)
                if what == "size" and not asked:
                    nw, nh = map(int, rest)
                    first = all_[:4] if screens else b"\0" * 4
                    s.sendall(struct.pack(">BxHHBx", 251, nw, nh, 1) + first + struct.pack(">HHHHI", 0, 0, nw, nh, 0))
                    asked = True
                elif what == "size" and (rw, rh) == tuple(map(int, rest)):
                    print(f"the screen is {rw}x{rh}")
                    return
                w, h = rw, rh
            else:
                sys.exit(f"vnc: encoding {enc}")
    sys.exit("vnc: it did not come")


main()
