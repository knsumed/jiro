#!/usr/bin/env python3
"""What QEMU's monitor cannot say in words (tools/test-boot.sh), through its
QMP socket: qmp.py SOCKET abs=X,Y  the pointer of a tablet at X, Y of the
1280x800 screen; btn=NAME  a button pressed and let go (left, side, extra)."""
import json, socket, sys, time

s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
f = s.makefile("rw")
f.readline()

def ask(what, **arguments):
    f.write(json.dumps({"execute": what, "arguments": arguments}) + "\n")
    f.flush()
    while "event" in (answer := json.loads(f.readline())): pass
    if "error" in answer: print(answer, file=sys.stderr)

def send(*events): ask("input-send-event", events=[{"type": t, "data": d} for t, d in events])

ask("qmp_capabilities")
for a in sys.argv[2:]:
    kind, _, v = a.partition("=")
    if kind == "abs":
        x, y = map(int, v.split(","))
        send(("abs", {"axis": "x", "value": x * 32767 // 1279}), ("abs", {"axis": "y", "value": y * 32767 // 799}))
    else:
        for down in (True, False):
            send(("btn", {"button": v, "down": down}))
            time.sleep(0.15)
    time.sleep(0.15)
