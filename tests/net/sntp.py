#!/usr/bin/env python3
"""An SNTP server on 127.0.0.1:PORT for the boot tests: this machine's time,
or the Unix time TIME.  python3 tests/net/sntp.py PORT [TIME]"""
import socket
import struct
import sys
import time

s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("127.0.0.1", int(sys.argv[1])))
while True:
    q, a = s.recvfrom(1024)
    now = int(sys.argv[2]) if len(sys.argv) > 2 else int(time.time())
    t = struct.pack(">II", (now + 2208988800) % 2**32, 0)
    # A server's answer (4), stratum 2; what the question says it was sent
    # at comes back.
    s.sendto(bytes([0x24, 2, 0, 0xEC]) + bytes(20) + q[40:48] + t + t, a)
