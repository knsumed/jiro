#!/usr/bin/env python3
"""check-sound.py WAV EXPECT...: cuts the recording into sounds (silences of
150 ms or more between them) and checks them in order. EXPECT is
"HZ[+HZ...]:MIN-MAX": the sound has a peak near each HZ (at least a
tenth of the strongest) and lasts
MIN to MAX ms. Prints PASS/FAIL lines like tools/test-boot.sh."""
import sys, wave
import numpy as np

path, expects = sys.argv[1], sys.argv[2:]
try:
    w = wave.open(path)
except Exception as e:
    print(f"FAIL [sound] no recording: {e}")
    sys.exit(1)
rate = w.getframerate()
d = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).reshape(-1, w.getnchannels())[:, 0].astype(float)
loud = np.nonzero(np.abs(d) > 800)[0]
sounds = []
if len(loud):
    start = prev = loud[0]
    for i in loud[1:]:
        if i - prev > rate * 0.15:
            sounds.append((start, prev))
            start = i
        prev = i
    sounds.append((start, prev))
sounds = [(a, b) for a, b in sounds if b - a > rate * 0.03]
ok = True
for k, spec in enumerate(expects):
    hz, span = spec.split(":")
    lo, hi = (int(x) for x in span.split("-"))
    want = [int(h) for h in hz.split("+")]
    if k >= len(sounds):
        print(f"FAIL [sound] sound {k + 1} ({spec}) missing: only {len(sounds)} sounds")
        ok = False
        continue
    a, b = sounds[k]
    seg = d[a:b]
    ms = (b - a) * 1000 / rate
    mag = np.abs(np.fft.rfft(seg * np.hanning(len(seg))))
    freq = np.fft.rfftfreq(len(seg), 1 / rate)
    top = mag.max()
    found = all(mag[(freq > f * 0.97) & (freq < f * 1.03)].max() > top * 0.1 for f in want)
    if found and lo <= ms <= hi:
        print(f"PASS [sound] sound {k + 1}: {hz} Hz for {ms:.0f} ms")
    else:
        peak = freq[np.argmax(mag)]
        print(f"FAIL [sound] sound {k + 1}: wanted {spec}, got {ms:.0f} ms, strongest {peak:.0f} Hz")
        ok = False
if len(sounds) > len(expects):
    print(f"FAIL [sound] {len(sounds) - len(expects)} sounds more than expected")
    ok = False
sys.exit(0 if ok else 1)
