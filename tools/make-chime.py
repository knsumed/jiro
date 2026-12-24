#!/usr/bin/env python3
"""Makes root/arcane/home/chime.wav, the sample sound for `run play chime.wav`:
two bell-like notes (E6, then B5), 8-bit, one channel, 16 000 samples a second."""
import math, os, struct, wave

RATE = 16000
out = os.path.join(os.path.dirname(__file__), "..", "root", "arcane", "home", "chime.wav")
samples = []
for hz, ms in ((1319, 300), (988, 500)):
    n = RATE * ms // 1000
    for i in range(n):
        t = i / RATE
        v = math.sin(2 * math.pi * hz * t) * 0.6 + math.sin(2 * math.pi * hz * 2 * t) * 0.15
        v *= math.exp(-t * 6) * min(1.0, i / 80)
        samples.append(128 + int(round(v * 100)))
with wave.open(out, "wb") as w:
    w.setnchannels(1)
    w.setsampwidth(1)
    w.setframerate(RATE)
    w.writeframes(bytes(samples))
